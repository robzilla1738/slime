//! Memory-budgeted checkpointing vs recomputation planner for reverse-mode AD.
//!
//! Uses Griewank-Walther binomial checkpoint spacing (`revolve_split`) and
//! exact byte sizing from [`crate::layout::type_size_align`] so [`MemoryBudget::Bytes`]
//! drives real code generation rather than post-hoc estimates.

use crate::ir::{Function, Module};
use crate::layout::type_size_align;
use crate::span::Span;
use crate::types::{LayoutRule, Type};

use super::{AutodiffError, MemoryBudget};

/// How a natural loop stores or replays intermediate state during reverse mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopStrategy {
    /// Growable typed tape storing every iteration's frame (`MemoryBudget::Unlimited`).
    FullTape,
    /// Fixed-size typed tape/window array holding up to `window_iters` iterations in stack memory.
    BoundedWindow { window_iters: usize },
    /// Online checkpoint compaction with `checkpoint_slots` snapshots and a `window_iters` replay window.
    CheckpointRecompute {
        checkpoint_slots: usize,
        window_iters: usize,
    },
}

/// Concrete tape and checkpoint allocation plan under a caller-specified [`MemoryBudget`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointPlan {
    pub budget: MemoryBudget,
    /// Byte size of one saved iteration frame (0 if loop saves no primal values).
    pub frame_bytes: usize,
    /// Byte size of one loop-entry checkpoint snapshot.
    pub checkpoint_state_bytes: usize,
    /// Selected loop execution strategy.
    pub strategy: LoopStrategy,
    /// Guaranteed peak bytes used by checkpoints + tape window arrays (for bounded modes).
    pub peak_bytes: usize,
    /// Number of checkpoints chosen for optimal binomial scheduling.
    pub checkpoint_slots: usize,
    /// Replay window capacity in iterations.
    pub window_iters: usize,
}

/// Computes `min(C(n, k), u32::MAX)` without overflow.
pub fn binomial_saturating(n: u32, k: u32) -> u32 {
    if k > n {
        return 0;
    }
    let k = k.min(n - k);
    let mut acc: u64 = 1;
    for i in 0..k {
        acc = acc.saturating_mul((n - i) as u64) / ((i + 1) as u64);
        if acc >= u32::MAX as u64 {
            return u32::MAX;
        }
    }
    acc as u32
}

/// Optimal Griewank-Walther (`Revolve`) split offset for `steps` iterations with `slots` checkpoints.
/// Returns a relative offset in `1..steps` (or `0` when `steps <= 1` or `slots == 0`).
pub fn revolve_split(steps: u32, slots: u32) -> u32 {
    if steps <= 1 || slots == 0 {
        return 0;
    }
    if slots == 1 {
        return steps / 2;
    }
    let mut reps: u32 = 1;
    while binomial_saturating(slots + reps, reps) < steps {
        reps = reps.saturating_add(1);
        if reps > 64 {
            return steps / 2;
        }
    }
    let b1 = binomial_saturating(slots + reps - 1, reps - 1);
    let b2 = binomial_saturating(slots + reps - 2, reps - 1);
    let b3 = binomial_saturating(slots + reps - 1, reps);
    let half = if steps <= b1.saturating_add(b2) {
        b1
    } else if steps > b3.saturating_add(b2) {
        steps.saturating_sub(b3)
    } else {
        b3.saturating_sub(binomial_saturating(slots + reps - 2, reps))
    };
    half.clamp(1, steps - 1)
}

/// Computes the exact ABI byte size of a struct with fields `field_tys` (including alignment padding).
pub fn struct_abi_bytes(module: &Module, field_tys: &[Type]) -> usize {
    let rule = match module.target.as_deref() {
        Some("web") | Some("wasm32") => LayoutRule::Wasm32Abi,
        _ => LayoutRule::Abi,
    };
    let mut offset = 0u64;
    let mut max_align = 1u64;
    for ty in field_tys {
        let (sz, al) = type_size_align(module, ty, rule).unwrap_or((8, 8));
        let align = u64::from(al.max(1));
        max_align = max_align.max(align);
        let rem = offset % align;
        if rem != 0 {
            offset = offset.saturating_add(align - rem);
        }
        offset = offset.saturating_add(u64::from(sz));
    }
    let rem = offset % max_align;
    if rem != 0 {
        offset = offset.saturating_add(max_align - rem);
    }
    offset as usize
}

fn abi_size(module: &Module, ty: &Type) -> Option<usize> {
    let rule = match module.target.as_deref() {
        Some("web") | Some("wasm32") => LayoutRule::Wasm32Abi,
        _ => LayoutRule::Abi,
    };
    type_size_align(module, ty, rule).map(|(sz, _)| sz as usize)
}

/// Estimates ABI storage bytes for `ty` in tape/checkpoint buffers.
pub fn storage_bytes(module: &Module, ty: &Type) -> usize {
    abi_size(module, ty).unwrap_or(8)
}

/// Fixed storage must be charged at its target ABI size, never an estimate.
pub(super) fn tape_bytes<'a>(
    module: &Module,
    orig: &Function,
    types: impl IntoIterator<Item = &'a Type>,
) -> Result<usize, AutodiffError> {
    types.into_iter().try_fold(0usize, |total, ty| {
        let size = abi_size(module, ty).ok_or_else(|| {
            AutodiffError::new("E_AD_BUDGET_EXCEEDED", "cannot size reverse tape at target ABI", &orig.name, orig.span)
        })?;
        total.checked_add(size).ok_or_else(|| {
            AutodiffError::new("E_AD_BUDGET_EXCEEDED", "reverse tape size overflows usize", &orig.name, orig.span)
        })
    })
}

impl MemoryBudget {
    /// Charge values retained for reverse execution before distributing
    /// the rest of the budget among checkpoint and replay buffers.
    pub(super) fn reserve(self, bytes: usize, func: &str, span: Span) -> Result<Self, AutodiffError> {
        let Self::Bytes(limit) = self else {
            return Ok(Self::Unlimited);
        };
        limit.checked_sub(bytes).map(Self::Bytes).ok_or_else(|| {
            AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!("fixed reverse tape ({bytes} B) exceeds budget {limit} B"),
                func,
                span,
            )
        })
    }
}

/// Plans loop tape/checkpoint allocation respecting `budget`.
///
/// Under [`MemoryBudget::Bytes`], guarantees `peak_bytes <= budget` whenever feasible
/// (including the two scalar loop frame locals `iter_frame` and `exit_frame`),
/// returning `E_AD_BUDGET_EXCEEDED` if even 1 checkpoint snapshot + 1-iter window + scalar frames cannot fit.
pub fn plan_loop_budget(
    budget: MemoryBudget,
    frame_bytes: usize,
    checkpoint_state_bytes: usize,
    has_loops: bool,
    func_name: &str,
    span: Span,
) -> Result<CheckpointPlan, AutodiffError> {
    plan_loop_budget_with_trips(budget, frame_bytes, checkpoint_state_bytes, has_loops, None, func_name, span)
}

pub(super) fn plan_loop_budget_with_trips(
    budget: MemoryBudget,
    frame_bytes: usize,
    checkpoint_state_bytes: usize,
    has_loops: bool,
    trips: Option<usize>,
    func_name: &str,
    span: Span,
) -> Result<CheckpointPlan, AutodiffError> {
    if !has_loops {
        budget.reserve(frame_bytes, func_name, span)?;
        return Ok(CheckpointPlan {
            budget,
            frame_bytes,
            checkpoint_state_bytes: 0,
            strategy: LoopStrategy::FullTape,
            peak_bytes: frame_bytes,
            checkpoint_slots: 0,
            window_iters: 0,
        });
    }

    match budget {
        MemoryBudget::Unlimited => Ok(CheckpointPlan {
            budget,
            frame_bytes,
            checkpoint_state_bytes: 0,
            strategy: LoopStrategy::FullTape,
            peak_bytes: frame_bytes,
            checkpoint_slots: 0,
            window_iters: 0,
        }),
        MemoryBudget::Bytes(limit) => {
            let eff_frame = frame_bytes.max(4); // at least 4 bytes for iteration pred tag
            let eff_state = checkpoint_state_bytes.max(4);
            let min_err = |msg: String| AutodiffError::new("E_AD_BUDGET_EXCEEDED", msg, func_name, span);
            let scalar_frame_bytes = eff_frame
                .checked_mul(2) // scalar `iter_frame` + `exit_frame`
                .ok_or_else(|| min_err(format!("scalar frame bytes overflow usize for frame={eff_frame} B")))?;
            let min_required = eff_state
                .checked_add(eff_frame)
                .and_then(|v| v.checked_add(scalar_frame_bytes))
                .ok_or_else(|| {
                    min_err(format!(
                        "minimum checkpoint + 1-iter window + scalar frames overflows usize (state={eff_state} B, frame={eff_frame} B)"
                    ))
                })?;
            if limit < min_required {
                return Err(min_err(format!(
                    "memory budget {limit} B is smaller than minimum checkpoint + 1-iter window + scalar frames ({min_required} B: state={eff_state} B, frame={eff_frame} B, scalar_frames={scalar_frame_bytes} B)"
                )));
            }
            // Reserve scalar `iter_frame` + `exit_frame`, then split remaining bytes between
            // checkpoints (cut replay depth logarithmically) and window (cut replay count linearly).
            let loop_buf_limit = limit - scalar_frame_bytes;
            let max_total_cps = ((loop_buf_limit - eff_frame) / eff_state).clamp(1, 64);
            // With at most two windows, one snapshot at iteration zero
            // covers the entire prefix in a single replay. Putting every
            // other available byte toward the window minimizes that prefix.
            const MAX_WINDOW: usize = 256;
            let pinned_window = ((loop_buf_limit - eff_state) / eff_frame).min(MAX_WINDOW);
            let pinned = trips.filter(|&n| n > 0 && n <= 2 * pinned_window);
            let cp_slots = if pinned.is_some() || max_total_cps == 1 {
                1
            } else {
                // Aim for ~40% checkpoints (capped at 16) and ~60% contiguous replay window.
                let target_cp_bytes = ((loop_buf_limit as u128) * 2 / 5) as usize;
                (target_cp_bytes / eff_state).clamp(2, 16.min(max_total_cps))
            };
            let cp_bytes = cp_slots.saturating_mul(eff_state);
            let rem_bytes = loop_buf_limit.saturating_sub(cp_bytes);
            let window_limit = pinned.unwrap_or(MAX_WINDOW).min(MAX_WINDOW);
            let window_iters = (rem_bytes / eff_frame).clamp(1, window_limit);
            let peak_bytes = cp_bytes
                .saturating_add(window_iters.saturating_mul(eff_frame))
                .saturating_add(scalar_frame_bytes);
            Ok(CheckpointPlan {
                budget,
                frame_bytes: eff_frame,
                checkpoint_state_bytes: eff_state,
                strategy: LoopStrategy::CheckpointRecompute {
                    checkpoint_slots: cp_slots,
                    window_iters,
                },
                peak_bytes,
                checkpoint_slots: cp_slots,
                window_iters,
            })
        }
    }
}

/// Allocates a strict shared [`MemoryBudget::Bytes`] limit across multiple loops
/// given `(frame_bytes, state_bytes, entry_snap_bytes)` per loop.
///
/// Guarantees the sum of all per-loop checkpoint buffers, replay windows,
/// scalar `iter_frame`/`exit_frame` locals, and top-level `entry_snap` locals
/// stays `<= limit`, failing closed with `E_AD_BUDGET_EXCEEDED` otherwise.
pub fn plan_multi_loop_budget(
    budget: MemoryBudget,
    loops: &[(usize, usize, usize)],
    func_name: &str,
    span: Span,
) -> Result<Vec<CheckpointPlan>, AutodiffError> {
    let min_err = |msg: String| AutodiffError::new("E_AD_BUDGET_EXCEEDED", msg, func_name, span);
    let MemoryBudget::Bytes(limit) = budget else {
        return Ok(loops
            .iter()
            .map(|&(fb, sb, _)| CheckpointPlan {
                budget,
                frame_bytes: fb,
                checkpoint_state_bytes: sb,
                strategy: LoopStrategy::FullTape,
                peak_bytes: fb,
                checkpoint_slots: 0,
                window_iters: 0,
            })
            .collect());
    };
    if loops.is_empty() {
        return Ok(Vec::new());
    }

    let mut total_frame = 0usize;
    let mut total_state = 0usize;
    let mut total_min = 0usize;
    let mut mins = Vec::with_capacity(loops.len());
    for &(fb, sb, es) in loops {
        let eff_frame = fb.max(4);
        let eff_state = sb.max(4);
        let scalar_frames = eff_frame
            .checked_mul(2)
            .ok_or_else(|| min_err(format!("scalar frame bytes overflow usize for frame={eff_frame} B")))?;
        let min_i = eff_state
            .checked_add(eff_frame)
            .and_then(|v| v.checked_add(scalar_frames))
            .and_then(|v| v.checked_add(es))
            .ok_or_else(|| {
                min_err(format!(
                    "minimum multi-loop checkpoint + window + scalar frames overflows usize (state={eff_state} B, frame={eff_frame} B, entry_snap={es} B)"
                ))
            })?;
        total_frame = total_frame.saturating_add(eff_frame);
        total_state = total_state.saturating_add(eff_state);
        total_min = total_min
            .checked_add(min_i)
            .ok_or_else(|| min_err("combined multi-loop minimum budget overflows usize".to_owned()))?;
        mins.push((eff_frame, eff_state, es, min_i));
    }

    if limit < total_min {
        return Err(min_err(format!(
            "multi-loop budget {limit} B is smaller than minimum checkpointed requirement ({total_min} B across {} loops; per-iter frames={total_frame} B, state={total_state} B incl. scalar iter_frame/exit_frame)",
            loops.len()
        )));
    }

    let extra = limit - total_min;
    let mut allocs = Vec::with_capacity(loops.len());
    let mut distributed = 0usize;
    let mut heaviest_idx = 0usize;
    for (i, &(_, _, _, min_i)) in mins.iter().enumerate() {
        if min_i > mins[heaviest_idx].3 {
            heaviest_idx = i;
        }
        let share = ((extra as u128) * (min_i as u128) / (total_min as u128)) as usize;
        distributed += share;
        allocs.push(min_i + share);
    }
    allocs[heaviest_idx] += extra - distributed;

    let mut plans = Vec::with_capacity(loops.len());
    for (&(eff_frame, eff_state, es, _), alloc_i) in mins.iter().zip(allocs) {
        let mut p = plan_loop_budget(
            MemoryBudget::Bytes(alloc_i - es),
            eff_frame,
            eff_state,
            true,
            func_name,
            span,
        )?;
        // The nested planner sees only buffer capacity. Return the full
        // per-loop allocation, including the entry snapshot in both fields.
        p.budget = MemoryBudget::Bytes(alloc_i);
        p.peak_bytes = p.peak_bytes.checked_add(es)
            .ok_or_else(|| min_err("loop entry snapshot overflows usize".to_owned()))?;
        plans.push(p);
    }
    Ok(plans)
}
