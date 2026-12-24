//! Adapt owned and by-value Slime records at the foreign library boundary.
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
    native: bool,
) -> Result<String, String> {
    let mut c = String::new();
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
        let takes = |i: usize| {
            by_value(i)
                && (matches!(export.params[i].ty, AbiType::Handle(_))
                    || record(&export.params[i].ty))
        };
        let indirect_result = record(&export.ret) || matches!(export.ret, AbiType::Handle(_));
        let c_entry = record(&export.ret)
            || export
                .params
                .iter()
                .enumerate()
                .any(|(i, p)| by_value(i) && record(&p.ty));
        if !indirect_result && !(0..func.param_count).any(takes) {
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
            let symbol = format!("__slime_record_{}", func.id.0);
            if mir.func_by_name(&symbol).is_some()
                || api.functions.iter().any(|f| f.export_symbol == symbol)
            {
                return Err(format!(
                    "reserved record adapter symbol `{symbol}` is already in use"
                ));
            }
            c.push_str(&c_record_entry(
                api,
                export,
                func,
                &symbol,
                record(&export.ret),
            ));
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
        let output = indirect_result
            .then(|| wrapper.add_param("out", pointer(func.ret_ty.clone()), true, span));
        wrapper.is_pub = true;
        wrapper.needs = func.needs.clone();
        let mut args = Vec::new();
        for (i, p) in func.param_locals().iter().enumerate() {
            let ty = if takes(i) {
                pointer(p.ty.clone())
            } else {
                p.ty.clone()
            };
            let id = wrapper.add_param(&p.name, ty, takes(i) || p.mutable, p.span);
            args.push(if takes(i) {
                Operand::Move(Place::local(id).deref())
            } else {
                Operand::move_local(id)
            });
        }
        let result = (wrapper.ret_ty != Type::Unit)
            .then(|| wrapper.add_local("result", func.ret_ty.clone(), true, span));
        let entry = wrapper.add_block();
        let next = wrapper.add_block();
        wrapper.block_mut(entry).set_term(Terminator::Call {
            callee: Operand::FuncRef(func.id),
            args,
            dst: output
                .map(|id| Place::local(id).deref())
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
    Ok(c)
}

/// Let the C frontend classify aggregates for the target ABI. The private
/// entry has explicit addresses for records, independent of register packing.
fn c_record_entry(
    api: &ExportModule,
    f: &slime_interop::AbiFunc,
    func: &Function,
    symbol: &str,
    record_result: bool,
) -> String {
    let spelling = |ty| slime_interop::c_emit::c_type_name(api, ty);
    let mut params = Vec::new();
    let mut private = Vec::new();
    let mut args = Vec::new();
    let mut ret = spelling(&f.ret);
    let mut body = String::new();
    if record_result {
        body = format!("{ret} result; ");
        private.push(format!("{ret} *"));
        args.push("&result".to_owned());
    } else if matches!(f.ret, AbiType::Handle(_)) {
        params.push(format!("{ret} *out"));
        private.push(format!("{ret} *"));
        args.push("out".to_owned());
        ret = "void".to_owned();
    }
    for (i, p) in f.params.iter().enumerate() {
        let ty = spelling(&p.ty);
        let mode = &func.param_locals()[i].ty;
        let pointer = match mode {
            Type::Ref { mutable: false, .. } if !p.ty.is_fat_ptr() => format!("const {ty} *"),
            Type::Ref { .. } if !p.ty.is_fat_ptr() => format!("{ty} *"),
            _ if matches!(p.ty, AbiType::Handle(_)) => format!("{ty} *"),
            _ => ty.clone(),
        };
        params.push(format!("{pointer} a{i}"));
        if !matches!(mode, Type::Ref { .. }) && is_record(&p.ty) {
            private.push(format!("{ty} *"));
            args.push(format!("&a{i}"));
        } else {
            private.push(pointer);
            args.push(format!("a{i}"));
        }
    }
    let inner_ret = if record_result { "void" } else { &ret };
    if inner_ret != "void" {
        body.push_str("return ");
    }
    body.push_str(&format!("{symbol}({});", args.join(", ")));
    if record_result {
        body.push_str(" return result;");
    }
    if params.is_empty() {
        params.push("void".into());
    }
    format!(
        "extern {inner_ret} {symbol}({});\n{ret} {}({}) {{ {body} }}\n",
        private.join(", "),
        f.export_symbol,
        params.join(", ")
    )
}

fn is_record(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::Struct(_)
            | AbiType::Tuple(_)
            | AbiType::Vec2
            | AbiType::Vec3
            | AbiType::Vec4
            | AbiType::Mat4
    )
}
