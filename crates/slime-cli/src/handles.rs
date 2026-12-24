//! Adapt owned Slime records at the foreign library boundary.
use slime_interop::{AbiType, ExportModule};
use slime_mir::{ConstValue, Function, Module, Operand, Place, Statement, Terminator, Type};

fn pointer(inner: Type) -> Type {
    Type::Ref {
        inner: Box::new(inner),
        mutable: true,
    }
}

pub fn bind(mir: &mut Module, api: &ExportModule, exports: &mut Vec<String>) -> Result<(), String> {
    if api.handles.is_empty() {
        return Ok(());
    }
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
        let takes = |i: usize| {
            matches!(export.params[i].ty, AbiType::Handle(_))
                && matches!(func.param_locals()[i].ty, Type::Struct(_))
        };
        let returns_owner = matches!(export.ret, AbiType::Handle(_));
        if !returns_owner && !(0..func.param_count).any(takes) {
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
        let ret = if returns_owner {
            Type::Unit
        } else {
            func.ret_ty.clone()
        };
        let mut wrapper = Function::new(&func.name, ret, span);
        // The result address is explicit even for single-field records,
        // where the platform ABI could otherwise return a register.
        let output = returns_owner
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
        .map_err(|errors| format!("invalid library ownership adapter: {errors:?}"))
}
