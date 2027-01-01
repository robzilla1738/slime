use super::*;


pub(crate) fn verify_terminator(
    module: &Module,
    func: &Function,
    term: &Terminator,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String, span: crate::span::Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    match term {
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        Terminator::Branch { cond, span, .. } => match operand_type(module, func, cond) {
            Ok(Type::Bool) => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!("Branch condition expects Bool, got {:?}", t),
                *span,
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
        },
        Terminator::SwitchInt {
            discr,
            targets,
            span,
            ..
        } => {
            match operand_type(module, func, discr) {
                Ok(t) if t.is_int() || t == Type::Bool => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("SwitchInt discr expects int or Bool, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            let mut seen = HashSet::new();
            for (val, _) in targets {
                if !seen.insert(*val) {
                    diags.push(err(
                        "E_BAD_SWITCH",
                        format!("duplicate SwitchInt case value {}", val),
                        *span,
                    ));
                }
            }
        }
        Terminator::Call {
            callee,
            args,
            dst,
            span,
            ..
        } => {
            let sig = match callee {
                Operand::FuncRef(fid) => {
                    let Some(target) = module.functions.get(fid.index()) else {
                        diags.push(err("E_BAD_FUNC_ID", format!("invalid callee {:?}", fid), *span));
                        return;
                    };
                    if !caller_satisfies_caps(module, &target.needs, func) {
                        diags.push(err(
                            "E_MISSING_CAPABILITY",
                            format!(
                                "call to `{}` requires capabilities {:?}, caller `{}` has {:?}",
                                target.name, target.needs.caps, func.name, func.needs.caps
                            ),
                            *span,
                        ));
                    }
                    FuncSig {
                        params: target.param_locals().iter().map(|l| l.ty.clone()).collect(),
                        ret: target.ret_ty.clone(),
                    }
                }
                other => match operand_type(module, func, other) {
                    Ok(Type::Func(sid)) => match module.func_sigs.get(sid.index()) {
                        Some(s) => s.clone(),
                        None => {
                            diags.push(err("E_TYPE_MISMATCH", format!("invalid FuncSigId {:?}", sid), *span));
                            return;
                        }
                    },
                    Ok(t) => {
                        diags.push(err("E_TYPE_MISMATCH", format!("cannot call non-function {}", type_name(module, &t)), *span));
                        return;
                    }
                    Err(m) => {
                        diags.push(err("E_TYPE_MISMATCH", m, *span));
                        return;
                    }
                },
            };
            if args.len() != sig.params.len() {
                diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("call expects {} args, got {}", sig.params.len(), args.len()),
                    *span,
                ));
            } else {
                for (i, (a, pt)) in args.iter().zip(&sig.params).enumerate() {
                    match operand_type(module, func, a) {
                        Ok(at) if at == *pt => {}
                        Ok(at) => diags.push(err(
                            "E_TYPE_MISMATCH",
                            format!("call arg {} expects {}, got {}", i, type_name(module, pt), type_name(module, &at)),
                            *span,
                        )),
                        Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
                    }
                }
            }
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((dt, _)) if dt == sig.ret => {}
                    Ok((dt, _)) => diags.push(err(
                        "E_TYPE_MISMATCH",
                        format!("call dst expects {}, callee returns {}", type_name(module, &dt), type_name(module, &sig.ret)),
                        *span,
                    )),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Terminator::Return { value, span } => match operand_type(module, func, value) {
            Ok(t) if t == func.ret_ty => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!("return expects {}, got {}", type_name(module, &func.ret_ty), type_name(module, &t)),
                *span,
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
        },
    }
}
