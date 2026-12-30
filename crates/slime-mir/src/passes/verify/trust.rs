//! Trust-boundary integrity checks for `extern "c"` declarations and
//! [`MirIntrinsic::ExternCall`] marshaling stubs.

use crate::ir::{ExternArgMode, MirIntrinsic, Module};
use crate::span::MirDiagnostic;
use crate::types::Type;

fn is_valid_extern_symbol(sym: &str) -> bool {
    let mut chars = sym.bytes();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return false;
    }
    chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'.'))
}

/// Verifies `extern "c"` symbol hygiene, declaration-to-stub signature parity,
/// and `MirIntrinsic::ExternCall` argument mutability/type consistency.
///
/// Missing `extern_c` IDs, missing `ExternCall.extern_id`, arity mismatch against
/// `ext.params`, and invalid `narrow_bits` are already diagnosed by `function.rs`.
pub(crate) fn verify_trust_boundaries(module: &Module, diags: &mut Vec<MirDiagnostic>) {
    for ext in &module.extern_fns {
        if !ext.symbol.is_empty() && !is_valid_extern_symbol(&ext.symbol) {
            diags.push(MirDiagnostic::error(
                "E_BAD_EXTERN_FN",
                format!(
                    "extern \"c\" symbol `{}` contains invalid characters",
                    ext.symbol
                ),
                crate::span::Span::synthetic(),
            ));
        }
    }

    for func in &module.functions {
        if let Some(eid) = func.extern_c {
            if let Some(ext) = module.extern_fns.get(eid.index()) {
                let params: Vec<&Type> = func.param_locals().iter().map(|l| &l.ty).collect();
                let ext_params: Vec<&Type> = ext.params.iter().collect();
                if params != ext_params || func.ret_ty != ext.ret {
                    diags.push(
                        MirDiagnostic::error(
                            "E_BAD_EXTERN_FN",
                            format!(
                                "extern \"c\" function `{}` signature {:?} -> {:?} does not match declaration {:?} -> {:?}",
                                func.name, params, func.ret_ty, ext.params, ext.ret
                            ),
                            func.span,
                        )
                        .with_func(&func.name),
                    );
                }
            }
            continue;
        }

        let Some(MirIntrinsic::ExternCall { extern_id, args }) = &func.intrinsic else {
            continue;
        };
        let Some(ext) = module.extern_fns.get(extern_id.index()) else {
            continue;
        };
        if args.len() != ext.params.len() {
            continue;
        }
        if func.param_count != ext.params.len() {
            diags.push(
                MirDiagnostic::error(
                    "E_BAD_EXTERN_FN",
                    format!(
                        "ExternCall stub `{}` has {} param(s), expected {}",
                        func.name,
                        func.param_count,
                        ext.params.len()
                    ),
                    func.span,
                )
                .with_func(&func.name),
            );
            continue;
        }
        if func.ret_ty != ext.ret {
            diags.push(
                MirDiagnostic::error(
                    "E_BAD_EXTERN_FN",
                    format!(
                        "ExternCall stub `{}` returns {:?}, expected {:?}",
                        func.name, func.ret_ty, ext.ret
                    ),
                    func.span,
                )
                .with_func(&func.name),
            );
        }

        for (i, (mode, param)) in args.iter().zip(func.param_locals()).enumerate() {
            let expects_mut_ptr = ext.param_is_mut_ptr.get(i).copied().unwrap_or(false);
            let ext_param = &ext.params[i];
            match mode {
                ExternArgMode::Direct => {
                    if param.ty != *ext_param {
                        diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` Direct param {:?} does not match extern param {:?}",
                                    ext.symbol, param.ty, ext_param
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        );
                    }
                }
                ExternArgMode::Slice { mutable, elem, .. } => {
                    if !matches!(ext_param, Type::U64) {
                        diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` Slice mode requires pointer-width U64 extern param, got {:?}",
                                    ext.symbol, ext_param
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        );
                    }
                    if expects_mut_ptr && !mutable {
                        diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` cannot lend immutable slice to MutPtr parameter",
                                    ext.symbol
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        );
                    }
                    match &param.ty {
                        Type::Slice {
                            mutable: pm,
                            elem: pe,
                        } => {
                            if *mutable && !*pm {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        format!(
                                            "ExternCall arg {i} for `{}` marks mutable slice lend on immutable slice param",
                                            ext.symbol
                                        ),
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                            if pe.as_ref() != elem {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        format!(
                                            "ExternCall arg {i} for `{}` slice elem {:?} does not match param elem {:?}",
                                            ext.symbol, elem, pe
                                        ),
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                        }
                        Type::Array(pe, _) => {
                            if pe.as_ref() != elem {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        format!(
                                            "ExternCall arg {i} for `{}` array elem {:?} does not match param elem {:?}",
                                            ext.symbol, elem, pe
                                        ),
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                        }
                        other => diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` uses Slice mode on non-slice param {:?}",
                                    ext.symbol, other
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        ),
                    }
                }
                ExternArgMode::ScalarRef { mutable, elem, .. } => {
                    if !matches!(ext_param, Type::U64) {
                        diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` ScalarRef mode requires pointer-width U64 extern param, got {:?}",
                                    ext.symbol, ext_param
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        );
                    }
                    if expects_mut_ptr && !mutable {
                        diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` cannot lend immutable ScalarRef to MutPtr parameter",
                                    ext.symbol
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        );
                    }
                    match &param.ty {
                        Type::Ref { mutable: pm, inner } => {
                            if *mutable && !*pm {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        format!(
                                            "ExternCall arg {i} for `{}` marks mutable ScalarRef lend on immutable Ref param",
                                            ext.symbol
                                        ),
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                            if inner.as_ref() != elem {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        format!(
                                            "ExternCall arg {i} for `{}` ScalarRef elem {:?} does not match param inner {:?}",
                                            ext.symbol, elem, inner
                                        ),
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                        }
                        other => diags.push(
                            MirDiagnostic::error(
                                "E_BAD_EXTERN_FN",
                                format!(
                                    "ExternCall arg {i} for `{}` uses ScalarRef mode on non-Ref param {:?}",
                                    ext.symbol, other
                                ),
                                func.span,
                            )
                            .with_func(&func.name),
                        ),
                    }
                }
            }
        }
    }
}
