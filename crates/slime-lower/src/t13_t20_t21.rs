//! T13 (`extern "c"`, `Ptr<T>`, `MutPtr<T>`), T14 (`Secret<T>`), T18 (scalar `asin`/`acos`
//! `MirIntrinsic` dispatch), T20 (`sql_check`), and T21 (`embed("relative/path")`) MIR lowering.

use slime_check::Ty;
use slime_hir::{BuiltinSym, DefId, DefKind, HirCallArg, HirExpr, HirExprKind};
use slime_mir::{
    ConstValue, ExternFnDef, ExternFnId, FuncId, Function, MirIntrinsic, Operand, Place, Rvalue,
    Span as MirSpan, Terminator, Type,
};
use slime_syntax::ast::Literal;

use super::{text_type, BodyCtx, MirLowerCtx};

impl<'a> MirLowerCtx<'a> {
    /// Registers a `T13` `extern "c" fn` declaration into `module.extern_fns` + stub `Function`.
    pub(super) fn register_extern_fn(&mut self, did: DefId) -> Option<FuncId> {
        let hfn = self.hir.fns.get(&did)?.clone();
        if self.hir.def(did).map_or(true, |d| d.kind != DefKind::ExternFn) {
            return None;
        }
        let mut params = Vec::with_capacity(hfn.params.len());
        let mut param_is_mut_ptr = Vec::with_capacity(hfn.params.len());
        for p in &hfn.params {
            let chk = p
                .ty
                .as_ref()
                .map(|t| slime_check::resolve_hir_type(self.hir, t))
                .unwrap_or(Ty::Unit);
            param_is_mut_ptr.push(matches!(chk, Ty::MutPtr(_)));
            let mty = match self.lower_checked_ty(&chk) {
                Type::Slice { elem, .. } if p.mode == slime_syntax::ast::ParamMode::Mut => {
                    Type::Slice { mutable: true, elem }
                }
                other => other,
            };
            params.push(mty);
        }
        let ret = hfn
            .ret
            .as_ref()
            .map(|r| self.lower_hir_type(r))
            .unwrap_or(Type::Unit);
        let eid = self.module.add_extern_fn(ExternFnDef {
            id: ExternFnId(0),
            symbol: hfn.name.clone(),
            library: None,
            params: params.clone(),
            param_is_mut_ptr,
            ret: ret.clone(),
        });
        let sp = Self::mir_span(hfn.span);
        let mut f = Function::new(hfn.name.clone(), ret, sp);
        f.extern_c = Some(eid);
        for (p, pty) in hfn.params.iter().zip(params) {
            f.add_param(p.name.clone(), pty, false, Self::mir_span(p.span));
        }
        let fid = self.module.add_function(f);
        self.func_map.insert(did, fid);
        Some(fid)
    }

    /// Lowers `T18` scalar `f32`/`f64` `asin`/`acos` through `9f3da97`'s `MirIntrinsic`s,
    /// propagating `bc.func.is_fast_math` onto the wrapper stub per `#212`.
    pub(super) fn emit_asin_acos(
        &mut self,
        bc: &mut BodyCtx,
        sym: BuiltinSym,
        elem: &Type,
        arg: Operand,
        span: MirSpan,
    ) -> Operand {
        let is_f64 = *elem == Type::F64;
        let fast = bc.func.is_fast_math;
        let key = (sym, is_f64, fast);
        let fid = if let Some(&id) = self.math_stubs.get(&key) {
            id
        } else {
            let (name, intr) = match (sym, is_f64) {
                (BuiltinSym::FnAsin, false) => ("__slime_asin_f32", MirIntrinsic::FAsinF32),
                (BuiltinSym::FnAcos, false) => ("__slime_acos_f32", MirIntrinsic::FAcosF32),
                (BuiltinSym::FnAsin, true) => ("__slime_asin_f64", MirIntrinsic::FAsinF64),
                _ => ("__slime_acos_f64", MirIntrinsic::FAcosF64),
            };
            let full_name = if fast { format!("{name}_fast") } else { name.to_owned() };
            let mut f = Function::new(full_name, elem.clone(), span);
            f.is_fast_math = fast;
            f.add_param("x", elem.clone(), false, span);
            f.intrinsic = Some(intr);
            let id = self.module.add_function(f);
            self.math_stubs.insert(key, id);
            id
        };
        let dst = bc.new_temp(elem.clone(), span);
        let next_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: vec![arg],
            dst: Some(Place::local(dst)),
            next: next_bb,
            span,
        });
        bc.cur_block = next_bb;
        self.read_place_op(&bc.func, Place::local(dst))
    }

    /// Lowers `embed("relative/path")` (`T21`) to a static `[u8]` slice (`StaticBytes`).
    pub(super) fn lower_embed_call(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let Some(HirExprKind::Literal(Literal::String(raw) | Literal::RawString { value: raw, .. })) =
            args.first().map(|a| &a.value.kind)
        else {
            return Operand::Const(ConstValue::Unit);
        };
        // Resolve against the declaring package, including imported modules.
        // Validate again here since assets may change after type checking.
        let base = self.hir.source_roots.get(&args[0].span.file).or(self.embed_root.as_ref());
        let bytes = match slime_check::validate_embed_path(raw, base.map(|p| p.as_path()))
            .and_then(|path| std::fs::read(path).map_err(|err| err.to_string())) {
            Ok(b) => b,
            Err(e) => {
                self.diagnostics.push(
                    slime_diagnostics::Diagnostic::error(format!("cannot read embedded asset `{raw}`: {e}"))
                        .with_code("E0333")
                        .with_primary(
                            slime_diagnostics::Span::new(slime_diagnostics::FileId(span.file), span.start, span.end),
                            "embedded asset unreadable at lowering time",
                        ),
                );
                return bc.value(text_type(), Rvalue::StaticBytes(Vec::new()), span);
            }
        };
        let logical = base.map(|dir| dir.join(raw)).unwrap_or_else(|| raw.into());
        self.module.embedded_assets.insert(span, logical);
        bc.value(text_type(), Rvalue::StaticBytes(bytes), span)
    }

    /// Lowers `sql_check.<T>("...")` (`T20`) to the validated static SQL string slice.
    pub(super) fn lower_sql_check_call(
        &mut self,
        bc: &mut BodyCtx,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let Some(HirExprKind::Literal(Literal::String(sql) | Literal::RawString { value: sql, .. })) =
            args.first().map(|a| &a.value.kind)
        else {
            return bc.value(text_type(), Rvalue::StaticBytes(Vec::new()), span);
        };
        bc.value(text_type(), Rvalue::StaticBytes(sql.as_bytes().to_vec()), span)
    }

    /// Transparent lowering for `Secret.new(v)` and `.expose_secret()`.
    pub(super) fn lower_secret_method(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
    ) -> Option<Operand> {
        let base_chk = self
            .check
            .expr_types
            .get(&base.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?;
        match (&base_chk, method) {
            (Ty::TypeRef(inner), "new") if matches!(inner.as_ref(), Ty::Secret(_)) && args.len() == 1 => {
                self.module.contains_secrets = true;
                Some(self.lower_expr(bc, &args[0].value))
            }
            (Ty::Secret(_), "expose_secret") if args.is_empty() => {
                self.module.contains_secrets = true;
                Some(self.lower_expr(bc, base))
            }
            _ => None,
        }
    }
}
