use super::*;


pub(crate) fn verify_stmt(
    module: &Module,
    func: &Function,
    stmt: &Statement,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String, span: crate::span::Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };

    match stmt {
        Statement::Assign {
            place,
            rvalue,
            span,
        } => {
            let (lhs_ty, lhs_mut) = match place_type(module, func, place) {
                Ok(v) => v,
                Err(m) => {
                    diags.push(err("E_BAD_PLACE", m, *span));
                    return;
                }
            };
            // Writing to a plain local is allowed for SSA/temp init (ownership pass checks re-assignment mutability).
            // Writing through a projection into an immutable place is rejected.
            if !place.is_plain_local() && !lhs_mut {
                diags.push(err(
                    "E_MUTABILITY",
                    format!("cannot assign through immutable place {:?}", place),
                    *span,
                ));
            }
            match rvalue_type(module, func, rvalue, *span) {
                Ok(rhs_ty) => {
                    if rhs_ty != lhs_ty {
                        diags.push(err(
                            "E_TYPE_MISMATCH",
                            format!(
                                "cannot assign {} to place of type {}",
                                type_name(module, &rhs_ty), type_name(module, &lhs_ty)
                            ),
                            *span,
                        ));
                    }
                }
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::WriteGlobal {
            global,
            value,
            span,
        } => {
            let Some(g) = module.globals.get(global.index()) else {
                diags.push(err("E_BAD_GLOBAL", format!("invalid global {:?}", global), *span));
                return;
            };
            if !g.is_mut {
                diags.push(err(
                    "E_MUTABILITY",
                    format!("cannot write to immutable global `{}`", g.name),
                    *span,
                ));
            }
            match operand_type(module, func, value) {
                Ok(t) if t == g.ty => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("global `{}` expects {:?}, got {:?}", g.name, g.ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableReserve {
            table,
            additional,
            span,
        } => {
            if let Err(m) = check_table_place(module, func, table, true) {
                diags.push(err("E_TABLE_OP", m, *span));
            }
            match operand_type(module, func, additional) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableReserve `additional` expects U32, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableSet {
            table,
            handle,
            value,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            check_table_handle(module, func, table, handle, *span, diags);
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableSet expects value {:?}, got {:?}", elem_ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, dense_index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableSetAt index expects U32, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableSetAt expects value {:?}, got {:?}", elem_ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableRemove {
            table,
            handle,
            dst,
            span,
        }
        | Statement::TableSwapRemove {
            table,
            handle,
            dst,
            span,
        } => {
            if let Err(m) = check_table_place(module, func, table, true) {
                diags.push(err("E_TABLE_OP", m, *span));
                return;
            }
            check_table_handle(module, func, table, handle, *span, diags);
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((Type::Bool, _)) => {}
                    Ok((t, _)) => diags.push(err(
                        "E_TYPE_MISMATCH",
                        format!("TableRemove dst expects Bool, got {:?}", t),
                        *span,
                    )),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Statement::TableTake {
            table,
            handle,
            dst,
            span,
            ..
        } => {
            if let Err(m) = check_table_place(module, func, table, true) {
                diags.push(err("E_TABLE_OP", m, *span));
                return;
            }
            check_table_handle(module, func, table, handle, *span, diags);
            let elem_ty = match place_type(module, func, table) {
                Ok((Type::Table(tid), _)) => module.table_types[tid.index()].elem_ty.clone(),
                _ => return,
            };
            match place_type(module, func, dst) {
                Ok((t, _)) if t == elem_ty => {}
                Ok((t, _)) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableTake dst expects {:?}, got {:?}", elem_ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
            }
        }
        Statement::TableRetainMut {
            table,
            callback,
            extra_args,
            span,
        } => {
            let (etid, elem_ty) = match check_table_place(module, func, table, true) {
                Ok(pair) => pair,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            let mut fixed = Vec::with_capacity(2);
            if let Some(id) = module.functions.get(callback.index()).and_then(Function::table_callback_handle) {
                if module.tables.get(id.index()).is_none_or(|def| def.elem_type != etid)
                    || module.table_types[etid.index()].buffer.is_some()
                {
                    diags.push(err("E_WRONG_TABLE_HANDLE", "retain callback ID does not match this table".into(), *span));
                }
                fixed.push(Type::Handle(id));
            }
            fixed.push(Type::Ref { mutable: true, inner: Box::new(elem_ty) });
            verify_table_callback(
                module,
                func,
                *callback,
                &fixed,
                extra_args,
                &Type::Bool,
                "TableRetainMut",
                *span,
                diags,
            );
        }
        Statement::ColumnsReserve { columns, additional, span } => {
            if let Err(m) = check_columns_place(module, func, columns, true) {
                diags.push(err("E_TABLE_OP", m, *span));
                return;
            }
            match operand_type(module, func, additional) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsReserve expects U32, got {:?}", t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::ColumnsClear { columns, span } => {
            if let Err(m) = check_columns_place(module, func, columns, true) {
                diags.push(err("E_TABLE_OP", m, *span));
            }
        }
        Statement::ColumnsPush { columns, value, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsPush expects {:?}, got {:?}", elem_ty, t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::ColumnsSetAt { columns, index, value, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsSetAt index expects U32, got {:?}", t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsSetAt expects {:?}, got {:?}", elem_ty, t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::ColumnsPop { columns, dst, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((t, _)) if t == elem_ty => {}
                    Ok((t, _)) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsPop dst expects {:?}, got {:?}", elem_ty, t), *span)),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Statement::ColumnsRemove { columns, index, dst, span }
        | Statement::ColumnsSwapRemove { columns, index, dst, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("Columns remove index expects U32, got {:?}", t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((t, _)) if t == elem_ty => {}
                    Ok((t, _)) => diags.push(err("E_TYPE_MISMATCH", format!("Columns remove dst expects {:?}, got {:?}", elem_ty, t), *span)),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Statement::ColumnsRetainMut { columns, callback, extra_args, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[Type::Ref { mutable: true, inner: Box::new(elem_ty) }],
                extra_args,
                &Type::Bool,
                "ColumnsRetainMut",
                *span,
                diags,
            );
        }
        Statement::ColumnsWithAt {
            columns,
            index,
            mutable,
            callback,
            extra_args,
            dst,
            span,
        } => {
            let storage = if matches!(place_type(module, func, columns), Ok((Type::Table(_), _))) {
                check_table_place(module, func, columns, *mutable).and_then(|(id, elem)| {
                    if module.table_types[id.index()].buffer.is_some() {
                        return Err("a contiguous buffer has no row IDs".into());
                    }
                    check_handle_matches(module, index, func, id)?;
                    Ok(elem)
                })
            } else {
                check_columns_place(module, func, columns, *mutable).and_then(|(_, elem)| {
                    match operand_type(module, func, index)? {
                        Type::U32 => Ok(elem),
                        ty => Err(format!("ColumnsWithAt index expects U32, got {ty:?}")),
                    }
                })
            };
            let elem_ty = match storage {
                Ok(elem) => elem,
                Err(message) => {
                    diags.push(err("E_TABLE_OP", message, *span));
                    return;
                }
            };
            let expected_ret = if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((t, _)) => t,
                    Err(m) => {
                        diags.push(err("E_BAD_PLACE", m, *span));
                        return;
                    }
                }
            } else {
                Type::Unit
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[Type::Ref { mutable: *mutable, inner: Box::new(elem_ty) }],
                extra_args,
                &expected_ret,
                "ColumnsWithAt",
                *span,
                diags,
            );
        }
        Statement::Swap { a, b, span } => {
            let ta = match place_type(module, func, a) {
                Ok((t, is_mut)) => {
                    if !is_mut {
                        diags.push(err("E_MUTABILITY", "Swap left place is not mutable".into(), *span));
                    }
                    t
                }
                Err(m) => {
                    diags.push(err("E_BAD_PLACE", m, *span));
                    return;
                }
            };
            let tb = match place_type(module, func, b) {
                Ok((t, is_mut)) => {
                    if !is_mut {
                        diags.push(err("E_MUTABILITY", "Swap right place is not mutable".into(), *span));
                    }
                    t
                }
                Err(m) => {
                    diags.push(err("E_BAD_PLACE", m, *span));
                    return;
                }
            };
            if ta != tb {
                diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("Swap expects matching types, got {} and {}", type_name(module, &ta), type_name(module, &tb)),
                    *span,
                ));
            }
        }
        Statement::TablePairMut {
            table,
            handle_a,
            handle_b,
            callback,
            extra_args,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((id, _)) if module.table_types[id.index()].buffer.is_some() => {
                    diags.push(err("E_TABLE_OP", "handle pairs require a generational table".into(), *span));
                    return;
                }
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            check_table_handle(module, func, table, handle_a, *span, diags);
            check_table_handle(module, func, table, handle_b, *span, diags);
            let mut_ref = Type::Ref {
                mutable: true,
                inner: Box::new(elem_ty),
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[mut_ref.clone(), mut_ref],
                extra_args,
                &Type::Unit,
                "TablePairMut",
                *span,
                diags,
            );
        }
        Statement::TableForEachPairMut {
            table,
            callback,
            extra_args,
            span,
        } => {
            let (etid, elem_ty) = match check_table_place(module, func, table, true) {
                Ok(pair) => pair,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            let row = Type::Ref { mutable: true, inner: Box::new(elem_ty) };
            let fixed = if let Some(id) = module.functions.get(callback.index()).and_then(Function::table_callback_handle) {
                if module.tables.get(id.index()).is_none_or(|def| def.elem_type != etid)
                    || module.table_types[etid.index()].buffer.is_some()
                {
                    diags.push(err("E_WRONG_TABLE_HANDLE", "pair callback ID does not match this table".into(), *span));
                }
                vec![Type::Handle(id), row.clone(), Type::Handle(id), row]
            } else {
                vec![row.clone(), row]
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &fixed,
                extra_args,
                &Type::Unit,
                "TableForEachPairMut",
                *span,
                diags,
            );
        }
        Statement::CapabilityCall {
            cap,
            method,
            args,
            dst,
            span,
        } => {
            if !caller_satisfies_cap(module, func, cap) {
                diags.push(err(
                    "E_MISSING_CAPABILITY",
                    format!(
                        "capability call `{}.{}` requires `uses {{ {} }}` on function `{}`",
                        cap, method, cap, func.name
                    ),
                    *span,
                ));
            }
            for a in args {
                if let Err(m) = operand_type(module, func, a) {
                    diags.push(err("E_TYPE_MISMATCH", m, *span));
                }
            }
            if let Some(d) = dst {
                if let Err(m) = place_type(module, func, d) {
                    diags.push(err("E_BAD_PLACE", m, *span));
                }
            }
        }
        Statement::Print {
            format,
            value,
            span,
            ..
        } => match (format, value) {
            (crate::ir::PrintFormat::Empty, None) => {}
            (crate::ir::PrintFormat::Empty, Some(_)) => {
                diags.push(err("E_TYPE_MISMATCH", "empty print must not carry an operand".to_owned(), *span));
            }
            (_, None) => {
                diags.push(err("E_TYPE_MISMATCH", "print format requires an operand".to_owned(), *span));
            }
            (fmt, Some(op)) => match operand_type(module, func, op) {
                Ok(ty) => {
                    let ok = match fmt {
                        crate::ir::PrintFormat::Empty => false,
                        crate::ir::PrintFormat::Str => {
                            matches!(&ty, Type::Slice { elem, .. } if **elem == Type::U32)
                                || matches!(&ty, Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { elem, .. } if **elem == Type::U32))
                        }
                        crate::ir::PrintFormat::String => {
                            matches!(&ty, Type::Ref { mutable: false, inner } if matches!(inner.as_ref(), Type::Table(_)))
                                || matches!(&ty, Type::Table(_))
                        }
                        crate::ir::PrintFormat::Bool => ty == Type::Bool,
                        crate::ir::PrintFormat::Signed => matches!(ty, Type::I32 | Type::I64),
                        crate::ir::PrintFormat::Unsigned => matches!(ty, Type::U32 | Type::U64),
                    };
                    if !ok {
                        diags.push(err(
                            "E_TYPE_MISMATCH",
                            format!("print format `{fmt:?}` incompatible with operand type `{ty:?}`"),
                            *span,
                        ));
                    }
                }
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            },
        },
        Statement::Drop { place, span } => {
            if let Err(m) = place_type(module, func, place) {
                diags.push(err("E_BAD_PLACE", m, *span));
            }
        }
        Statement::StorageLive { local, span } | Statement::StorageDead { local, span } => {
            if local.index() >= func.locals.len() {
                diags.push(err("E_BAD_PLACE", format!("invalid local {:?}", local), *span));
            }
        }
        Statement::Assert { cond, span, .. } => match operand_type(module, func, cond) {
            Ok(Type::Bool) => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!("Assert condition expects Bool, got {:?}", t),
                *span,
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
        },
        Statement::Nop { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_table_callback(
    module: &Module,
    func: &Function,
    callback: FuncId,
    fixed_params: &[Type],
    extra_args: &[Operand],
    expected_ret: &Type,
    op_name: &str,
    span: crate::span::Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    let Some(cb) = module.functions.get(callback.index()) else {
        diags.push(err("E_BAD_FUNC_ID", format!("{} callback {:?} does not exist", op_name, callback)));
        return;
    };
    if !caller_satisfies_caps(module, &cb.needs, func) {
        diags.push(err(
            "E_MISSING_CAPABILITY",
            format!(
                "{} callback `{}` needs {:?}, which caller `{}` does not declare",
                op_name, cb.name, cb.needs.caps, func.name
            ),
        ));
    }
    let expected_len = fixed_params.len() + extra_args.len();
    if cb.param_count != expected_len {
        diags.push(err(
            "E_TYPE_MISMATCH",
            format!(
                "{} callback `{}` takes {} params, expected {}",
                op_name, cb.name, cb.param_count, expected_len
            ),
        ));
        return;
    }
    for (i, fp) in fixed_params.iter().enumerate() {
        if cb.locals[i].ty != *fp {
            diags.push(err(
                "E_TYPE_MISMATCH",
                format!(
                    "{} callback `{}` param {} expected {:?}, got {:?}",
                    op_name, cb.name, i, fp, cb.locals[i].ty
                ),
            ));
        }
    }
    for (i, ea) in extra_args.iter().enumerate() {
        let p_idx = fixed_params.len() + i;
        match operand_type(module, func, ea) {
            Ok(t) if t == cb.locals[p_idx].ty => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!(
                    "{} extra arg {} has type {:?}, callback expects {:?}",
                    op_name, i, t, cb.locals[p_idx].ty
                ),
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m)),
        }
    }
    if cb.ret_ty != *expected_ret {
        diags.push(err(
            "E_TYPE_MISMATCH",
            format!(
                "{} callback `{}` must return {:?}, got {:?}",
                op_name, cb.name, expected_ret, cb.ret_ty
            ),
        ));
    }
}

pub(crate) fn check_table_place(
    module: &Module,
    func: &Function,
    table: &Place,
    need_mut: bool,
) -> Result<(crate::types::ElemTypeId, Type), String> {
    let (ty, is_mut) = place_type(module, func, table)?;
    let Type::Table(etid) = ty else {
        return Err(format!("expected Table type, got {:?}", ty));
    };
    if need_mut && !is_mut {
        return Err(format!("table place {:?} is not mutable", table));
    }
    let tt = module
        .table_types
        .get(etid.index())
        .ok_or_else(|| format!("unknown table element type {:?}", etid))?;
    Ok((etid, tt.elem_ty.clone()))
}

pub(crate) fn check_columns_place(
    module: &Module,
    func: &Function,
    columns: &Place,
    need_mut: bool,
) -> Result<(crate::types::ElemTypeId, Type), String> {
    let (ty, is_mut) = place_type(module, func, columns)?;
    let Type::Columns(etid) = ty else {
        return Err(format!("expected Columns type, got {:?}", ty));
    };
    if need_mut && !is_mut {
        return Err(format!("columns place {:?} is not mutable", columns));
    }
    let tt = module
        .table_types
        .get(etid.index())
        .ok_or_else(|| format!("unknown columns element type {:?}", etid))?;
    if tt.buffer.is_some() {
        return Err(format!("columns element type {:?} cannot be a contiguous buffer", etid));
    }
    Ok((etid, tt.elem_ty.clone()))
}

pub(crate) fn check_table_handle(
    module: &Module,
    func: &Function,
    table: &Place,
    handle: &Operand,
    span: crate::span::Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    let Ok((etid, _)) = check_table_place(module, func, table, false) else {
        return;
    };
    match operand_type(module, func, handle) {
        Ok(Type::Handle(tid)) => {
            if let Some(tdef) = module.tables.get(tid.index()) {
                if tdef.elem_type != etid {
                    diags.push(
                        MirDiagnostic::error(
                            "E_WRONG_TABLE_HANDLE",
                            format!(
                                "handle {:?} is for elem type {:?}, but table has elem type {:?}",
                                tid, tdef.elem_type, etid
                            ),
                            span,
                        )
                        .with_func(&func.name),
                    );
                }
            } else {
                diags.push(
                    MirDiagnostic::error(
                        "E_WRONG_TABLE_HANDLE",
                        format!("handle references invalid table id {:?}", tid),
                        span,
                    )
                    .with_func(&func.name),
                );
            }
        }
        Ok(t) => diags.push(
            MirDiagnostic::error(
                "E_TYPE_MISMATCH",
                format!("expected Handle type, got {:?}", t),
                span,
            )
            .with_func(&func.name),
        ),
        Err(m) => diags.push(
            MirDiagnostic::error("E_TYPE_MISMATCH", m, span).with_func(&func.name),
        ),
    }
}
