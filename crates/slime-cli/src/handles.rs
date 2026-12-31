//! Adapt owned and by-value Slime records at the foreign library boundary.
use crate::native_values::{needs_conversion, Conversion};
use slime_interop::{AbiType, ExportModule};
use slime_mir::{ConstValue, Function, Module, Operand, Place, Statement, Terminator, Type};

fn pointer(inner: Type) -> Type {
    Type::Ref {
        inner: Box::new(inner),
        mutable: true,
    }
}

pub fn bind(
    mir: &mut Module,
    api: &ExportModule,
    exports: &mut Vec<String>,
    aliases: &mut Vec<(String, String)>,
    triple: Option<&str>,
) -> Result<String, String> {
    let native = triple.is_some();
    let native32 = triple
        .and_then(slime_llvm::lookup_target)
        .is_some_and(|target| target.usize_rule.pointer_size_bytes == 4);
    let indirect_view = native32 || triple.is_some_and(slime_llvm::driver::is_windows_triple);
    let mut c = if native {
        crate::native_views::adapters(api, mir, native32)?
    } else {
        String::new()
    };
    for handle in &api.handles {
        let symbol = &handle.destroy_symbol;
        if mir.functions.iter().any(|f| f.name == *symbol)
            || api.functions.iter().any(|f| f.export_symbol == *symbol)
        {
            return Err(format!(
                "reserved handle destructor symbol `{symbol}` is already in use"
            ));
        }
        let record = mir
            .structs
            .iter()
            .find(|s| s.name == handle.name)
            .ok_or_else(|| format!("missing layout for handle `{}`", handle.name))?;
        let span = record.span;
        let mut drop = Function::new(symbol, Type::Unit, span);
        drop.is_pub = true;
        let owner = drop.add_param("owner", pointer(Type::Struct(record.id)), true, span);
        let entry = drop.add_block();
        drop.block_mut(entry).push(Statement::Drop {
            place: Place::local(owner).deref(),
            span,
        });
        drop.block_mut(entry).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        mir.add_function(drop);
        exports.push(symbol.clone());
    }
    for export in &api.functions {
        let original = mir
            .functions
            .iter()
            .position(|f| f.name == export.name)
            .ok_or_else(|| format!("missing export `{}`", export.name))?;
        let func = &mir.functions[original];
        let record = |ty: &AbiType| native && is_record(ty);
        let by_value = |i: usize| !matches!(func.param_locals()[i].ty, Type::Ref { .. });
        // Win64 returns these aggregates through a hidden pointer. On
        // 32-bit targets the public size_t also differs from LLVM's i64
        // length. In both cases let Clang classify the public return.
        let record_result = record(&export.ret) || (indirect_view && export.ret.is_fat_ptr());
        let indirect_result = record_result || matches!(export.ret, AbiType::Handle(_));
        let c_entry = record_result
            || (native && private_scalar(&export.ret).is_some())
            || export.params.iter().enumerate().any(|(i, p)| {
                (native && (p.ty.is_fat_ptr() || private_scalar(&p.ty).is_some()))
                    || (record(&p.ty) && (by_value(i) || needs_conversion(api, &p.ty)))
            });
        let takes = |i: usize| {
            (c_entry && export.params[i].ty.is_fat_ptr())
                || (by_value(i)
                    && (matches!(export.params[i].ty, AbiType::Handle(_))
                        || record(&export.params[i].ty)))
        };
        if !c_entry && !indirect_result && !(0..func.param_count).any(takes) {
            continue;
        }
        // Foreign callers own an address. Move from that address exactly once,
        // keeping the source function's by-value ABI for internal calls.
        let internal = format!("__slime_take_{}", func.id.0);
        if mir.functions.iter().any(|f| f.name == internal)
            || api.functions.iter().any(|f| f.export_symbol == internal)
        {
            return Err(format!(
                "reserved ownership adapter symbol `{internal}` is already in use"
            ));
        }
        let span = func.span;
        let ret = if indirect_result {
            Type::Unit
        } else {
            func.ret_ty.clone()
        };
        let name = if c_entry {
            // The C adapter and MIR object link through this symbol. MIR
            // ordinals restart in every library, while exported C symbols
            // already have to be unique across a final executable.
            let symbol = format!("__slime_record_{}", export.export_symbol);
            if mir.func_by_name(&symbol).is_some()
                || api.functions.iter().any(|f| f.export_symbol == symbol)
            {
                return Err(format!(
                    "reserved record adapter symbol `{symbol}` is already in use"
                ));
            }
            c.push_str(&c_record_entry(
                api,
                mir,
                export,
                func,
                &symbol,
                record_result,
                native32,
            )?);
            exports.retain(|name| name != &export.name);
            aliases.retain(|(name, _)| name != &export.name);
            exports.push(symbol.clone());
            symbol
        } else {
            func.name.clone()
        };
        let mut wrapper = Function::new(name, ret, span);
        // The result address is explicit even for single-field records,
        // where the platform ABI could otherwise return a register.
        // A bare pointer to a slice/str would be classified by the native ABI as a
        // by-value descriptor reference; the one-field tuple keeps the explicit
        // out-address in a register pointer on every target (including MSVC x64).
        let output_is_slice = indirect_result && func.ret_ty.is_slice();
        let output_ty = if output_is_slice {
            pointer(Type::Tuple(vec![func.ret_ty.clone()]))
        } else {
            pointer(func.ret_ty.clone())
        };
        let output = indirect_result.then(|| wrapper.add_param("out", output_ty, true, span));
        wrapper.is_pub = true;
        wrapper.needs = func.needs.clone();
        // Keep the source function's return-loan contract when returning directly.
        if !indirect_result {
            wrapper.return_loan_shared_mask = func.return_loan_shared_mask;
            wrapper.return_loan_mut_mask = func.return_loan_mut_mask;
        }
        let mut args = Vec::new();
        let mut borrows = Vec::new();
        let mut borrowed_args = Vec::new();
        for (i, p) in func.param_locals().iter().enumerate() {
            let fat_ptr_entry = c_entry && export.params[i].ty.is_fat_ptr();
            let descriptor = match &p.ty {
                Type::Ref { inner, .. } if fat_ptr_entry => inner.as_ref().clone(),
                _ => p.ty.clone(),
            };
            // A one-field tuple keeps the private descriptor address from
            // being reclassified as a public by-value slice reference.
            let ty = if fat_ptr_entry {
                pointer(Type::Tuple(vec![descriptor.clone()]))
            } else if takes(i) {
                pointer(p.ty.clone())
            } else {
                p.ty.clone()
            };
            let id = wrapper.add_param(&p.name, ty, takes(i) || p.mutable, p.span);
            args.push(if fat_ptr_entry {
                let place = Place::local(id).deref().field(0);
                if let Type::Ref { mutable, .. } = &p.ty {
                    borrowed_args.push((i, p.name.clone(), p.ty.clone(), *mutable, place, p.span));
                    Operand::Const(ConstValue::Unit)
                } else {
                    Operand::Move(place)
                }
            } else if takes(i) {
                Operand::Move(Place::local(id).deref())
            } else {
                Operand::move_local(id)
            });
        }
        for (i, name, ty, mutable, place, span) in borrowed_args {
            let borrowed = wrapper.add_local(format!("{name}_view"), ty, true, span);
            borrows.push(Statement::Assign {
                place: Place::local(borrowed),
                rvalue: slime_mir::Rvalue::Borrow { mutable, place },
                span,
            });
            args[i] = Operand::move_local(borrowed);
        }
        let result = (wrapper.ret_ty != Type::Unit)
            .then(|| wrapper.add_local("result", func.ret_ty.clone(), true, span));
        let entry = wrapper.add_block();
        let next = wrapper.add_block();
        for borrow in borrows {
            wrapper.block_mut(entry).push(borrow);
        }
        wrapper.block_mut(entry).set_term(Terminator::Call {
            callee: Operand::FuncRef(func.id),
            args,
            dst: output
                .map(|id| {
                    let deref = Place::local(id).deref();
                    if output_is_slice { deref.field(0) } else { deref }
                })
                .or_else(|| result.map(Place::local)),
            next,
            span,
        });
        wrapper.block_mut(next).set_term(Terminator::Return {
            value: result.map_or(Operand::Const(ConstValue::Unit), Operand::move_local),
            span,
        });
        mir.functions[original].name = internal;
        mir.functions[original].is_pub = false;
        mir.add_function(wrapper);
    }
    slime_mir::verify_module(mir)
        .map_err(|errors| format!("invalid library record adapter: {errors:?}"))?;
    if native32 && !c.is_empty() {
        c.insert_str(0, crate::native_views::SLICE);
    }
    Ok(c)
}

/// Let the C frontend classify aggregates for the target ABI. The private
/// entry has explicit addresses for records, independent of register packing.
fn c_record_entry(
    api: &ExportModule,
    mir: &Module,
    f: &slime_interop::AbiFunc,
    func: &Function,
    symbol: &str,
    record_result: bool,
    native32: bool,
) -> Result<String, String> {
    let spelling = |ty| slime_interop::c_emit::c_type_name(api, ty);
    let mut params = Vec::new();
    let mut private = Vec::new();
    let mut args = Vec::new();
    let mut ret = spelling(&f.ret);
    let mut body = String::new();
    let mut finish = String::new();
    let mut writeback = String::new();
    let decode = Conversion {
        api,
        mir,
        encode: false,
        native32,
    };
    let encode = Conversion {
        api,
        mir,
        encode: true,
        native32,
    };
    let size = |t| slime_llvm::emit::llvm_type_size_align(mir, t, slime_llvm::Target::Native).0;
    if record_result {
        body = format!("{ret} result = {{0}}; ");
        if native32 && f.ret.is_fat_ptr() {
            let descriptor = if mir.adapted_slice(&func.ret_ty) {
                "__slime_view"
            } else {
                "__slime_slice"
            };
            body.push_str(&format!("{descriptor} output; "));
            private.push(format!("{descriptor} *"));
            args.push("&output".into());
            finish = "result.ptr = (void *)output.ptr; result.len = (size_t)output.len; ".into();
        } else if needs_conversion(api, &f.ret) {
            body.push_str(&format!(
                "_Alignas(8) unsigned char output[{}] = {{0}}; ",
                size(&func.ret_ty)
            ));
            private.push("void *".into());
            args.push("output".into());
            finish = decode.transfer(&f.ret, &func.ret_ty, "result", "output")?;
        } else {
            private.push(format!("{ret} *"));
            args.push("&result".to_owned());
        }
    } else if matches!(f.ret, AbiType::Handle(_)) {
        params.push(format!("{ret} *out"));
        private.push(format!("{ret} *"));
        args.push("out".to_owned());
        ret = "void".to_owned();
    }
    for (i, p) in f.params.iter().enumerate() {
        let ty = spelling(&p.ty);
        let param = &func.param_locals()[i];
        let mode = &param.ty;
        let pointer = match mode {
            Type::Ref { mutable: false, .. } if !p.ty.is_fat_ptr() => format!("const {ty} *"),
            Type::Ref { .. } if !p.ty.is_fat_ptr() => format!("{ty} *"),
            _ if matches!(p.ty, AbiType::Handle(_)) => format!("{ty} *"),
            _ => ty.clone(),
        };
        params.push(format!("{pointer} a{i}"));
        // A borrowed narrow array already has the packed element stride
        // recorded by lowering. Only a by-value array uses widened carriers.
        let packed_borrow = matches!(mode, Type::Ref { .. })
            && matches!(p.ty, AbiType::Array(..))
            && func.local_narrow_shape(param.id).is_some();
        if !packed_borrow && needs_conversion(api, &p.ty) {
            let (value, repr, mutable) = match mode {
                Type::Ref { inner, mutable } => (format!("(*a{i})"), inner.as_ref(), *mutable),
                _ => (format!("a{i}"), mode, false),
            };
            let bytes = format!("buf{i}");
            body.push_str(&format!(
                "_Alignas(8) unsigned char {bytes}[{}] = {{0}}; ",
                size(repr)
            ));
            body.push_str(&encode.transfer(&p.ty, repr, &value, &bytes)?);
            if mutable {
                writeback.push_str(&decode.transfer(&p.ty, repr, &value, &bytes)?);
            }
            private.push("void *".into());
            args.push(bytes);
        } else if matches!(p.ty, AbiType::Slice { .. }) && mir.adapted_slice(mode) {
            let constructor = crate::native_views::constructor(api, &p.ty);
            body.push_str(&format!("__slime_view view{i} = {constructor}(a{i}); "));
            private.push("__slime_view *".into());
            args.push(format!("&view{i}"));
        } else if native32 && p.ty.is_fat_ptr() {
            body.push_str(&format!("__slime_slice view{i} = {{a{i}.ptr, a{i}.len}}; "));
            private.push("__slime_slice *".into());
            args.push(format!("&view{i}"));
        } else if p.ty.is_fat_ptr() {
            // The public C ABI keeps `(ptr, len)` by value. Pass its address
            // across the private Slime boundary so platform register packing
            // cannot disagree with the generated MIR function signature.
            private.push(format!("{ty} *"));
            args.push(format!("&a{i}"));
        } else if let Some(wide) = private_scalar(&p.ty) {
            if let Type::Ref { mutable, .. } = mode {
                if matches!(p.ty, AbiType::Bool) {
                    body.push_str(&format!("if (*a{i} > 1) __slime_trap(13); "));
                }
                body.push_str(&format!("{wide} wide{i} = *a{i}; "));
                private.push(format!("{wide} *"));
                args.push(format!("&wide{i}"));
                if *mutable {
                    writeback.push_str(&format!("*a{i} = wide{i}; "));
                }
            } else {
                if matches!(p.ty, AbiType::Bool) {
                    body.push_str(&format!("if (a{i} > 1) __slime_trap(13); "));
                }
                private.push(wide.into());
                args.push(format!("({wide})a{i}"));
            }
        } else if !matches!(mode, Type::Ref { .. }) && is_record(&p.ty) {
            private.push(format!("{ty} *"));
            args.push(format!("&a{i}"));
        } else {
            private.push(pointer);
            args.push(format!("a{i}"));
        }
    }
    let inner_ret = if record_result {
        "void".to_owned()
    } else {
        private_scalar(&f.ret)
            .map(str::to_owned)
            .unwrap_or_else(|| ret.clone())
    };
    if inner_ret != "void" {
        body.push_str(&format!("{ret} result = "));
    }
    body.push_str(&format!("{symbol}({});", args.join(", ")));
    body.push_str(&writeback);
    body.push_str(&finish);
    if ret != "void" {
        body.push_str(" return result;");
    }
    if params.is_empty() {
        params.push("void".into());
    }
    Ok(format!(
        "extern void __slime_trap(int32_t);\nextern {inner_ret} {symbol}({});\n{ret} {}({}) {{ {body} }}\n",
        private.join(", "),
        f.export_symbol,
        params.join(", ")
    ))
}

/// Narrow Slime integers use 32-bit MIR carriers at the native boundary.
/// The public header retains its exact C width; only the private adapter
/// uses the wider carrier so stack argument slots agree with generated LLVM.
fn private_scalar(ty: &AbiType) -> Option<&'static str> {
    match ty {
        AbiType::I8 | AbiType::I16 => Some("int32_t"),
        AbiType::U8 | AbiType::U16 => Some("uint32_t"),
        AbiType::Bool => Some("_Bool"),
        _ => None,
    }
}

fn is_record(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::Array(_, _)
            | AbiType::Struct(_)
            | AbiType::Enum(_)
            | AbiType::Option(_)
            | AbiType::Result { .. }
            | AbiType::Tuple(_)
            | AbiType::Vec2
            | AbiType::Vec3
            | AbiType::Vec4
            | AbiType::Mat4
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_interop::{AbiFunc, AbiParam};
    use slime_mir::{Operand, Rvalue, Span, Terminator};

    fn slice_abi(mutable: bool) -> AbiType {
        AbiType::Slice {
            elem: Box::new(AbiType::U8),
            mutable,
        }
    }

    fn export_fn(name: &str, params: Vec<AbiType>, ret: AbiType) -> AbiFunc {
        AbiFunc {
            name: name.to_owned(),
            export_symbol: name.to_owned(),
            params: params
                .into_iter()
                .enumerate()
                .map(|(i, ty)| AbiParam {
                    name: format!("p{i}"),
                    ty,
                })
                .collect(),
            ret,
            no_alloc: false,
            doc: None,
        }
    }

    #[test]
    fn direct_wrapper_preserves_shared_and_mut_return_loan_masks() {
        let span = Span::synthetic();
        let mut mir = Module::new("loan_masks");
        let shared_slice = Type::Slice {
            elem: Box::new(Type::U32),
            mutable: false,
        };
        let mut_slice = Type::Slice {
            elem: Box::new(Type::U32),
            mutable: true,
        };
        let mut f = Function::new("pick_mut", mut_slice.clone(), span);
        f.is_pub = true;
        let _a = f.add_param("a", shared_slice, false, span);
        let b = f.add_param("b", mut_slice.clone(), true, span);
        let c = f.add_param("c", mut_slice, true, span);
        f.return_loan_mut_mask = 0b110;
        let entry = f.add_block();
        let pick = f.add_block();
        let alt = f.add_block();
        f.block_mut(entry).set_term(Terminator::Branch {
            cond: Operand::Const(ConstValue::Bool(true)),
            then_block: pick,
            else_block: alt,
            span,
        });
        f.block_mut(pick).set_term(Terminator::Return {
            value: Operand::move_local(b),
            span,
        });
        f.block_mut(alt).set_term(Terminator::Return {
            value: Operand::move_local(c),
            span,
        });
        mir.add_function(f);

        let mut api = ExportModule::new("loan_masks");
        api.functions.push(export_fn(
            "pick_mut",
            vec![slice_abi(false), slice_abi(true), slice_abi(true)],
            slice_abi(true),
        ));

        let mut exports = vec!["pick_mut".to_owned()];
        let mut aliases = Vec::new();
        bind(
            &mut mir,
            &api,
            &mut exports,
            &mut aliases,
            Some("x86_64-unknown-linux-gnu"),
        )
        .expect("direct 64-bit wrapper should preserve mut return loans");
        let wrapper = mir
            .func_by_name("__slime_record_pick_mut")
            .expect("wrapper function");
        assert_eq!(wrapper.return_loan_shared_mask, 0);
        assert_eq!(wrapper.return_loan_mut_mask, 0b110);

        let mut tampered = mir.clone();
        let w = tampered
            .functions
            .iter_mut()
            .find(|func| func.name == "__slime_record_pick_mut")
            .expect("wrapper function");
        w.return_loan_mut_mask = 0;
        let errs = slime_mir::verify_module(&tampered).expect_err("clearing mut mask must fail");
        assert!(errs.iter().any(|d| d.code == "E_BORROW_ESCAPE"), "{errs:?}");
    }

    #[test]
    fn direct_wrapper_preserves_mixed_shared_and_mut_return_loan_masks() {
        let span = Span::synthetic();
        let mut mir = Module::new("loan_masks_mixed");
        let shared_slice = Type::Slice {
            elem: Box::new(Type::U32),
            mutable: false,
        };
        let mut_slice = Type::Slice {
            elem: Box::new(Type::U32),
            mutable: true,
        };
        let mut f = Function::new("pick_shared", shared_slice.clone(), span);
        f.is_pub = true;
        let a = f.add_param("a", shared_slice.clone(), false, span);
        let b = f.add_param("b", mut_slice, true, span);
        f.return_loan_shared_mask = 0b11;
        let entry = f.add_block();
        let pick = f.add_block();
        let alt = f.add_block();
        f.block_mut(entry).set_term(Terminator::Branch {
            cond: Operand::Const(ConstValue::Bool(false)),
            then_block: pick,
            else_block: alt,
            span,
        });
        f.block_mut(pick).set_term(Terminator::Return {
            value: Operand::move_local(a),
            span,
        });
        let view = f.add_local("view", shared_slice, false, span);
        f.block_mut(alt).push(Statement::Assign {
            place: Place::local(view),
            rvalue: Rvalue::Subslice {
                place: Place::local(b),
                start: Operand::Const(ConstValue::U64(0)),
                end: Operand::Const(ConstValue::U64(1)),
                mutable: false,
            },
            span,
        });
        f.block_mut(alt).set_term(Terminator::Return {
            value: Operand::move_local(view),
            span,
        });
        mir.add_function(f);

        let mut api = ExportModule::new("loan_masks_mixed");
        api.functions.push(export_fn(
            "pick_shared",
            vec![slice_abi(false), slice_abi(true)],
            slice_abi(false),
        ));

        let mut exports = vec!["pick_shared".to_owned()];
        let mut aliases = Vec::new();
        bind(
            &mut mir,
            &api,
            &mut exports,
            &mut aliases,
            Some("x86_64-unknown-linux-gnu"),
        )
        .expect("direct 64-bit wrapper should preserve shared return loans");
        let wrapper = mir
            .func_by_name("__slime_record_pick_shared")
            .expect("wrapper function");
        assert_eq!(wrapper.return_loan_shared_mask, 0b11);
        assert_eq!(wrapper.return_loan_mut_mask, 0);
    }

    #[test]
    fn indirect_wrapper_clears_return_loan_masks_for_unit_return() {
        let span = Span::synthetic();
        let mut mir = Module::new("loan_masks_indirect");
        let str_ty = Type::Slice {
            elem: Box::new(Type::U32),
            mutable: false,
        };
        let pair_ty = Type::Tuple(vec![str_ty.clone(), str_ty.clone()]);
        let mut f = Function::new("pair_text", pair_ty, span);
        f.is_pub = true;
        let a = f.add_param("a", str_ty.clone(), false, span);
        let b = f.add_param("b", str_ty, false, span);
        f.return_loan_shared_mask = 0b11;
        let entry = f.add_block();
        let out = f.add_local("out", f.ret_ty.clone(), false, span);
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Aggregate {
                kind: slime_mir::AggregateKind::Tuple,
                operands: vec![Operand::move_local(a), Operand::move_local(b)],
            },
            span,
        });
        f.block_mut(entry).set_term(Terminator::Return {
            value: Operand::move_local(out),
            span,
        });
        mir.add_function(f);

        let mut api = ExportModule::new("loan_masks_indirect");
        api.functions.push(export_fn(
            "pair_text",
            vec![AbiType::Str, AbiType::Str],
            AbiType::Tuple(vec![AbiType::Str, AbiType::Str]),
        ));

        let mut exports = vec!["pair_text".to_owned()];
        let mut aliases = Vec::new();
        bind(
            &mut mir,
            &api,
            &mut exports,
            &mut aliases,
            Some("x86_64-unknown-linux-gnu"),
        )
        .expect("indirect wrapper should verify cleanly");
        let wrapper = mir
            .func_by_name("__slime_record_pair_text")
            .expect("wrapper function");
        assert_eq!(wrapper.ret_ty, Type::Unit);
        assert_eq!(wrapper.return_loan_shared_mask, 0);
        assert_eq!(wrapper.return_loan_mut_mask, 0);
    }
}
