//! Worst-case machine stack validation against Clang `-fstack-usage` (`.su`) output (K02).

use std::collections::BTreeMap;

use crate::ir::Module;
use crate::passes::no_alloc::callees_of;
use crate::span::{MirDiagnostic, Span};
use crate::types::FuncId;

use super::analyze::{collect_reachable_topo, overflow_diag};
use super::model::ChipModel;

/// Worst-case machine stack result validated against Clang `-fstack-usage` (`.su`) output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineStackReport {
    pub frames: BTreeMap<String, u64>,
    pub call_chain: Vec<String>,
    pub stack_bytes: u64,
    pub interrupt_frame_bytes: u64,
}

/// Parse Clang `-fstack-usage` (`.su`) output and compute the worst-case call-path
/// stack bound across the MIR call graph plus `chip.interrupt_frame_bytes`.
pub fn verify_machine_stack_su(
    module: &Module,
    root: FuncId,
    su_text: &str,
    chip: &ChipModel,
) -> Result<MachineStackReport, Vec<MirDiagnostic>> {
    let mut frames: BTreeMap<String, u64> = BTreeMap::new();
    for line in su_text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split('\t');
        let (Some(loc), Some(size_str), Some(kind)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("malformed stack-usage record: `{line}`"),
                Span::synthetic(),
            )]);
        };
        let Some((_, name)) = loc.rsplit_once(':') else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("missing symbol name in stack-usage record: `{line}`"),
                Span::synthetic(),
            )]);
        };
        if kind != "static" {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_DYNAMIC_STACK",
                format!("function `{name}` has non-static stack usage `{kind}`"),
                Span::synthetic(),
            )
            .with_func(name)]);
        }
        let Ok(size) = size_str.parse::<u64>() else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("invalid frame size `{size_str}` for `{name}`"),
                Span::synthetic(),
            )]);
        };
        if frames.insert(name.to_owned(), size).is_some() {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("duplicate stack-usage record for `{name}`"),
                Span::synthetic(),
            )]);
        }
    }

    let topo = collect_reachable_topo(module, root)?;
    let mut best: BTreeMap<FuncId, (u64, Vec<String>)> = BTreeMap::new();
    for fid in topo {
        let f = &module.functions[fid.index()];
        let Some(&self_bytes) = frames.get(&f.name) else {
            return Err(vec![MirDiagnostic::error(
                "E_BOUND_INVALID_SU",
                format!("missing stack-usage record for reachable function `{}`", f.name),
                f.span,
            )
            .with_func(&f.name)]);
        };
        let (direct, _) = callees_of(f);
        let mut worst_child = 0u64;
        let mut worst_chain = Vec::new();
        for (callee, _) in direct {
            if let Some((cb, chain)) = best.get(&callee) {
                if *cb > worst_child {
                    worst_child = *cb;
                    worst_chain = chain.clone();
                }
            }
        }
        let total = self_bytes
            .checked_add(worst_child)
            .ok_or_else(|| vec![overflow_diag("machine stack bytes", f.span, &f.name)])?;
        let mut chain = vec![f.name.clone()];
        chain.extend(worst_chain);
        best.insert(fid, (total, chain));
    }
    let (fn_stack, call_chain) = best.remove(&root).expect("root computed");
    let stack_bytes = fn_stack
        .checked_add(chip.interrupt_frame_bytes)
        .ok_or_else(|| vec![overflow_diag("interrupt stack bytes", Span::synthetic(), &module.functions[root.index()].name)])?;
    Ok(MachineStackReport {
        frames,
        call_chain,
        stack_bytes,
        interrupt_frame_bytes: chip.interrupt_frame_bytes,
    })
}
