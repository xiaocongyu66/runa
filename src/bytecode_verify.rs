//! Structural and stack-depth verification for bytecode.
//!
//! `Instruction` and `Program` currently live behind private module/API
//! boundaries. This verifier therefore accepts a compact description of each
//! instruction. The VM/compiler integration point should map each instruction
//! to this enum and call `verify` before execution.

use crate::{Error, ErrorKind, Position};
use std::collections::VecDeque;

/// The control-flow and operand-stack behavior relevant to verification.
/// Index-bearing fields are preserved so slots and constants can be checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Plain { pops: usize, pushes: usize },
    Mutate { slot: usize, indices: usize },
    Peek,
    Constant(usize),
    Local(usize),
    Store(usize),
    FusedLocals { dst: usize, a: usize, b: usize },
    FusedImmediate { dst: usize, src: usize },
    Jump(usize),
    BranchKeep(usize),
    BranchBool(usize),
    Call { function: usize, argc: usize },
    Return,
    Halt,
}

struct Region {
    start: usize,
    end: usize,
    locals: usize,
}

/// Verify instruction references and stack-depth consistency along reachable
/// control flow. The main program and every function body form independent
/// regions: control flow may not cross region boundaries, `Call` targets must
/// reference declared functions, and each function body is verified separately
/// so an unreachable body cannot hide malformed bytecode.
pub(crate) fn verify(
    ops: &[Op],
    constant_count: usize,
    local_count: usize,
    functions: &[crate::FunctionInfo],
) -> Result<(), Error> {
    let invalid =
        |message: &str| Error::at(ErrorKind::Runtime, Position { line: 1, column: 1 }, message);
    if ops.is_empty() {
        return Err(invalid("bytecode is empty"));
    }

    for op in ops {
        match *op {
            Op::Constant(index) if index >= constant_count => {
                return Err(invalid("constant index out of bounds"));
            }
            Op::Call { function, .. } if function >= functions.len() => {
                return Err(invalid("function index out of bounds"));
            }
            Op::Jump(target) | Op::BranchKeep(target) | Op::BranchBool(target)
                if target >= ops.len() =>
            {
                return Err(invalid("jump target out of bounds"));
            }
            _ => {}
        }
    }

    let main_end = functions.first().map(|f| f.entry).unwrap_or(ops.len());
    if main_end == 0 || main_end > ops.len() {
        return Err(invalid("invalid main program region"));
    }

    let mut regions = Vec::with_capacity(functions.len() + 1);
    regions.push(Region {
        start: 0,
        end: main_end,
        locals: local_count,
    });
    let mut prior_end = main_end;
    for (index, function) in functions.iter().enumerate() {
        if function.id != index
            || function.entry != prior_end
            || function.entry >= function.end
            || function.end > ops.len()
            || function.params > function.locals
        {
            return Err(invalid("invalid function metadata"));
        }
        prior_end = function.end;
        regions.push(Region {
            start: function.entry,
            end: function.end,
            locals: function.locals,
        });
    }

    let mut depths = vec![None; ops.len()];
    let mut queue = VecDeque::new();
    for region in &regions {
        depths[region.start] = Some(0usize);
        queue.push_back((region.start, region.start, region.end, region.locals));
    }

    while let Some((ip, region_start, region_end, region_locals)) = queue.pop_front() {
        let Some(depth) = depths.get(ip).copied().flatten() else {
            return Err(invalid("invalid verifier work queue state"));
        };
        let next = || region_next(ip, region_end, &invalid);
        let (pops, pushes, successors): (usize, usize, Vec<usize>) = match ops[ip] {
            Op::Plain { pops, pushes } => (pops, pushes, next()?),
            Op::Mutate { slot, indices } => {
                let required = indices
                    .checked_add(1)
                    .ok_or_else(|| invalid("mutation operand count overflow"))?;
                if slot >= region_locals || depth < required {
                    return Err(invalid("invalid mutation operands"));
                }
                (required, 0, next()?)
            }
            Op::Peek => {
                if depth == 0 {
                    return Err(invalid("operand stack underflow"));
                }
                (0, 0, next()?)
            }
            Op::Constant(_) | Op::Local(_) => (0, 1, next()?),
            Op::Store(_) => (1, 0, next()?),
            Op::FusedLocals { .. } | Op::FusedImmediate { .. } => (0, 0, next()?),
            Op::Jump(target) => {
                if target < region_start || target >= region_end {
                    return Err(invalid("jump crosses function boundary"));
                }
                (0, 0, vec![target])
            }
            Op::BranchBool(target) => {
                if depth == 0 {
                    return Err(invalid("operand stack underflow"));
                }
                check_target(target, region_start, region_end, &invalid)?;
                let fallthrough = next()?;
                let region = (region_start, region_end, region_locals);
                enqueue(target, depth - 1, region, &mut depths, &mut queue, &invalid)?;
                enqueue(
                    fallthrough[0],
                    depth - 1,
                    region,
                    &mut depths,
                    &mut queue,
                    &invalid,
                )?;
                continue;
            }
            Op::BranchKeep(target) => {
                if depth == 0 {
                    return Err(invalid("operand stack underflow"));
                }
                check_target(target, region_start, region_end, &invalid)?;
                let fallthrough = next()?;
                let region = (region_start, region_end, region_locals);
                enqueue(target, depth, region, &mut depths, &mut queue, &invalid)?;
                enqueue(
                    fallthrough[0],
                    depth - 1,
                    region,
                    &mut depths,
                    &mut queue,
                    &invalid,
                )?;
                continue;
            }
            Op::Call { function, argc } => {
                let info = &functions[function];
                if argc != info.params || depth < argc {
                    return Err(invalid("invalid call argument stack effect"));
                }
                (argc, 1, next()?)
            }
            Op::Return => {
                if depth != 1 {
                    return Err(invalid("invalid return stack depth"));
                }
                continue;
            }
            Op::Halt if region_start != 0 => {
                return Err(invalid("halt inside function region"));
            }
            Op::Halt => continue,
        };
        if depth < pops {
            return Err(invalid("operand stack underflow"));
        }
        if let Op::Local(index) | Op::Store(index) = ops[ip]
            && index >= region_locals
        {
            return Err(invalid("local index out of bounds"));
        }
        if let Op::FusedLocals { dst, a, b } = ops[ip]
            && (dst >= region_locals || a >= region_locals || b >= region_locals)
        {
            return Err(invalid("local index out of bounds"));
        }
        if let Op::FusedImmediate { dst, src } = ops[ip]
            && (dst >= region_locals || src >= region_locals)
        {
            return Err(invalid("local index out of bounds"));
        }
        let next_depth = depth - pops + pushes;
        let region = (region_start, region_end, region_locals);
        for successor in successors {
            enqueue(
                successor,
                next_depth,
                region,
                &mut depths,
                &mut queue,
                &invalid,
            )?;
        }
    }
    Ok(())
}

fn check_target(
    target: usize,
    region_start: usize,
    region_end: usize,
    invalid: &impl Fn(&str) -> Error,
) -> Result<(), Error> {
    if target < region_start || target >= region_end {
        Err(invalid("jump crosses function boundary"))
    } else {
        Ok(())
    }
}

fn region_next(
    ip: usize,
    end: usize,
    invalid: &impl Fn(&str) -> Error,
) -> Result<Vec<usize>, Error> {
    let successor = ip + 1;
    if successor >= end {
        return Err(invalid(
            "control flow falls past the end of bytecode region",
        ));
    }
    Ok(vec![successor])
}

#[allow(clippy::type_complexity)]
fn enqueue(
    ip: usize,
    depth: usize,
    region: (usize, usize, usize),
    depths: &mut [Option<usize>],
    queue: &mut VecDeque<(usize, usize, usize, usize)>,
    invalid: &impl Fn(&str) -> Error,
) -> Result<(), Error> {
    let Some(entry) = depths.get_mut(ip) else {
        return Err(invalid("jump target out of bounds"));
    };
    match *entry {
        Some(existing) if existing != depth => {
            Err(invalid("inconsistent stack depth at control-flow merge"))
        }
        Some(_) => Ok(()),
        None => {
            *entry = Some(depth);
            queue.push_back((ip, region.0, region.1, region.2));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Op, verify};
    use crate::FunctionInfo;

    fn empty() -> &'static [FunctionInfo] {
        &[]
    }

    #[test]
    fn rejection_errors_use_runtime_kind_and_sentinel_span() {
        use crate::{ErrorKind, Position, Span};

        let error = verify(&[Op::Constant(0), Op::Halt], 0, 0, empty()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Runtime);
        assert_eq!(
            error.span(),
            Span {
                start: 0,
                end: 0,
                position: Position { line: 1, column: 1 },
            }
        );
        assert_eq!(error.position(), Position { line: 1, column: 1 });
        assert_eq!(error.message, "constant index out of bounds");
    }

    #[test]
    fn rejects_invalid_constant_local_and_branch_targets() {
        assert!(verify(&[Op::Constant(0), Op::Halt], 0, 0, empty()).is_err());
        assert!(verify(&[Op::Local(0), Op::Halt], 0, 0, empty()).is_err());
        assert!(verify(&[Op::Jump(3), Op::Halt], 0, 0, empty()).is_err());
    }

    #[test]
    fn rejects_stack_underflow_and_unbalanced_control_flow() {
        assert!(verify(&[Op::Store(0), Op::Halt], 0, 1, empty()).is_err());
        let unbalanced = [
            Op::Plain { pops: 0, pushes: 1 },
            Op::BranchBool(4),
            Op::Plain { pops: 0, pushes: 1 },
            Op::Jump(5),
            Op::Jump(5),
            Op::Halt,
        ];
        assert!(verify(&unbalanced, 0, 0, empty()).is_err());
    }

    #[test]
    fn accepts_compiler_shaped_short_circuit_and_loop_control_flow() {
        let short_circuit = [
            Op::Plain { pops: 0, pushes: 1 },
            Op::BranchKeep(4),
            Op::Plain { pops: 0, pushes: 1 },
            Op::Plain { pops: 1, pushes: 1 },
            Op::Halt,
        ];
        assert!(verify(&short_circuit, 0, 0, empty()).is_ok());

        let loop_code = [
            Op::Plain { pops: 0, pushes: 1 },
            Op::BranchBool(4),
            Op::Jump(0),
            Op::Jump(0),
            Op::Halt,
        ];
        assert!(verify(&loop_code, 0, 0, empty()).is_ok());
    }

    #[test]
    fn verifies_function_regions_and_rejects_cross_region_control_flow() {
        // main: push arg, call function 0, halt + function: return its arg
        let ok = [
            Op::Plain { pops: 0, pushes: 1 },
            Op::Call {
                function: 0,
                argc: 1,
            },
            Op::Halt,
            Op::Local(0),
            Op::Return,
        ];
        let functions = [FunctionInfo {
            id: 0,
            entry: 3,
            end: 5,
            params: 1,
            locals: 1,
        }];
        assert!(verify(&ok, 0, 0, &functions).is_ok());

        let bad_function = [FunctionInfo {
            id: 0,
            entry: 3,
            end: 4,
            params: 0,
            locals: 0,
        }];
        let falls_through = [
            Op::Halt,
            Op::Plain { pops: 0, pushes: 1 },
            Op::Halt,
            Op::Plain { pops: 0, pushes: 1 },
        ];
        assert!(verify(&falls_through, 0, 0, &bad_function).is_err());

        let halts_in_function = [Op::Halt, Op::Halt];
        let function = [FunctionInfo {
            id: 0,
            entry: 1,
            end: 2,
            params: 0,
            locals: 0,
        }];
        assert!(verify(&halts_in_function, 0, 0, &function).is_err());
    }
}
