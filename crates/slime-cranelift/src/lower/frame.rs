//! A native prologue allocates stack slots before the first IR instruction.
//! Budget large frames in a separate, small entry point before calling the body.
use super::*;
use crate::trampoline::{CTX_MAX_STACK_BYTES_OFF, CTX_STACK_BYTES_OFF};

pub(super) fn define_body(
    jit: &mut JITModule,
    fb_ctx: &mut FunctionBuilderContext,
    ctx: &mut cranelift_codegen::Context,
    entry: ClFuncId,
    function: &Function,
) -> Result<(), String> {
    let slots = ctx
        .func
        .sized_stack_slots
        .values()
        .fold(0u64, |bytes, slot| {
            bytes.saturating_add(u64::from(slot.size).next_multiple_of(1 << slot.align_shift))
        });
    let body = if slots >= crate::limits::STACK_FRAME_TRACK_THRESHOLD_BYTES {
        jit.declare_anonymous_function(&ctx.func.signature)
            .map_err(|e| e.to_string())?
    } else {
        entry
    };
    jit.define_function(body, ctx)
        .map_err(|e| format!("Cranelift compile failed for `{}`: {:?}", function.name, e))?;
    if body == entry {
        return Ok(());
    }
    // The final layout also covers spill slots, saved registers and outgoing arguments.
    let layout = ctx
        .compiled_code()
        .and_then(|code| code.buffer.frame_layout())
        .ok_or_else(|| format!("missing frame layout for `{}`", function.name))?;
    let frame_bytes = u64::from(layout.frame_to_fp_offset);
    let mut guard = jit.make_context();
    guard.func.signature = unified_signature(jit);
    let callee = jit.declare_func_in_func(body, &mut guard.func);
    let mut builder = FunctionBuilder::new(&mut guard.func, fb_ctx);
    let start = builder.create_block();
    let fail = builder.create_block();
    let run = builder.create_block();
    builder.append_block_params_for_function_params(start);
    builder.switch_to_block(start);
    let params = builder.block_params(start);
    let args = [params[0], params[1], params[2]];
    let ctx_ptr = args[0];
    let flags = MemFlagsData::new();
    let used = builder
        .ins()
        .load(types::I64, flags, ctx_ptr, CTX_STACK_BYTES_OFF);
    let limit = builder
        .ins()
        .load(types::I64, flags, ctx_ptr, CTX_MAX_STACK_BYTES_OFF);
    let charge = builder.ins().iconst(types::I64, frame_bytes as i64);
    let (next, overflow) = builder.ins().uadd_overflow(used, charge);
    let over = builder.ins().icmp(IntCC::UnsignedGreaterThan, next, limit);
    let rejected = builder.ins().bor(overflow, over);
    builder.ins().brif(rejected, fail, &[], run, &[]);

    builder.switch_to_block(fail);
    let span = function.span;
    for (offset, value) in [
        (CTX_TRAP_SPAN_FILE_OFF, span.file as i64),
        (CTX_TRAP_SPAN_START_OFF, span.start as i64),
        (CTX_TRAP_SPAN_END_OFF, span.end as i64),
        (CTX_TRAP_OPERAND_KIND_OFF, TrapOperandKind::Oom as i64),
    ] {
        let word = builder.ins().iconst(types::I32, value);
        builder.ins().store(flags, word, ctx_ptr, offset);
    }
    let oom = builder
        .ins()
        .iconst(types::I32, TrapCode::OutOfMemory as i64);
    builder
        .ins()
        .store(flags, charge, ctx_ptr, CTX_TRAP_VAL0_OFF);
    builder
        .ins()
        .store(flags, limit, ctx_ptr, CTX_TRAP_VAL1_OFF);
    builder.ins().store(flags, oom, ctx_ptr, CTX_TRAP_CODE_OFF);
    builder.ins().return_(&[oom]);

    builder.switch_to_block(run);
    builder
        .ins()
        .store(flags, next, ctx_ptr, CTX_STACK_BYTES_OFF);
    let call = builder.ins().call(callee, &args);
    let status = builder.inst_results(call)[0];
    builder
        .ins()
        .store(flags, used, ctx_ptr, CTX_STACK_BYTES_OFF);
    builder.ins().return_(&[status]);
    builder.seal_all_blocks();
    builder.finalize(jit.target_config());
    jit.define_function(entry, &mut guard)
        .map_err(|e| format!("frame guard for `{}` failed: {e}", function.name))
}

/// Reuse equal-size slots only after the previous value is dead on every path.
/// Implicit failure cleanups, resumable entries and shadow bounds keep their
/// original storage. The native prologue still charges the actual layout.
pub(super) fn local_slots(
    builder: &mut FunctionBuilder<'_>,
    function: &Function,
    sizes: &[u32],
    failures: &std::collections::BTreeMap<slime_mir::BlockId, Vec<LocalId>>,
    ordinary: bool,
) -> Vec<StackSlot> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut allocate = |size| {
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 4))
    };
    if !ordinary
        || sizes.iter().map(|&s| u64::from(s)).sum::<u64>()
            < crate::limits::STACK_FRAME_TRACK_THRESHOLD_BYTES
    {
        return sizes.iter().copied().map(allocate).collect();
    }
    let mut intervals = slime_mir::borrow::temporary_intervals(function);
    for id in failures.values().flatten() {
        intervals[id.index()] = None;
    }
    let mut schedule = Vec::new();
    let mut slots = vec![None; sizes.len()];
    for (i, &size) in sizes.iter().enumerate() {
        if let Some((first, last)) = intervals[i] {
            schedule.push((first, i, last));
        } else {
            slots[i] = Some(allocate(size));
        }
    }
    schedule.sort_unstable();
    let mut pool: HashMap<u32, BinaryHeap<Reverse<(usize, StackSlot)>>> = HashMap::new();
    for (first, i, last) in schedule {
        let available = pool.entry(sizes[i]).or_default();
        let slot = match available.peek() {
            Some(&Reverse((end, slot))) if end < first => {
                available.pop();
                slot
            }
            _ => allocate(sizes[i]),
        };
        slots[i] = Some(slot);
        available.push(Reverse((last, slot)));
    }
    slots
        .into_iter()
        .map(|s| s.expect("all locals assigned"))
        .collect()
}
