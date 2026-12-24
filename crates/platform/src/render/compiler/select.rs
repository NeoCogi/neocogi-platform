//! Deterministic declaration closure shared by snapshotting and native writers.
use super::ir::*;
use super::CompileError;

/// Function closure in callee-before-caller order, independent of authored declaration order.
pub(super) fn reachable(m: &Module, index: usize) -> Result<Vec<usize>, CompileError> {
    fn visit(m: &Module, i: usize, seen: &mut [bool; MAX_DECLARATIONS], out: &mut Vec<usize>) {
        if !std::mem::replace(&mut seen[i], true) {
            for c in m.functions[i].calls.indices() {
                visit(m, c, seen, out);
            }
            out.push(i);
        }
    }
    let mut out = Vec::new();
    out.try_reserve_exact(m.functions.len()).map_err(|_| CompileError::Allocation)?;
    visit(m, index, &mut [false; MAX_DECLARATIONS], &mut out);
    Ok(out)
}

#[cfg(any(test, feature = "test-support", feature = "glow", feature = "webgl", feature = "wgpu"))]
/// Mark the selected functions' concrete types, including expressions
/// without named storage. Parameters already occupy the initial locals.
/// Fields refer only to earlier structures, so one reverse pass closes
/// the set even for a deeply shared type graph.
pub(super) fn referenced_structures(m: &Module, functions: &[usize]) -> impl Iterator<Item = usize> {
    let mut used = [false; MAX_DECLARATIONS];
    /// Arrays can be the only reference to their element type.
    fn mark_type(ty: &Ty, used: &mut [bool; MAX_DECLARATIONS]) {
        let mut ty = ty;
        while let Ty::Array(element, _) = ty {
            ty = element;
        }
        if let Ty::Struct(id) = ty {
            used[*id] = true;
        }
    }
    for &id in functions {
        let mut mark = |ty: &Ty| mark_type(ty, &mut used);
        let f = &m.functions[id];
        mark(&f.result.ty);
        for local in &f.locals {
            mark(&local.ty);
        }
        for resource in f.resources.indices() {
            mark(&m.resources[resource].ty);
        }
        visit_block(&f.body, &mut |e| mark(&e.ty));
    }
    for (id, structure) in m.structures.iter().enumerate().rev() {
        if used[id] {
            for field in &structure.fields {
                mark_type(&field.ty, &mut used);
            }
        }
    }
    used.into_iter().enumerate().filter_map(|(id, active)| active.then_some(id))
}
