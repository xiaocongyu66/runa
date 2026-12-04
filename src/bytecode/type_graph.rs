use super::MAX_ITEMS;
use super::format::format_error;
use crate::Error;
use crate::semantic::{RecordLayout, TypeDesc, TypeId};
use std::collections::VecDeque;

const MAX_TYPE_DEPTH: usize = 256;

/// Iteratively validate every type edge before typed stack verification runs.
/// Kahn's algorithm avoids recursion on attacker-controlled nesting depth.
pub(crate) fn validate_type_graph(
    types: &[TypeDesc],
    records: &[RecordLayout],
) -> Result<(), Error> {
    if types.len() > MAX_ITEMS || records.len() > MAX_ITEMS {
        return Err(format_error("bytecode item limit exceeded"));
    }
    let check_id = |id: TypeId| -> Result<usize, Error> {
        let index = id.0 as usize;
        if index >= types.len() {
            Err(format_error("type graph reference out of bounds"))
        } else {
            Ok(index)
        }
    };
    let mut edges = Vec::new();
    edges
        .try_reserve(types.len())
        .map_err(|_| format_error("bytecode allocation failed"))?;
    let mut indegree = vec![0usize; types.len()];
    for ty in types {
        let children: Vec<TypeId> = match ty {
            TypeDesc::Array(item)
            | TypeDesc::Ref(item)
            | TypeDesc::WeakRef(item)
            | TypeDesc::Option(item) => vec![*item],
            TypeDesc::Result { ok, err } => vec![*ok, *err],
            TypeDesc::Fn { params, result } => {
                if params.len() > MAX_ITEMS {
                    return Err(format_error("bytecode item limit exceeded"));
                }
                let mut children = Vec::new();
                children
                    .try_reserve(params.len() + 1)
                    .map_err(|_| format_error("bytecode allocation failed"))?;
                children.extend(params.iter().copied());
                children.push(*result);
                children
            }
            TypeDesc::Record(id) => {
                let index = id.0 as usize;
                if index >= records.len() {
                    return Err(format_error("record type out of bounds"));
                }
                if records[index].fields.len() > MAX_ITEMS {
                    return Err(format_error("bytecode item limit exceeded"));
                }
                let mut fields = Vec::new();
                fields
                    .try_reserve(records[index].fields.len())
                    .map_err(|_| format_error("bytecode allocation failed"))?;
                fields.extend(records[index].fields.iter().map(|field| field.ty));
                fields
            }
            TypeDesc::Int | TypeDesc::Bool | TypeDesc::String => Vec::new(),
        };
        let mut indices = Vec::with_capacity(children.len());
        for child in children {
            let child = check_id(child)?;
            indegree[child] = indegree[child]
                .checked_add(1)
                .ok_or_else(|| format_error("type graph edge overflow"))?;
            indices.push(child);
        }
        edges.push(indices);
    }
    let mut depths = vec![1usize; types.len()];
    let mut queue = VecDeque::new();
    for (index, &degree) in indegree.iter().enumerate() {
        if degree == 0 {
            queue.push_back(index);
        }
    }
    let mut visited = 0usize;
    while let Some(parent) = queue.pop_front() {
        visited += 1;
        for &child in &edges[parent] {
            depths[child] = depths[child].max(depths[parent] + 1);
            if depths[child] > MAX_TYPE_DEPTH {
                return Err(format_error("type graph depth limit exceeded"));
            }
            indegree[child] -= 1;
            if indegree[child] == 0 {
                queue.push_back(child);
            }
        }
    }
    if visited != types.len() {
        return Err(format_error("cyclic type graph"));
    }
    Ok(())
}
