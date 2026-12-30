//! Selective transitive WGSL helper importer for Naga 24.
//!
//! Parses `basic_exact_wgsl()` and `transcendentals_exact_wgsl()` lazily once per
//! `NagaLowerer` and copies ONLY the requested helper function plus its transitive
//! callees, types, and constants into the target `naga::Module`. Integer kernels
//! incur zero helper bytes; arithmetic kernels avoid transcendental bloat.

use std::collections::HashMap;

use naga::{
    Block, Constant, Expression, Function, FunctionArgument, FunctionResult, Handle,
    LocalVariable, Module, Span, Statement, Type, TypeInner,
};

use crate::error::{GpuError, GpuErrorKind};
use crate::exact::{basic_exact_wgsl, transcendentals_exact_wgsl};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ExactLib {
    Basic,
    Transcendentals,
}

impl ExactLib {
    fn source(self) -> &'static str {
        match self {
            Self::Basic => basic_exact_wgsl(),
            Self::Transcendentals => transcendentals_exact_wgsl(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Basic => "exact_basic",
            Self::Transcendentals => "exact_transcendentals",
        }
    }
}

#[derive(Default)]
struct LibMap {
    types: HashMap<Handle<Type>, Handle<Type>>,
    global_exprs: HashMap<Handle<Expression>, Handle<Expression>>,
    consts: HashMap<Handle<Constant>, Handle<Constant>>,
    funcs: HashMap<Handle<Function>, Handle<Function>>,
}

/// Lazy cache of parsed exact WGSL libraries and remapped target function handles.
#[derive(Default)]
pub(crate) struct ExactHelperImporter {
    basic_mod: Option<Module>,
    trans_mod: Option<Module>,
    basic_map: LibMap,
    trans_map: LibMap,
    by_name: HashMap<(ExactLib, &'static str), Handle<Function>>,
}

impl ExactHelperImporter {
    pub(crate) fn import_fn(
        &mut self,
        target: &mut Module,
        lib: ExactLib,
        name: &'static str,
    ) -> Result<Handle<Function>, GpuError> {
        if let Some(&h) = self.by_name.get(&(lib, name)) {
            return Ok(h);
        }
        let parsed = match lib {
            ExactLib::Basic => {
                if self.basic_mod.is_none() {
                    let m = naga::front::wgsl::parse_str(lib.source()).map_err(|e| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            lib.label(),
                            e.emit_to_string(lib.source()),
                        )
                    })?;
                    self.basic_mod = Some(m);
                }
                self.basic_mod.as_ref().expect("parsed basic lib")
            }
            ExactLib::Transcendentals => {
                if self.trans_mod.is_none() {
                    let m = naga::front::wgsl::parse_str(lib.source()).map_err(|e| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            lib.label(),
                            e.emit_to_string(lib.source()),
                        )
                    })?;
                    self.trans_mod = Some(m);
                }
                self.trans_mod.as_ref().expect("parsed trans lib")
            }
        };
        let src_handle = parsed
            .functions
            .iter()
            .find_map(|(h, f)| (f.name.as_deref() == Some(name)).then_some(h))
            .ok_or_else(|| {
                GpuError::with_context(
                    GpuErrorKind::Lowering,
                    lib.label(),
                    format!("missing exact helper `{name}`"),
                )
            })?;
        let map = match lib {
            ExactLib::Basic => &mut self.basic_map,
            ExactLib::Transcendentals => &mut self.trans_map,
        };
        let dst = copy_function_recursive(parsed, target, map, src_handle)?;
        self.by_name.insert((lib, name), dst);
        Ok(dst)
    }
}

fn copy_type(
    src: &Module,
    dst: &mut Module,
    map: &mut LibMap,
    h: Handle<Type>,
) -> Result<Handle<Type>, GpuError> {
    if let Some(&mapped) = map.types.get(&h) {
        return Ok(mapped);
    }
    let ty = &src.types[h];
    let inner = match &ty.inner {
        TypeInner::Scalar(s) => TypeInner::Scalar(*s),
        TypeInner::Vector { size, scalar } => TypeInner::Vector {
            size: *size,
            scalar: *scalar,
        },
        TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } => TypeInner::Matrix {
            columns: *columns,
            rows: *rows,
            scalar: *scalar,
        },
        TypeInner::Array { base, size, stride } => TypeInner::Array {
            base: copy_type(src, dst, map, *base)?,
            size: *size,
            stride: *stride,
        },
        TypeInner::Pointer { base, space } => TypeInner::Pointer {
            base: copy_type(src, dst, map, *base)?,
            space: *space,
        },
        TypeInner::ValuePointer {
            size,
            scalar,
            space,
        } => TypeInner::ValuePointer {
            size: *size,
            scalar: *scalar,
            space: *space,
        },
        other => {
            return Err(GpuError::with_context(
                GpuErrorKind::Lowering,
                "exact_import",
                format!("unsupported type in exact helper library: {other:?}"),
            ));
        }
    };
    let inserted = dst.types.insert(
        Type {
            name: ty.name.clone(),
            inner,
        },
        Span::UNDEFINED,
    );
    map.types.insert(h, inserted);
    Ok(inserted)
}

fn copy_global_expr(
    src: &Module,
    dst: &mut Module,
    map: &mut LibMap,
    h: Handle<Expression>,
) -> Result<Handle<Expression>, GpuError> {
    if let Some(&mapped) = map.global_exprs.get(&h) {
        return Ok(mapped);
    }
    let cloned = remap_expr(src, dst, map, &src.global_expressions[h], true)?;
    let nh = dst.global_expressions.append(cloned, Span::UNDEFINED);
    map.global_exprs.insert(h, nh);
    Ok(nh)
}

fn copy_const(
    src: &Module,
    dst: &mut Module,
    map: &mut LibMap,
    h: Handle<Constant>,
) -> Result<Handle<Constant>, GpuError> {
    if let Some(&mapped) = map.consts.get(&h) {
        return Ok(mapped);
    }
    let c = &src.constants[h];
    let ty = copy_type(src, dst, map, c.ty)?;
    let init = copy_global_expr(src, dst, map, c.init)?;
    let nh = dst.constants.append(
        Constant {
            name: c.name.clone(),
            ty,
            init,
        },
        Span::UNDEFINED,
    );
    map.consts.insert(h, nh);
    Ok(nh)
}

fn remap_expr(
    src: &Module,
    dst: &mut Module,
    map: &mut LibMap,
    expr: &Expression,
    is_global: bool,
) -> Result<Expression, GpuError> {
    Ok(match expr {
        Expression::Literal(lit) => Expression::Literal(*lit),
        Expression::Constant(c) => Expression::Constant(copy_const(src, dst, map, *c)?),
        Expression::ZeroValue(ty) => Expression::ZeroValue(copy_type(src, dst, map, *ty)?),
        Expression::Compose { ty, components } => {
            let new_ty = copy_type(src, dst, map, *ty)?;
            let new_comps = if is_global {
                let mut v = Vec::with_capacity(components.len());
                for &c in components {
                    v.push(copy_global_expr(src, dst, map, c)?);
                }
                v
            } else {
                components.clone()
            };
            Expression::Compose {
                ty: new_ty,
                components: new_comps,
            }
        }
        Expression::CallResult(f) => {
            let nf = copy_function_recursive(src, dst, map, *f)?;
            Expression::CallResult(nf)
        }
        Expression::Access { base, index } => Expression::Access {
            base: if is_global {
                copy_global_expr(src, dst, map, *base)?
            } else {
                *base
            },
            index: if is_global {
                copy_global_expr(src, dst, map, *index)?
            } else {
                *index
            },
        },
        Expression::AccessIndex { base, index } => Expression::AccessIndex {
            base: if is_global {
                copy_global_expr(src, dst, map, *base)?
            } else {
                *base
            },
            index: *index,
        },
        Expression::Splat { size, value } => Expression::Splat {
            size: *size,
            value: if is_global {
                copy_global_expr(src, dst, map, *value)?
            } else {
                *value
            },
        },
        Expression::Swizzle {
            size,
            vector,
            pattern,
        } => Expression::Swizzle {
            size: *size,
            vector: if is_global {
                copy_global_expr(src, dst, map, *vector)?
            } else {
                *vector
            },
            pattern: *pattern,
        },
        Expression::FunctionArgument(i) => Expression::FunctionArgument(*i),
        Expression::LocalVariable(lv) => Expression::LocalVariable(*lv),
        Expression::Load { pointer } => Expression::Load { pointer: *pointer },
        Expression::Unary { op, expr } => Expression::Unary {
            op: *op,
            expr: *expr,
        },
        Expression::Binary { op, left, right } => Expression::Binary {
            op: *op,
            left: *left,
            right: *right,
        },
        Expression::Select {
            condition,
            accept,
            reject,
        } => Expression::Select {
            condition: *condition,
            accept: *accept,
            reject: *reject,
        },
        Expression::Math {
            fun,
            arg,
            arg1,
            arg2,
            arg3,
        } => Expression::Math {
            fun: *fun,
            arg: *arg,
            arg1: *arg1,
            arg2: *arg2,
            arg3: *arg3,
        },
        Expression::As {
            expr,
            kind,
            convert,
        } => Expression::As {
            expr: *expr,
            kind: *kind,
            convert: *convert,
        },
        other => {
            return Err(GpuError::with_context(
                GpuErrorKind::Lowering,
                "exact_import",
                format!("unsupported expression in exact helper library: {other:?}"),
            ));
        }
    })
}

fn remap_block(
    src: &Module,
    dst: &mut Module,
    map: &mut LibMap,
    block: &Block,
) -> Result<Block, GpuError> {
    let mut out = Block::new();
    for stmt in block {
        let mapped = match stmt {
            Statement::Emit(range) => Statement::Emit(range.clone()),
            Statement::Block(b) => Statement::Block(remap_block(src, dst, map, b)?),
            Statement::If {
                condition,
                accept,
                reject,
            } => Statement::If {
                condition: *condition,
                accept: remap_block(src, dst, map, accept)?,
                reject: remap_block(src, dst, map, reject)?,
            },
            Statement::Switch { selector, cases } => Statement::Switch {
                selector: *selector,
                cases: cases
                    .iter()
                    .map(|c| {
                        Ok(naga::SwitchCase {
                            value: c.value,
                            body: remap_block(src, dst, map, &c.body)?,
                            fall_through: c.fall_through,
                        })
                    })
                    .collect::<Result<Vec<_>, GpuError>>()?,
            },
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => Statement::Loop {
                body: remap_block(src, dst, map, body)?,
                continuing: remap_block(src, dst, map, continuing)?,
                break_if: *break_if,
            },
            Statement::Break => Statement::Break,
            Statement::Continue => Statement::Continue,
            Statement::Return { value } => Statement::Return { value: *value },
            Statement::Store { pointer, value } => Statement::Store {
                pointer: *pointer,
                value: *value,
            },
            Statement::Call {
                function,
                arguments,
                result,
            } => Statement::Call {
                function: copy_function_recursive(src, dst, map, *function)?,
                arguments: arguments.clone(),
                result: *result,
            },
            other => {
                return Err(GpuError::with_context(
                    GpuErrorKind::Lowering,
                    "exact_import",
                    format!("unsupported statement in exact helper library: {other:?}"),
                ));
            }
        };
        out.push(mapped, Span::UNDEFINED);
    }
    Ok(out)
}

fn copy_function_recursive(
    src: &Module,
    dst: &mut Module,
    map: &mut LibMap,
    h: Handle<Function>,
) -> Result<Handle<Function>, GpuError> {
    if let Some(&mapped) = map.funcs.get(&h) {
        return Ok(mapped);
    }
    let sf = &src.functions[h];
    // Reject global variables if any helper unexpectedly touches module-scope var state.
    if !src.global_variables.is_empty() {
        for (_, e) in sf.expressions.iter() {
            if matches!(e, Expression::GlobalVariable(_)) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Lowering,
                    "exact_import",
                    "exact helper library must be pure (no global variables)",
                ));
            }
        }
    }
    let mut arguments = Vec::with_capacity(sf.arguments.len());
    for a in &sf.arguments {
        arguments.push(FunctionArgument {
            name: a.name.clone(),
            ty: copy_type(src, dst, map, a.ty)?,
            binding: a.binding.clone(),
        });
    }
    let result = match &sf.result {
        Some(r) => Some(FunctionResult {
            ty: copy_type(src, dst, map, r.ty)?,
            binding: r.binding.clone(),
        }),
        None => None,
    };
    let mut local_variables = naga::Arena::new();
    for (_, lv) in sf.local_variables.iter() {
        let ty = copy_type(src, dst, map, lv.ty)?;
        let _ = local_variables.append(
            LocalVariable {
                name: lv.name.clone(),
                ty,
                // In Naga 24, `LocalVariable::init` indexes `sf.expressions`,
                // whose handles are preserved verbatim when cloned in order.
                init: lv.init,
            },
            Span::UNDEFINED,
        );
    }
    let mut expressions = naga::Arena::new();
    for (_, e) in sf.expressions.iter() {
        let ne = remap_expr(src, dst, map, e, false)?;
        let _ = expressions.append(ne, Span::UNDEFINED);
    }
    let body = remap_block(src, dst, map, &sf.body)?;
    let nh = dst.functions.append(
        Function {
            name: sf.name.clone(),
            arguments,
            result,
            local_variables,
            expressions,
            named_expressions: sf.named_expressions.clone(),
            body,
            diagnostic_filter_leaf: sf.diagnostic_filter_leaf,
        },
        Span::UNDEFINED,
    );
    map.funcs.insert(h, nh);
    Ok(nh)
}
