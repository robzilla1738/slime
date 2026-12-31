use std::collections::BTreeSet;
use std::path::PathBuf;

/// Slime emits unquoted local names for its guards. Anchor the instruction
/// at the assignment so comments, strings and metadata cannot create guards.
fn assignments(llvm_ir: &str) -> impl Iterator<Item = (&str, &str)> {
    llvm_ir.lines().filter_map(|line| {
        let (name, op) = line.trim_start().strip_prefix('%')?.split_once(" = ")?;
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-'));
        valid.then_some((name, op))
    })
}

pub(super) fn has_depth_guard(llvm_ir: &str) -> bool {
    assignments(llvm_ir).any(|(name, op)| {
        name == "__slime_saved_depth"
            && (op.starts_with("load i32, ptr @__slime_depth,")
                || op.starts_with("load i32, ptr %__slime_task_depth,")
                || op.starts_with("call i32 @__slime_frame_push(i32 "))
    })
}

/// Sum and largest frame in the emitted stack guards, before LLVM can
/// optimize out dead allocas. Debug metadata may follow the call.
pub(super) fn guarded_ir_frames(llvm_ir: &str) -> (u64, u64) {
    const CALL: &str =
        "call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 ";
    assignments(llvm_ir)
        .filter_map(|(_, op)| op.strip_prefix(CALL))
        .filter_map(|rest| rest.split_once(')')?.0.parse::<u64>().ok())
        .fold((0u64, 0u64), |(sum, max), frame| {
            (sum.saturating_add(frame), max.max(frame))
        })
}

/// Collects external `@symbol` identifiers referenced in LLVM IR bodies,
/// skipping comments, quoted string literals, `declare` lines, and symbols
/// defined within the module itself.
pub fn ir_referenced_symbols(llvm_ir: &str) -> BTreeSet<&str> {
    let mut defined = BTreeSet::new();
    let mut refs = BTreeSet::new();
    let is_sym = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$');
    for line in llvm_ir.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with("declare ") {
            continue;
        }
        let is_define = trimmed.starts_with("define ");
        let is_global_def = trimmed.starts_with('@');
        let bytes = trimmed.as_bytes();
        let mut i = 0;
        let mut in_str = false;
        let mut first_sym = true;
        while i < bytes.len() {
            let b = bytes[i];
            if in_str {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    in_str = false;
                }
                i += 1;
                continue;
            }
            if b == b';' {
                break;
            }
            if b == b'"' {
                in_str = true;
                i += 1;
                continue;
            }
            if b == b'@' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && is_sym(bytes[end]) {
                    end += 1;
                }
                if end > start {
                    let sym = &trimmed[start..end];
                    if (is_define || is_global_def) && first_sym {
                        defined.insert(sym);
                    } else {
                        refs.insert(sym);
                    }
                    first_sym = false;
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    for sym in defined {
        refs.remove(sym);
    }
    refs
}

/// Returns `true` when the linked LLVM IR, CR math objects, or C harness can
/// require `libm` symbols so pure integer binaries omit `-lm` (`libm.so.6`).
fn ir_has_frem(llvm_ir: &str) -> bool {
    for line in llvm_ir.lines() {
        let bytes = line.as_bytes();
        let mut in_str = false;
        let mut start = None;
        for (idx, &b) in bytes.iter().enumerate() {
            if b == b'"' {
                in_str = !in_str;
                if let Some(s) = start.take() {
                    if &bytes[s..idx] == b"frem" {
                        return true;
                    }
                }
                continue;
            }
            if in_str {
                continue;
            }
            if b == b';' {
                if let Some(s) = start.take() {
                    if &bytes[s..idx] == b"frem" {
                        return true;
                    }
                }
                break;
            }
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'%') {
                start.get_or_insert(idx);
            } else if let Some(s) = start.take() {
                if &bytes[s..idx] == b"frem" && b != b':' {
                    return true;
                }
            }
        }
        if !in_str && start.is_some_and(|s| &bytes[s..] == b"frem") {
            return true;
        }
    }
    false
}

pub(super) fn ir_needs_libm(
    llvm_ir: &str,
    ir_syms: &BTreeSet<&str>,
    cr_objs: &[PathBuf],
    harness_c: Option<&str>,
) -> bool {
    if !cr_objs.is_empty()
        || harness_c.is_some_and(|h| h.contains("<math.h>"))
        || ir_has_frem(llvm_ir)
    {
        return true;
    }
    const LLVM_PREFIXES: &[&str] = &[
        "llvm.sqrt.", "llvm.sin.", "llvm.cos.", "llvm.tan.",
        "llvm.asin.", "llvm.acos.", "llvm.atan.", "llvm.atan2.",
        "llvm.sinh.", "llvm.cosh.", "llvm.tanh.", "llvm.sincos.",
        "llvm.pow.", "llvm.powi.", "llvm.ldexp.", "llvm.frexp.",
        "llvm.exp.", "llvm.exp2.", "llvm.exp10.", "llvm.log.", "llvm.log2.",
        "llvm.log10.", "llvm.fma.", "llvm.fmuladd.", "llvm.floor.", "llvm.ceil.",
        "llvm.trunc.", "llvm.round.", "llvm.roundeven.", "llvm.rint.",
        "llvm.nearbyint.", "llvm.copysign.", "llvm.fabs.", "llvm.minnum.",
        "llvm.maxnum.", "llvm.minimum.", "llvm.maximum.",
    ];
    const LIBM_SYMS: &[&str] = &[
        "sin", "sinf", "sinl", "cos", "cosf", "cosl", "tan", "tanf", "tanl",
        "asin", "asinf", "asinl", "acos", "acosf", "acosl", "atan", "atanf", "atanl",
        "atan2", "atan2f", "atan2l", "sinh", "sinhf", "sinhl", "cosh", "coshf", "coshl",
        "tanh", "tanhf", "tanhl", "asinh", "asinhf", "asinhl", "acosh", "acoshf", "acoshl",
        "atanh", "atanhf", "atanhl", "exp", "expf", "expl", "exp2", "exp2f", "exp2l",
        "expm1", "expm1f", "expm1l", "log", "logf", "logl", "log2", "log2f", "log2l",
        "log10", "log10f", "log10l", "log1p", "log1pf", "log1pl", "pow", "powf", "powl",
        "sqrt", "sqrtf", "sqrtl", "cbrt", "cbrtf", "cbrtl", "hypot", "hypotf", "hypotl",
        "ceil", "ceilf", "ceill", "floor", "floorf", "floorl", "trunc", "truncf", "truncl",
        "round", "roundf", "roundl", "roundeven", "roundevenf", "roundevenl",
        "rint", "rintf", "rintl", "nearbyint", "nearbyintf", "nearbyintl",
        "lrint", "lrintf", "lrintl", "llrint", "llrintf", "llrintl",
        "lround", "lroundf", "lroundl", "llround", "llroundf", "llroundl",
        "fma", "fmaf", "fmal", "fmod", "fmodf", "fmodl",
        "remainder", "remainderf", "remainderl", "remquo", "remquof", "remquol",
        "copysign", "copysignf", "copysignl", "fabs", "fabsf", "fabsl",
        "fmin", "fminf", "fminl", "fmax", "fmaxf", "fmaxl", "fdim", "fdimf", "fdiml",
        "frexp", "frexpf", "frexpl", "ldexp", "ldexpf", "ldexpl", "modf", "modff", "modfl",
        "scalbn", "scalbnf", "scalbnl", "scalbln", "scalblnf", "scalblnl",
        "ilogb", "ilogbf", "ilogbl", "logb", "logbf", "logbl",
        "nextafter", "nextafterf", "nextafterl", "nexttoward", "nexttowardf", "nexttowardl",
        "nan", "nanf", "nanl", "erf", "erff", "erfl", "erfc", "erfcf", "erfcl",
        "lgamma", "lgammaf", "lgammal", "tgamma", "tgammaf", "tgammal",
        "j0", "j0f", "j1", "j1f", "jn", "jnf", "y0", "y0f", "y1", "y1f", "yn", "ynf",
    ];
    ir_syms.iter().any(|sym| {
        sym.starts_with("__slime_cr_")
            || LLVM_PREFIXES.iter().any(|p| sym.starts_with(p))
            || LIBM_SYMS.contains(sym)
    })
}

/// Returns `true` when `llvm_ir`, `cr_objs`, or an optional C host source requires `libm`.
pub fn llvm_ir_needs_libm(llvm_ir: &str, cr_objs: &[PathBuf], harness_c: Option<&str>) -> bool {
    let syms = ir_referenced_symbols(llvm_ir);
    ir_needs_libm(llvm_ir, &syms, cr_objs, harness_c)
}

/// Returns `true` iff `llvm_ir` references task, channel, lock, or parallel-reduce runtime symbols.
pub fn ir_uses_tasks(llvm_ir: &str) -> bool {
    let syms = ir_referenced_symbols(llvm_ir);
    const PREFIXES: &[&str] = &[
        "slime_task_",
        "slime_chan_",
        "slime_lock_",
        "slime_par_for_reduce",
    ];
    PREFIXES.iter().any(|p| {
        syms.range(*p..)
            .next()
            .is_some_and(|sym| sym.starts_with(p))
    })
}

/// Returns `true` iff `llvm_ir` references a recordable effect capability,
/// task/sync primitive, or recorder hook.
pub fn ir_uses_recordable_effect(llvm_ir: &str) -> bool {
    let syms = ir_referenced_symbols(llvm_ir);
    const PREFIXES: &[&str] = &[
        "slime_cap_net_",
        "slime_cap_tls_",
        "slime_tls_",
        "slime_cap_db_",
        "slime_cap_fs_",
        "slime_cap_http_",
        "slime_cap_ws_",
        "slime_http_v1_",
        "slime_ws_v1_",
        "slime_cap_process_",
        "slime_cap_clock_",
        "slime_cap_desktop_",
        "slime_task_",
        "slime_chan_",
        "slime_lock_",
        "slime_par_for_reduce",
        "slime_record_",
        "slime_runtime_record_",
        "slime_ckpt_",
    ];
    PREFIXES.iter().any(|p| {
        syms.range(*p..)
            .next()
            .is_some_and(|sym| sym.starts_with(p))
    })
}

/// Returns `true` iff `llvm_ir` or `harness_c` requires the recording runtime.
pub fn should_enable_recording(llvm_ir: &str, harness_c: Option<&str>) -> bool {
    ir_uses_recordable_effect(llvm_ir)
        || harness_c.is_some_and(|h| {
            h.contains("slime_record_")
                || h.contains("slime_runtime_record_")
                || h.contains("slime_ckpt_")
                || h.contains("slime_cap_")
        })
}
