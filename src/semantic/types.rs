use crate::parser::{BindingName, NodeId, Stmt, TypeName};
use crate::{Error, ErrorKind, Span};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RecordId(pub u32);
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeDesc {
    Int,
    Bool,
    String,
    Array(TypeId),
    Record(RecordId),
    Result { ok: TypeId, err: TypeId },
    Ref(TypeId),
    WeakRef(TypeId),
    Option(TypeId),
    Fn { params: Vec<TypeId>, result: TypeId },
}
#[derive(Clone, Debug)]
pub struct RecordFieldLayout {
    pub name: String,
    pub ty: TypeId,
}
#[derive(Clone, Debug)]
pub struct RecordLayout {
    pub name: String,
    pub fields: Vec<RecordFieldLayout>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BindingId(pub usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FunctionId(pub usize);
#[derive(Clone, Copy)]
pub(super) struct Binding {
    pub(super) id: BindingId,
    pub(super) ty: TypeId,
    pub(super) mutable: bool,
    pub(super) dropped: bool,
    pub(super) own: bool,
    pub(super) moved: bool,
}
pub(super) fn lookup_binding(
    scopes: &[HashMap<String, Binding>],
    name: &str,
    span: Span,
) -> Result<Binding, Error> {
    let binding = scopes
        .iter()
        .rev()
        .find_map(|scope| scope.get(name))
        .copied()
        .ok_or_else(|| error(ErrorKind::Name, span, format!("unknown variable `{name}`")))?;
    if binding.dropped {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("variable `{name}` has been dropped"),
        ));
    }
    if binding.own && binding.moved {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("variable `{name}` has been moved"),
        ));
    }
    Ok(binding)
}

pub(super) fn binding_by_id(scopes: &[HashMap<String, Binding>], id: BindingId) -> Option<Binding> {
    scopes
        .iter()
        .rev()
        .flat_map(|scope| scope.values())
        .find(|binding| binding.id == id)
        .copied()
}

/// 解析名字：先查词法作用域，再按从内向外的顺序查各层闭包的捕获绑定。
/// 捕获绑定独立于作用域栈，因此分支克隆不会丢失它们；作用域优先也保证
/// 参数/局部可以遮蔽同名捕获。
pub(super) fn lookup_binding_in_closure(
    active: &[ActiveClosure],
    scopes: &[HashMap<String, Binding>],
    name: &str,
    span: Span,
) -> Result<Binding, Error> {
    if active.is_empty() {
        return lookup_binding(scopes, name, span);
    }
    let mut upper = scopes.len();
    for closure in active.iter().rev() {
        for scope in scopes[closure.scope_index..upper].iter().rev() {
            if let Some(binding) = scope.get(name).copied() {
                return checked_binding(binding, name, span);
            }
        }
        if let Some(binding) = closure.capture_bindings.get(name).copied() {
            return checked_binding(binding, name, span);
        }
        upper = closure.scope_index;
    }
    lookup_binding(&scopes[..upper], name, span)
}

fn checked_binding(binding: Binding, name: &str, span: Span) -> Result<Binding, Error> {
    if binding.dropped {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("variable `{name}` has been dropped"),
        ));
    }
    if binding.own && binding.moved {
        return Err(error(
            ErrorKind::Type,
            span,
            format!("variable `{name}` has been moved"),
        ));
    }
    Ok(binding)
}

pub(super) fn binding_by_id_in_closure(
    active: &[ActiveClosure],
    scopes: &[HashMap<String, Binding>],
    id: BindingId,
) -> Option<Binding> {
    binding_by_id(scopes, id).or_else(|| {
        active
            .iter()
            .rev()
            .flat_map(|closure| closure.capture_bindings.values())
            .find(|binding| binding.id == id)
            .copied()
    })
}

pub(super) fn mark_moved_in_closure(
    active: &mut [ActiveClosure],
    scopes: &mut [HashMap<String, Binding>],
    name: &str,
    binding_id: BindingId,
) {
    for closure in active.iter_mut().rev() {
        if let Some(binding) = closure.capture_bindings.get_mut(name)
            && binding.id == binding_id
        {
            binding.moved = true;
            return;
        }
    }
    mark_moved(scopes, name, binding_id);
}

pub(super) fn mark_dropped_in_closure(
    active: &mut [ActiveClosure],
    scopes: &mut [HashMap<String, Binding>],
    name: &str,
    binding_id: BindingId,
) {
    for closure in active.iter_mut().rev() {
        if let Some(binding) = closure.capture_bindings.get_mut(name)
            && binding.id == binding_id
        {
            binding.dropped = true;
            return;
        }
    }
    for scope in scopes.iter_mut().rev() {
        if let Some(binding) = scope.get_mut(name)
            && binding.id == binding_id
        {
            binding.dropped = true;
            return;
        }
    }
}

pub(super) fn mark_moved(
    scopes: &mut [HashMap<String, Binding>],
    name: &str,
    binding_id: BindingId,
) {
    for scope in scopes.iter_mut().rev() {
        if let Some(binding) = scope.get_mut(name)
            && binding.id == binding_id
        {
            binding.moved = true;
            return;
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) struct BindingInfo {
    pub mutable: bool,
    pub function: Option<FunctionId>,
    pub ty: TypeId,
    pub own: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct CaptureInfo {
    pub source: BindingId,
    pub binding: BindingId,
    pub name: String,
    pub ty: TypeId,
    pub own: bool,
    pub slot: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct ClosureInfo {
    pub template: FunctionId,
    pub captures: Vec<CaptureInfo>,
    pub body: Vec<Stmt>,
    pub params: Vec<(BindingName, TypeName, Span, NodeId)>,
    pub value_type: TypeId,
    pub span: Span,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct IndirectCallInfo {
    pub callee: Option<BindingId>,
    pub ty: TypeId,
}

pub(super) struct ActiveClosure {
    pub id: FunctionId,
    /// 闭包体 scope 在词法栈中的起始位置，用于按词法层次解析名字。
    pub scope_index: usize,
    pub captures: Vec<CaptureInfo>,
    /// 捕获绑定按名字存放，与词法作用域分离：分支分析会克隆并丢弃
    /// 作用域栈，写进克隆的捕获绑定会随之丢失。
    pub capture_bindings: HashMap<String, Binding>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReturnInfo {
    pub ty: TypeId,
    pub own: bool,
}
#[derive(Clone, Debug)]
pub(crate) enum MutationProjection {
    Field(usize),
    Index,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum NativeFunction {
    Length,
    Slice,
    Join,
    Split,
    Concat,
    ToStr,
    Ok,
    Err,
    Ref,
    RefGet,
    RefSet,
    WeakDowngrade,
    WeakUpgrade,
}

impl NativeFunction {
    /// The stable id this function compiles to, when it is a `NativeCall`
    /// native at all.
    ///
    /// `Ok`/`Err`/`Ref`/`RefGet`/`RefSet`/`WeakDowngrade`/`WeakUpgrade` each have
    /// their own dedicated opcode, so they return `None` rather than a bogus id.
    pub(crate) fn native_id(self) -> Option<usize> {
        match self {
            Self::Length => Some(crate::vm::native::native_id::LENGTH),
            Self::Slice => Some(crate::vm::native::native_id::SLICE),
            Self::Join => Some(crate::vm::native::native_id::JOIN),
            Self::Split => Some(crate::vm::native::native_id::SPLIT),
            Self::Concat => Some(crate::vm::native::native_id::CONCAT),
            Self::ToStr => Some(crate::vm::native::native_id::TO_STR),
            Self::Ok
            | Self::Err
            | Self::Ref
            | Self::RefGet
            | Self::RefSet
            | Self::WeakDowngrade
            | Self::WeakUpgrade => None,
        }
    }
}

impl NativeFunction {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "length" => Some(Self::Length),
            "slice" => Some(Self::Slice),
            "join" => Some(Self::Join),
            "split" => Some(Self::Split),
            "concat" => Some(Self::Concat),
            "toString" => Some(Self::ToStr),
            "ref" => Some(Self::Ref),
            _ => None,
        }
    }
}
pub(crate) struct ResolvedProgram {
    pub bindings: Vec<BindingInfo>,
    pub references: HashMap<NodeId, BindingId>,
    pub declarations: HashMap<NodeId, BindingId>,
    pub functions: HashMap<NodeId, FunctionId>,
    pub calls: HashMap<NodeId, FunctionId>,
    pub native_calls: HashMap<NodeId, NativeFunction>,
    pub main_function: Option<FunctionId>,
    pub type_table: Vec<TypeDesc>,
    pub record_layouts: Vec<RecordLayout>,
    pub function_types: Vec<(Vec<TypeId>, TypeId)>,
    pub function_param_owns: Vec<Vec<bool>>,
    pub function_result_owns: Vec<bool>,
    pub function_value_types: Vec<TypeId>,
    pub closures: HashMap<NodeId, ClosureInfo>,
    pub function_refs: HashMap<NodeId, FunctionId>,
    pub indirect_calls: HashMap<NodeId, IndirectCallInfo>,
    pub(super) active_closures: Vec<ActiveClosure>,
    pub own_exprs: HashSet<NodeId>,
    pub uses_own: bool,
    pub expr_types: HashMap<NodeId, TypeId>,
    pub record_literal_fields: HashMap<NodeId, Vec<usize>>,
    pub mutation_paths: HashMap<NodeId, Vec<MutationProjection>>,
}
impl ResolvedProgram {
    pub fn binding(&self, id: BindingId) -> Option<BindingInfo> {
        self.bindings.get(id.0).copied()
    }
    pub fn function_id(&self, id: NodeId) -> Option<FunctionId> {
        self.functions.get(&id).copied()
    }
}
pub(super) fn error(k: ErrorKind, s: Span, m: impl Into<String>) -> Error {
    Error::at_span(k, s, m)
}
pub(super) fn array_type(r: &mut ResolvedProgram, e: TypeId) -> TypeId {
    if let Some(i) = r.type_table.iter().position(|d| *d == TypeDesc::Array(e)) {
        TypeId(i as u32)
    } else {
        let i = TypeId(r.type_table.len() as u32);
        r.type_table.push(TypeDesc::Array(e));
        i
    }
}
pub(super) fn result_type(r: &mut ResolvedProgram, ok: TypeId, err: TypeId) -> TypeId {
    if let Some(index) = r
        .type_table
        .iter()
        .position(|desc| *desc == TypeDesc::Result { ok, err })
    {
        TypeId(index as u32)
    } else {
        let index = TypeId(r.type_table.len() as u32);
        r.type_table.push(TypeDesc::Result { ok, err });
        index
    }
}
pub(super) fn ref_type(r: &mut ResolvedProgram, item: TypeId) -> TypeId {
    if let Some(index) = r
        .type_table
        .iter()
        .position(|desc| *desc == TypeDesc::Ref(item))
    {
        TypeId(index as u32)
    } else {
        let index = TypeId(r.type_table.len() as u32);
        r.type_table.push(TypeDesc::Ref(item));
        index
    }
}
pub(super) fn weak_ref_type(r: &mut ResolvedProgram, item: TypeId) -> TypeId {
    if let Some(index) = r
        .type_table
        .iter()
        .position(|desc| *desc == TypeDesc::WeakRef(item))
    {
        TypeId(index as u32)
    } else {
        let index = TypeId(r.type_table.len() as u32);
        r.type_table.push(TypeDesc::WeakRef(item));
        index
    }
}
pub(super) fn option_type(r: &mut ResolvedProgram, item: TypeId) -> TypeId {
    if let Some(index) = r
        .type_table
        .iter()
        .position(|desc| *desc == TypeDesc::Option(item))
    {
        TypeId(index as u32)
    } else {
        let index = TypeId(r.type_table.len() as u32);
        r.type_table.push(TypeDesc::Option(item));
        index
    }
}

pub(super) fn fn_type(r: &mut ResolvedProgram, params: Vec<TypeId>, result: TypeId) -> TypeId {
    if let Some(index) = r.type_table.iter().position(|desc| {
        *desc
            == TypeDesc::Fn {
                params: params.clone(),
                result,
            }
    }) {
        TypeId(index as u32)
    } else {
        let index = TypeId(r.type_table.len() as u32);
        r.type_table.push(TypeDesc::Fn { params, result });
        index
    }
}

pub(super) fn resolve_type(t: &TypeName, r: &mut ResolvedProgram) -> Option<TypeId> {
    match t {
        TypeName::Int => Some(TypeId(0)),
        TypeName::Bool => Some(TypeId(1)),
        TypeName::String => Some(TypeId(2)),
        TypeName::Named(n) => r
            .record_layouts
            .iter()
            .position(|x| x.name == *n)
            .map(|i| TypeId(3 + i as u32)),
        TypeName::Array(x) => {
            let e = resolve_type(x, r)?;
            Some(array_type(r, e))
        }
        TypeName::Result(ok, err) => {
            let ok = resolve_type(ok, r)?;
            let err = resolve_type(err, r)?;
            Some(result_type(r, ok, err))
        }
        TypeName::Ref(item) => {
            let item = resolve_type(item, r)?;
            Some(ref_type(r, item))
        }
        TypeName::WeakRef(item) => {
            let item = resolve_type(item, r)?;
            Some(weak_ref_type(r, item))
        }
        TypeName::Option(item) => {
            let item = resolve_type(item, r)?;
            Some(option_type(r, item))
        }
        TypeName::Fn(params, result) => {
            let params = params
                .iter()
                .map(|param| resolve_type(param, r))
                .collect::<Option<Vec<_>>>()?;
            let result = resolve_type(result, r)?;
            Some(fn_type(r, params, result))
        }
    }
}
#[derive(Clone)]
pub(super) struct Signature {
    pub(super) id: FunctionId,
    pub(super) params: Vec<TypeId>,
    pub(super) param_owns: Vec<bool>,
    pub(super) result: TypeId,
    pub(super) result_own: bool,
    pub(super) span: Span,
}
