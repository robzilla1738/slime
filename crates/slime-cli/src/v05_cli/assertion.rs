//! Reproduce the exact assertion that served as a recorded test's oracle.
use super::{Revision, Verdict};
use slime_mir::{
    BlockId, ConstValue, FuncId, Function, GlobalDef, GlobalId, Operand, Rvalue, Span, Statement,
    Terminator, TrapCode, Type,
};
use slime_vm::{Vm, VmError};
use Verdict::{Diverged, Inconclusive};

use slime_replay::task_orders::Cleanup;
use slime_replay::vm_trace::Scalar;

pub(super) fn completed_cleanup(original: &Vm<'_>, candidate: &Vm<'_>) -> Result<(), Verdict> {
    slime_replay::task_orders::completed_cleanup(original, candidate).map_err(Inconclusive)
}

// A static source offset cannot distinguish different visits to a loop.
// Reject a repeated call/assertion site without rejecting unrelated loops.
fn repeated_site(f: &Function, site: Span) -> bool {
    for block in &f.blocks {
        if !matches!(block.terminator, Terminator::Call { span, .. } if span == site)
            && !block
                .stmts
                .iter()
                .any(|s| matches!(s, Statement::Assert { span, .. } if *span == site))
        {
            continue;
        }
        let mut visited = vec![false; f.blocks.len()];
        let mut pending = block.terminator.successors();
        while let Some(next) = pending.pop() {
            if next == block.id {
                return true;
            }
            if !visited[next.index()] {
                visited[next.index()] = true;
                pending.extend(f.blocks[next.index()].terminator.successors());
            }
        }
    }
    false
}

fn relocate(
    original: &Revision,
    candidate: &Revision,
    stack: &[(FuncId, Span)],
) -> Result<Vec<(FuncId, Span)>, Verdict> {
    let mut wanted = Vec::with_capacity(stack.len());
    for &(id, site) in stack {
        let old = &original.mir.functions[id.index()];
        let new = candidate
            .mir
            .func_by_name(&old.name)
            .ok_or_else(|| Diverged(format!("missing assertion frame {}", old.name)))?;
        let body = original
            .test_body(old)
            .ok_or_else(|| Inconclusive("assertion frame source unavailable".into()))?;
        if candidate.test_body(new) != Some(body) {
            return Err(Diverged(format!(
                "recorded assertion frame {} changed",
                old.name
            )));
        }
        if site.file != old.span.file || site.start < old.span.start || site.end > old.span.end {
            return Err(Inconclusive(
                "assertion frame has no source location".into(),
            ));
        }
        if wanted.iter().any(|&(fid, _)| fid == new.id) || repeated_site(old, site) {
            return Err(Inconclusive(
                "cannot identify a particular loop or recursive assertion visit".into(),
            ));
        }
        let mapped = Span::new(
            new.span.file,
            new.span.start + (site.start - old.span.start),
            new.span.start + (site.end - old.span.start),
        );
        wanted.push((new.id, mapped));
    }
    Ok(wanted)
}

fn probe_stack<'m>(
    module: &'m slime_mir::Module,
    entry: &str,
    wanted: &[(FuncId, Span)],
) -> Result<Vm<'m>, Verdict> {
    let mut vm = Vm::new(module);
    vm.trace_collections();
    match vm.call_by_name(entry, vec![]) {
        Err(VmError::Trap {
            code: TrapCode::AssertFailed,
            span,
            ..
        }) if span == wanted[0].1 && vm.last_trap().is_some_and(|t| t.stack == wanted) => Ok(vm),
        _ => Err(Inconclusive(
            "candidate did not execute the recorded assertion through the same calls".into(),
        )),
    }
}

// An arithmetic trap can interrupt evaluation before the assertion runs.
// Only an assertion enclosing the failing site can supply its expectation.
fn enclosing_assertion(f: &Function, site: Span) -> Option<Span> {
    f.blocks
        .iter()
        .flat_map(|block| &block.stmts)
        .filter_map(|stmt| match stmt {
            Statement::Assert {
                span,
                code: TrapCode::AssertFailed,
                ..
            } if site.file == span.file && site.start >= span.start && site.end <= span.end => {
                Some(*span)
            }
            _ => None,
        })
        .min_by_key(|span| span.end - span.start)
}

fn scalar_zero(ty: &Type) -> Result<ConstValue, Verdict> {
    Ok(match ty {
        Type::Bool => ConstValue::Bool(false),
        Type::I32 => ConstValue::I32(0),
        Type::U32 => ConstValue::U32(0),
        Type::I64 => ConstValue::I64(0),
        Type::U64 => ConstValue::U64(0),
        Type::F32 => ConstValue::F32(0.0),
        Type::F64 => ConstValue::F64(0.0),
        _ => {
            return Err(Inconclusive(
                "cannot compare non-scalar assertion operands".into(),
            ))
        }
    })
}

fn scalar_constant(value: Scalar) -> ConstValue {
    match value {
        Scalar::Bool(x) => ConstValue::Bool(x),
        Scalar::I32(x) => ConstValue::I32(x),
        Scalar::U32(x) => ConstValue::U32(x),
        Scalar::I64(x) => ConstValue::I64(x),
        Scalar::U64(x) => ConstValue::U64(x),
        Scalar::F32(x) => ConstValue::F32(f32::from_bits(x)),
        Scalar::F64(x) => ConstValue::F64(f64::from_bits(x)),
    }
}

struct ObservedCall {
    block: BlockId,
    inputs: Vec<Scalar>,
    output: Option<Scalar>,
}

// Stop before the original trap or on the candidate's normal return edge.
// Both probes must hit the identical call through the recorded stack.
fn observe_call(
    revision: &Revision,
    entry: &str,
    stack: &[(FuncId, Span)],
    callee: &str,
    capture_return: bool,
) -> Result<ObservedCall, Verdict> {
    let (caller, span) = stack[0];
    let target = revision
        .mir
        .func_by_name(callee)
        .ok_or_else(|| Diverged(format!("missing assertion operand {callee}")))?;
    let calls = revision.mir.functions[caller.index()]
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator {
            Terminator::Call {
                span: site,
                callee: Operand::FuncRef(id),
                args,
                ..
            } if *site == span && *id == target.id => Some((block.id, args)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [(block, args)] = calls.as_slice() else {
        return Err(Inconclusive(
            "cannot identify the original assertion call".into(),
        ));
    };
    let mut probe = revision.mir.clone();
    let mut slots = Vec::new();
    let stop = if capture_return {
        let function = &mut probe.functions[caller.index()];
        let stop = function.add_block();
        let Terminator::Call { next, .. } = &mut function.block_mut(*block).terminator else {
            unreachable!()
        };
        *next = stop;
        stop
    } else {
        *block
    };
    let mut save = |at: BlockId, ty: &Type, value: Operand| -> Result<(), Verdict> {
        let init = scalar_zero(ty)?;
        let global = probe.add_global(GlobalDef {
            id: GlobalId(0),
            name: format!("__probe_{}", slots.len()),
            ty: init.ty(),
            init,
            is_param: false,
            is_mut: true,
            span,
        });
        slots.push(global);
        probe.functions[caller.index()]
            .block_mut(at)
            .stmts
            .push(Statement::WriteGlobal {
                global,
                value,
                span,
            });
        Ok(())
    };
    for (param, value) in target.locals.iter().zip(args.iter()) {
        save(*block, &param.ty, value.clone())?;
    }
    if capture_return {
        let Terminator::Call {
            dst: Some(place), ..
        } = &revision.mir.functions[caller.index()].blocks[block.index()].terminator
        else {
            return Err(Inconclusive("missing assertion result".into()));
        };
        save(stop, &target.ret_ty, Operand::Copy(place.clone()))?;
    }
    probe.functions[caller.index()].block_mut(stop).terminator = Terminator::Trap {
        code: TrapCode::AssertFailed,
        span,
    };
    let vm = probe_stack(&probe, entry, stack)?;
    let mut inputs = slots
        .into_iter()
        .map(|id| {
            vm.read_global(id)
                .and_then(Scalar::from_value)
                .ok_or_else(|| Inconclusive("missing assertion input".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let output = if capture_return { inputs.pop() } else { None };
    Ok(ObservedCall {
        block: *block,
        inputs,
        output,
    })
}

// Re-evaluate the original expression, including the original expected-value
// helpers. Replace only the interrupted call with the observed scalar result.
// Stop immediately after the assertion so later test failures are unrelated.
fn check_original_expression(
    original: &Revision,
    entry: &str,
    stack: &[(FuncId, Span)],
    assertion: Span,
    block: BlockId,
    result: Scalar,
) -> Result<(), Verdict> {
    let mut probe = original.mir.clone();
    let (id, span) = stack[0];
    let function = &mut probe.functions[id.index()];
    let call = function.block_mut(block);
    let Terminator::Call {
        dst: Some(place),
        next,
        ..
    } = &call.terminator
    else {
        return Err(Inconclusive("missing original assertion result".into()));
    };
    call.stmts.push(Statement::Assign {
        place: place.clone(),
        rvalue: Rvalue::Use(Operand::Const(scalar_constant(result))),
        span,
    });
    call.terminator = Terminator::Goto(*next);
    let mut sites = 0;
    for block in &mut function.blocks {
        if let Some(index) = block.stmts.iter().position(|stmt| {
            matches!(stmt, Statement::Assert { span, code: TrapCode::AssertFailed, .. } if *span == assertion)
        }) {
            sites += 1;
            block.stmts.truncate(index + 1);
            block.terminator = Terminator::Trap { code: TrapCode::Unreachable, span: assertion };
        }
    }
    if sites != 1 {
        return Err(Inconclusive("ambiguous original assertion".into()));
    }
    let mut vm = Vm::new(&probe);
    let mut expected = stack.to_vec();
    expected[0].1 = assertion;
    match vm.call_by_name(entry, vec![]) {
        Err(VmError::Trap { code, .. }) if vm.last_trap().is_some_and(|t| t.stack == expected) => {
            match code {
                TrapCode::Unreachable => Ok(()),
                TrapCode::AssertFailed => Err(Diverged(
                    "candidate result fails the original assertion".into(),
                )),
                _ => Err(Inconclusive("original assertion evaluation trapped".into())),
            }
        }
        _ => Err(Inconclusive(
            "could not evaluate the original assertion".into(),
        )),
    }
}

// A wrapper may be repaired along with its callee. When its body changes,
// require one unambiguous direct call in each revision instead of trusting
// an old byte offset or matching by the arguments we need to verify.
fn unique_call(caller: &Function, target: FuncId) -> Result<Span, Verdict> {
    let mut sites = caller
        .blocks
        .iter()
        .filter_map(|block| match block.terminator {
            Terminator::Call {
                callee: Operand::FuncRef(id),
                span,
                ..
            } if id == target => Some(span),
            _ => None,
        });
    match (sites.next(), sites.next()) {
        (Some(site), None) if !repeated_site(caller, site) => Ok(site),
        _ => Err(Inconclusive(format!(
            "cannot identify a single recorded call in {}",
            caller.name
        ))),
    }
}

fn verify_nested_inputs(
    original: &Revision,
    candidate: &Revision,
    entry: &str,
    path: &[(FuncId, Span)],
    mut mapped: Vec<(FuncId, Span)>,
) -> Result<(), Verdict> {
    // VM stacks are innermost first. Extend the frozen assertion stack one
    // caller at a time, checking the actual arguments on each edge.
    for index in (1..path.len() - mapped.len()).rev() {
        let (id, site) = path[index];
        let old = &original.mir.functions[id.index()];
        let new = candidate
            .mir
            .func_by_name(&old.name)
            .ok_or_else(|| Diverged(format!("missing assertion operand {}", old.name)))?;
        let target = &original.mir.functions[path[index - 1].0.index()];
        let current = candidate
            .mir
            .func_by_name(&target.name)
            .ok_or_else(|| Diverged(format!("missing assertion operand {}", target.name)))?;
        if mapped.iter().any(|&(caller, _)| caller == new.id) {
            return Err(Inconclusive(
                "cannot identify recursive assertion calls".into(),
            ));
        }
        let new_site = if original.test_body(old).is_some()
            && original.test_body(old) == candidate.test_body(new)
        {
            relocate(original, candidate, &[(id, site)])?[0].1
        } else {
            if unique_call(old, target.id)? != site {
                return Err(Inconclusive("cannot identify the interrupted call".into()));
            }
            unique_call(new, current.id)?
        };
        mapped.insert(0, (new.id, new_site));
        let before = observe_call(original, entry, &path[index..], &target.name, false)?;
        let after = observe_call(candidate, entry, &mapped, &target.name, false)?;
        if before.inputs != after.inputs {
            return Err(Diverged(format!(
                "recorded assertion call inputs changed for {}",
                target.name
            )));
        }
    }
    Ok(())
}

// The normal candidate already passed. Fail its assertion deliberately in a
// separate module to distinguish reaching it from silently bypassing it.
pub(super) fn verify(
    original: &Revision,
    candidate: &Revision,
    entry: &str,
    baseline: &Vm<'_>,
) -> Result<bool, Verdict> {
    let trap = baseline
        .last_trap()
        .ok_or_else(|| Inconclusive("no recorded assertion stack".into()))?;
    if trap
        .stack
        .last()
        .is_none_or(|(id, _)| original.mir.functions[id.index()].name != entry)
    {
        return Err(Inconclusive(
            "assertion did not originate in the recorded entry".into(),
        ));
    }
    let Some((index, assertion)) =
        trap.stack
            .iter()
            .enumerate()
            .find_map(|(index, &(id, site))| {
                enclosing_assertion(&original.mir.functions[id.index()], site)
                    .map(|span| (index, span))
            })
    else {
        return Ok(false);
    };
    let stack = &trap.stack[index..];
    let subject = if index > 0 {
        Some((trap.stack[index - 1].0, stack[0].1))
    } else if trap.code == TrapCode::AssertFailed && trap.span == assertion {
        super::assertion_operands::subject(&original.mir.functions[stack[0].0.index()], assertion)
    } else {
        return Err(Inconclusive(
            "cannot verify an interrupted inline assertion".into(),
        ));
    };
    if let Some((callee, span)) = subject {
        let mut frames = stack.to_vec();
        frames[0].1 = span;
        let calls = relocate(original, candidate, &frames)?;
        let target = &original.mir.functions[callee.index()];
        let before = observe_call(original, entry, &frames, &target.name, false)?;
        let after = observe_call(candidate, entry, &calls, &target.name, true)?;
        if before.inputs != after.inputs {
            return Err(Diverged("recorded assertion call inputs changed".into()));
        }
        let result = after
            .output
            .ok_or_else(|| Inconclusive("missing candidate result".into()))?;
        if scalar_constant(result).ty() != target.ret_ty {
            return Err(Diverged("assertion operand type changed".into()));
        }
        if index > 0 {
            verify_nested_inputs(original, candidate, entry, &trap.stack, calls)?;
        }
        check_original_expression(original, entry, &frames, assertion, before.block, result)?;
    }
    let mut probe = candidate.mir.clone();
    let mut frames = stack.to_vec();
    frames[0].1 = assertion;
    let wanted = relocate(original, candidate, &frames)?;
    let (id, site) = wanted[0];
    let mut found = 0;
    for block in &mut probe.functions[id.index()].blocks {
        for stmt in &mut block.stmts {
            if let Statement::Assert {
                span,
                code: TrapCode::AssertFailed,
                cond,
            } = stmt
            {
                if *span == site {
                    found += 1;
                    *cond = Operand::Const(ConstValue::Bool(false));
                }
            }
        }
    }
    if found != 1 {
        return Err(Inconclusive(
            "cannot identify one matching assertion".into(),
        ));
    }
    let vm = probe_stack(&probe, entry, &wanted)?;
    let prior = Cleanup::read(baseline);
    let now = Cleanup::read(&vm);
    if prior != now {
        return Err(Inconclusive(format!(
            "cleanup at assertion changed from {prior:?} to {now:?}"
        )));
    }
    slime_replay::task_orders::compare_releases(baseline, &vm, false).map_err(Inconclusive)?;
    Ok(true)
}
