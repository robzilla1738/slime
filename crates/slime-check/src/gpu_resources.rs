//! Shader handles have binding identity, but no ordinary value representation.
use super::*;
use slime_hir::{GpuResource, GpuStage, HirParam};

#[path = "gpu_stages.rs"]
mod stages;

fn error(diagnostics: &mut DiagnosticBag, span: Span, message: &str) {
    diagnostics.push(
        Diagnostic::error(message)
            .with_code("E0331")
            .with_primary(span, "invalid shader resource or operation"),
    );
}

impl Checker<'_> {
    pub(super) fn gpu_error(&mut self, span: Span, message: &str) {
        error(&mut self.diagnostics, span, message);
    }

    fn gpu_arguments(
        &mut self,
        type_args: &[HirType],
        args: &[HirCallArg],
        count: usize,
        span: Span,
    ) -> bool {
        if !type_args.is_empty()
            || args
                .iter()
                .any(|a| a.label.is_some() || a.mode != ArgMode::Normal)
        {
            self.gpu_error(
                span,
                "shader operations require positional read arguments and no type arguments",
            );
            return false;
        }
        if args.len() != count {
            self.gpu_error(
                span,
                &format!("shader operation expects {count} argument(s)"),
            );
            return false;
        }
        true
    }

    pub(super) fn check_gpu_builtin(
        &mut self,
        sym: BuiltinSym,
        type_args: &[HirType],
        args: &[HirCallArg],
        span: Span,
    ) -> Ty {
        let count = match sym {
            BuiltinSym::Discard => 0,
            BuiltinSym::Fma => 3,
            _ => 1,
        };
        if !self.gpu_arguments(type_args, args, count, span) {
            return Ty::Error;
        }
        if sym == BuiltinSym::Discard {
            return Ty::Unit;
        }
        let value = self.check_expr(&args[0].value, None);
        let ty = match self.tctx.resolve(&value) {
            Ty::Vec(VecElem::F32, _) => value,
            _ if self.tctx.unify(&value, &Ty::Float(FloatTy::F32)) => Ty::Float(FloatTy::F32),
            _ => {
                self.gpu_error(args[0].span, "shader math requires f32 or a vector of f32");
                return Ty::Error;
            }
        };
        for arg in &args[1..] {
            let got = self.check_expr(&arg.value, Some(&ty));
            if !self.tctx.unify(&got, &ty) {
                self.type_mismatch(arg.span, &ty, &got);
            }
        }
        ty
    }

    pub(super) fn check_gpu_method(
        &mut self,
        kind: GpuResource,
        method: &str,
        type_args: &[HirType],
        args: &[HirCallArg],
        span: Span,
    ) -> Ty {
        use GpuResource::*;
        let scalar = Ty::Float(FloatTy::F32);
        let color = Ty::Vec(VecElem::F32, 4);
        let coords = Ty::Vec(VecElem::F32, if kind == TextureCube { 3 } else { 2 });
        let (params, result) = match (kind, method) {
            (Texture2d | TextureCube, "sample") => (vec![Ty::GpuResource(Sampler), coords], color),
            (Texture2d | TextureCube, "sample_grad") => (
                vec![
                    Ty::GpuResource(Sampler),
                    coords.clone(),
                    coords.clone(),
                    coords,
                ],
                color,
            ),
            (Texture2d | TextureCube, "sample_level") => {
                (vec![Ty::GpuResource(Sampler), coords, scalar], color)
            }
            (DepthTexture2d, "compare") => (
                vec![Ty::GpuResource(ComparisonSampler), coords, scalar.clone()],
                scalar,
            ),
            (Texture2d | DepthTexture2d, "load") => (
                vec![Ty::Vec(VecElem::I32, 2), Ty::Int(IntTy::I32)],
                if kind == Texture2d { color } else { scalar },
            ),
            _ => {
                self.gpu_error(
                    span,
                    &format!("{} does not support `{method}`", kind.spelling()),
                );
                return Ty::Error;
            }
        };
        if !self.gpu_arguments(type_args, args, params.len(), span) {
            return Ty::Error;
        }
        for (arg, expected) in args.iter().zip(params) {
            let actual = self.check_expr(&arg.value, Some(&expected));
            if !self.tctx.unify(&actual, &expected) {
                self.type_mismatch(arg.span, &expected, &actual);
            }
        }
        result
    }
}

fn resource(p: &HirParam) -> Option<GpuResource> {
    if let HirTypeKind::Named {
        res: Resolution::Builtin(BuiltinSym::GpuResource(kind)),
        ..
    } = &p.ty.as_ref()?.kind
    {
        Some(*kind)
    } else {
        None
    }
}

fn same_binding(hir: &HirModule, left: &HirParam, right: &HirParam) -> bool {
    let ty = |p: &HirParam| p.ty.as_ref().map(|t| resolve_hir_type(hir, t));
    left.attrs.binding == right.attrs.binding
        && left.attrs.storage == right.attrs.storage
        && left.attrs.is_uniform == right.attrs.is_uniform
        && ty(left) == ty(right)
}

pub(super) fn validate(hir: &HirModule, diagnostics: &mut DiagnosticBag) -> HashSet<DefId> {
    if !hir.has_shader_operations && !hir.fns.values().any(|f| f.attrs.gpu_stage.is_some()) {
        return HashSet::new();
    }
    let mut functions: Vec<_> = hir.fns.values().collect();
    functions.sort_unstable_by_key(|f| f.def_id);
    let mut names = HashMap::new();
    for f in &functions {
        // Different entry points may independently bind different resources to a slot.
        let mut slots = HashMap::new();
        let mut entry_names = HashSet::new();
        let (mut textures, mut samplers) = (0, 0);
        let (mut uniforms, mut storage) = (0, 0);
        for p in &f.params {
            let a = &p.attrs;
            let kind = resource(p);
            let buffer = a.is_uniform || a.storage.is_some();
            if kind.is_some()
                && (p.mode != ParamMode::Read
                    || p.default.is_some()
                    || p.refinement.is_some()
                    || f.body.is_none()
                    || f.owner.is_some()
                    || f.attrs.export.is_some())
            {
                error(
                    diagnostics,
                    p.span,
                    "GPU handles require plain read parameters on shader functions",
                );
            }
            if let Some(kind) = kind.filter(|_| f.attrs.gpu_stage.is_some()) {
                match kind {
                    GpuResource::Sampler | GpuResource::ComparisonSampler => samplers += 1,
                    _ => textures += 1,
                }
                if textures > 16 || samplers > 16 {
                    error(
                        diagnostics,
                        p.span,
                        "shader exceeds the portable limit of 16 textures or 16 samplers per stage",
                    );
                }
            }
            if (kind.is_some() && buffer)
                || (a.is_uniform && a.storage.is_some())
                || ((kind.is_some() || buffer) && (a.location.is_some() || a.builtin.is_some()))
            {
                error(diagnostics, p.span, "conflicting shader parameter roles");
            }
            if a.binding.is_some() && (f.attrs.gpu_stage.is_none() || !(buffer || kind.is_some())) {
                error(
                    diagnostics,
                    p.span,
                    "`@binding` requires an entry texture, sampler, uniform or storage parameter",
                );
            }
            if f.attrs.gpu_stage.is_none() || (kind.is_none() && !buffer) {
                continue;
            }
            uniforms += usize::from(a.is_uniform);
            storage += usize::from(a.storage.is_some());
            if uniforms > 12 || storage > 8 {
                error(diagnostics, p.span, "shader exceeds the portable limit of 12 uniform or 8 storage buffers per stage");
            }
            if kind.is_some() && a.binding.is_none() {
                error(
                    diagnostics,
                    p.span,
                    "shader textures and samplers require `@binding(group, slot)`",
                );
            }
            if !entry_names.insert(&p.name) {
                error(diagnostics, p.span, "duplicate shader resource name");
            }
            if !same_binding(hir, names.entry(&p.name).or_insert(p), p) {
                error(diagnostics, p.span, "resource name is reused with an incompatible type, access or binding. Use the same type, access and binding across entries");
            }
            if let Some(slot) = a.binding {
                use std::collections::hash_map::Entry;
                match slots.entry(slot) {
                    Entry::Vacant(free) => { free.insert(p.span); }
                    Entry::Occupied(first) => diagnostics.push(
                        Diagnostic::error("duplicate shader binding slot in this group")
                            .with_code("E0331")
                            .with_primary(p.span, "slot already used by this entry point")
                            .with_secondary(*first.get(), "first binding here")
                            .with_help("choose a different binding in this entry point. Separate entry points may reuse a slot"),
                    ),
                }
            }
        }
    }
    if hir.has_shader_operations {
        stages::validate(hir, &functions, diagnostics)
    } else {
        HashSet::new()
    }
}
