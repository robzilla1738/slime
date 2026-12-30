//! Turn a value-returning CPU function into a one-dimensional map kernel.
//! The original definition remains a callable helper on both backends.

use super::*;
use slime_syntax::ast::ParamMode;

impl GpuLowerer<'_> {
    pub(super) fn lower_pointwise_entry(&mut self, f: &HirFn) {
        let size = f.attrs.workgroup_size.unwrap_or([64, 1, 1]);
        if size[1..] != [1, 1] {
            self.unsupported(
                f.span,
                "pointwise @cpu_gpu requires a one-dimensional workgroup",
            );
            return;
        }
        if f.body.is_none() || !f.generics.is_empty() || f.owner.is_some() || !f.needs.is_empty() {
            self.unsupported(
                f.span,
                "pointwise @cpu_gpu requires a concrete free function without capabilities",
            );
            return;
        }
        for p in &f.params {
            let a = &p.attrs;
            if p.mode != ParamMode::Read
                || a.builtin.is_some()
                || a.storage.is_some()
                || a.location.is_some()
                || a.binding.is_some()
            {
                self.unsupported(
                    p.span,
                    "pointwise @cpu_gpu takes plain inputs or @uniform values",
                );
                return;
            }
        }
        let Some(func) = self.ensure_helper(f.def_id) else {
            self.unsupported(
                f.span,
                "cannot lower this @cpu_gpu function to a shader helper",
            );
            return;
        };
        let helper = &mut self.module.functions[func.0 as usize];
        if !host_value(&helper.ret.ty) || helper.params.iter().any(|p| !host_value(&p.ty)) {
            self.unsupported(
                f.span,
                "pointwise @cpu_gpu requires host-shareable input and output values",
            );
            return;
        }
        helper.name = format!("{}_element", f.name);
        let result_ty = helper.ret.ty.clone();
        let inputs = helper.params.clone();
        let index = GpuExpr::Swizzle {
            base: Box::new(GpuExpr::Param(0)),
            components: vec![0],
        };
        let mut args = Vec::with_capacity(inputs.len());
        let first_input = self.module.globals.len();
        for (p, input) in f.params.iter().zip(inputs) {
            let name = format!("{}_input_{}", f.name, input.name);
            let value = if p.attrs.is_uniform {
                GpuExpr::Global(self.map_binding(name, input.ty, GpuAddressSpace::Uniform, p.span))
            } else {
                let id = self.map_binding(
                    name,
                    GpuType::runtime_array(input.ty),
                    GpuAddressSpace::StorageRead,
                    p.span,
                );
                GpuExpr::Index {
                    base: Box::new(GpuExpr::Global(id)),
                    index: Box::new(index.clone()),
                }
            };
            args.push(value);
        }
        let output = self.map_binding(
            format!("{}_output", f.name),
            GpuType::runtime_array(result_ty),
            GpuAddressSpace::StorageReadWrite,
            f.span,
        );
        let count = self.map_binding(
            format!("{}_count", f.name),
            GpuType::u32(),
            GpuAddressSpace::Uniform,
            f.span,
        );
        // Guard the whole call, including input loads, in the final partial workgroup.
        let entry = self.module.add_function(GpuFunction {
            name: f.name.clone(),
            params: vec![GpuParam {
                mutable: false,
                name: "gid".into(),
                ty: GpuType::vec3u(),
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
            }],
            ret: GpuReturn {
                ty: GpuType::Unit,
                binding: None,
            },
            stage: Some(GpuStage::Compute),
            workgroup_size: Some(size),
            body: vec![GpuStmt::If {
                cond: GpuExpr::Binary {
                    op: GpuBinaryOp::Lt,
                    lhs: Box::new(index.clone()),
                    rhs: Box::new(GpuExpr::Global(count)),
                },
                then_body: vec![GpuStmt::Assign {
                    target: GpuPlace::global(output).index(index),
                    value: GpuExpr::Call { func, args },
                }],
                else_body: Vec::new(),
            }],
        });
        self.module.set_func_span(entry, gpu_span(f.span));
        let globals = &self.module.globals;
        self.module.pointwise.insert(
            entry.0,
            slime_gpu::PointwiseDispatch {
                width: size[0],
                inputs: globals[first_input..output.0 as usize]
                    .iter()
                    .map(|g| g.name.clone())
                    .collect(),
                output: globals[output.0 as usize].name.clone(),
                count: globals[count.0 as usize].name.clone(),
            },
        );
    }

    fn map_binding(
        &mut self,
        name: String,
        ty: GpuType,
        space: GpuAddressSpace,
        span: Span,
    ) -> GpuGlobalId {
        if self.module.globals.iter().any(|g| g.name == name) {
            self.unsupported(
                span,
                &format!("generated @cpu_gpu resource `{name}` conflicts with an existing binding"),
            );
        }
        let (group, binding) = self.auto_binding();
        let id = self.module.add_global(GpuGlobalVar {
            name,
            group,
            binding,
            space,
            ty,
            source_table: None,
            source_column: None,
        });
        self.module.set_global_span(id, gpu_span(span));
        id
    }
}

fn host_value(ty: &GpuType) -> bool {
    match ty {
        GpuType::Scalar(scalar) | GpuType::Vector { scalar, .. } => *scalar != GpuScalar::Bool,
        GpuType::Array { elem, .. } => host_value(elem),
        GpuType::Matrix { .. } | GpuType::Struct(_) => true,
        _ => false,
    }
}

fn gpu_span(span: Span) -> GpuSpan {
    GpuSpan {
        file: span.file.0,
        start: span.start,
        end: span.end,
    }
}
