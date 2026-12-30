use super::super::*;

pub(crate) fn emit_slice_check_helpers(
    out: &mut String,
    checks: &std::collections::BTreeSet<(u32, u32)>,
    target: Target,
    tbaa: &crate::tbaa::Tbaa,
    trap_mode: TrapMode,
) {
    let cold_true = tbaa.cold_trap_true();
    for &(elem_sz, elem_align) in checks {
        let stride = align_up(elem_sz, elem_align);
        let len_ty = if target == Target::Native { "i64" } else { "i32" };
        let _ = writeln!(
            out,
            "define internal void @__slime_chk_slice_{elem_sz}_{elem_align}(ptr %data_p, {len_ty} %len) cold noinline noreturn nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let bytes = match target {
            Target::Native => {
                let _ = writeln!(out, "  %ovf = icmp ugt i64 %len, 4294967295");
                let _ = writeln!(out, "  br i1 %ovf, label %len_bad, label %len_ok{cold_true}");
                let _ = writeln!(out, "len_bad:");
                emit_helper_trap(out, trap_mode, TrapCode::IntegerOverflow, "%len", "0");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "len_ok:");
                if stride > 1 {
                    let _ = writeln!(out, "  %pair = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 %len, i64 {stride})");
                    let _ = writeln!(out, "  %bytes = extractvalue {{ i64, i1 }} %pair, 0");
                    let _ = writeln!(out, "  %mul_ovf = extractvalue {{ i64, i1 }} %pair, 1");
                    let _ = writeln!(out, "  %too_big = icmp ugt i64 %bytes, 9223372036854775807");
                    let _ = writeln!(out, "  %sbad = or i1 %mul_ovf, %too_big");
                    let _ = writeln!(out, "  br i1 %sbad, label %span_bad, label %span_ok{cold_true}");
                    let _ = writeln!(out, "span_bad:");
                    if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                        let _ = writeln!(out, "  %sb_len64 = zext i32 %len to i64");
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%sb_len64", "0");
                    } else {
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%len", "0");
                    }
                    let _ = writeln!(out, "  unreachable");
                    let _ = writeln!(out, "span_ok:");
                    "%bytes"
                } else {
                    "%len"
                }
            }
            Target::Wasm32 => {
                if stride > 0 {
                    let _ = writeln!(out, "  %pair = call {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32 %len, i32 {stride})");
                    let _ = writeln!(out, "  %bytes = extractvalue {{ i32, i1 }} %pair, 0");
                    let _ = writeln!(out, "  %mul_ovf = extractvalue {{ i32, i1 }} %pair, 1");
                    let _ = writeln!(out, "  %too_big = icmp ugt i32 %bytes, 2147483647");
                    let _ = writeln!(out, "  %sbad = or i1 %mul_ovf, %too_big");
                    let _ = writeln!(out, "  br i1 %sbad, label %span_bad, label %span_ok{cold_true}");
                    let _ = writeln!(out, "span_bad:");
                    if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                        let _ = writeln!(out, "  %sb_len64 = zext i32 %len to i64");
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%sb_len64", "0");
                    } else {
                        emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%len", "0");
                    }
                    let _ = writeln!(out, "  unreachable");
                    let _ = writeln!(out, "span_ok:");
                    "%bytes"
                } else {
                    "0"
                }
            }
        };
        if elem_sz > 0 {
            let _ = writeln!(out, "  %is_null = icmp eq ptr %data_p, null");
            let _ = writeln!(out, "  br i1 %is_null, label %null_bad, label %null_ok{cold_true}");
            let _ = writeln!(out, "null_bad:");
            emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "0", "0");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "null_ok:");
            let _ = writeln!(out, "  %pi = ptrtoint ptr %data_p to {len_ty}");
            let _ = writeln!(out, "  %end = add {len_ty} %pi, {bytes}");
            let _ = writeln!(out, "  %wraps = icmp ult {len_ty} %end, %pi");
            let _ = writeln!(out, "  br i1 %wraps, label %wrap_bad, label %range_ok{cold_true}");
            let _ = writeln!(out, "wrap_bad:");
            if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                let _ = writeln!(out, "  %wb_pi64 = zext i32 %pi to i64");
                let _ = writeln!(out, "  %wb_len64 = zext i32 %len to i64");
                emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%wb_pi64", "%wb_len64");
            } else {
                emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%pi", "%len");
            }
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "range_ok:");
            if target == Target::Wasm32 {
                let _ = writeln!(out, "  %pages = call i32 @llvm.wasm.memory.size.i32(i32 0)");
                let _ = writeln!(out, "  %pages64 = zext i32 %pages to i64");
                let _ = writeln!(out, "  %cap = shl i64 %pages64, 16");
                let _ = writeln!(out, "  %end64 = zext i32 %end to i64");
                let _ = writeln!(out, "  %outside = icmp ugt i64 %end64, %cap");
                let _ = writeln!(out, "  br i1 %outside, label %mem_bad, label %mem_ok{cold_true}");
                let _ = writeln!(out, "mem_bad:");
                emit_helper_trap(out, trap_mode, TrapCode::OutOfBounds, "%end64", "%cap");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "mem_ok:");
            }
            if elem_align > 1 {
                let _ = writeln!(out, "  %rem = and {len_ty} %pi, {}", elem_align - 1);
                let _ = writeln!(out, "  %mis = icmp ne {len_ty} %rem, 0");
                let _ = writeln!(out, "  br i1 %mis, label %align_bad, label %unreach{cold_true}");
                let _ = writeln!(out, "align_bad:");
                if trap_mode == TrapMode::TrapSite && target == Target::Wasm32 {
                    let _ = writeln!(out, "  %ab_pi64 = zext i32 %pi to i64");
                    emit_helper_trap(out, trap_mode, TrapCode::Alignment, "%ab_pi64", &elem_align.to_string());
                } else {
                    emit_helper_trap(out, trap_mode, TrapCode::Alignment, "%pi", &elem_align.to_string());
                }
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "unreach:");
            }
        }
        let _ = writeln!(out, "  unreachable");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }
}
