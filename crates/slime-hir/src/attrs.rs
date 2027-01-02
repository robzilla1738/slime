//! Validated Slime v0.1 attributes (`@copy`, `@world`, `@gpu`, `@budget`, etc.).

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_syntax::ast::{AttrArgOp, Attribute, ExprKind, Literal};
use slime_syntax::token::IntBase;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttrSite {
    Module,
    Fn,
    Const,
    Param,
    Test,
    Other,
}

/// GPU execution stage specified by `@gpu(vertex|fragment|compute)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuStage {
    /// Vertex shader entry point.
    Vertex,
    /// Fragment shader entry point.
    Fragment,
    /// Compute shader entry point.
    Compute,
}

/// GPU storage buffer access qualifier (`@storage(read|read_write)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageAccess {
    /// Read-only storage buffer.
    Read,
    /// Read-write storage buffer.
    ReadWrite,
}

/// Budget constraint parsed from `@budget(metric <= limit)`.
#[derive(Clone, Debug, PartialEq)]
pub struct BudgetAttr {
    /// Metric name (`binary_kb`, `wasm_gz_kb`, `frame_ms`, etc.).
    pub metric: String,
    /// Comparison operator (expected `<=` or `<`).
    pub op: AttrArgOp,
    /// Numeric limit value.
    pub limit: f64,
    /// Source span of the attribute.
    pub span: Span,
}

/// Validated metadata extracted from an item, field, parameter, or module attribute list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ValidatedAttrs {
    /// `@copy` opt-in POD marker.
    pub is_copy: bool,
    /// `@once` lazy thread-safe once-initialized constant storage.
    pub is_once: bool,
    /// Test step override (zero disables) or function step cap (zero traps).
    pub max_steps: Option<u64>,
    /// `@linear` opt-in must-consume resource marker.
    pub is_linear: bool,
    /// `@world` closed state-graph marker.
    pub is_world: bool,
    /// `@step` simulation transition marker.
    pub is_step: bool,
    /// `@render` presentation hook marker.
    pub is_render: bool,
    /// `@params` tunable parameter struct marker.
    pub is_params: bool,
    /// `@no_alloc` transitive zero-allocation contract.
    pub is_no_alloc: bool,
    /// `@real_time` transitive zero-allocation, non-parking, non-blocking contract.
    pub is_real_time: bool,
    /// `@may_park` permits cooperative task parking but forbids OS worker-thread blocking.
    pub is_may_park: bool,
    /// `@worker_blocking` marks synchronous OS-thread blocking work.
    pub is_worker_blocking: bool,
    /// `@specialize` opt-in dedicated monomorphized copy bypassing layout sharing.
    pub is_specialize: bool,
    /// `@fast_math` opt-in relaxed floating-point contraction/reassociation.
    pub is_fast_math: bool,
    /// `@lanes` scalar-across-lanes SIMD kernel marker.
    pub is_lanes: bool,
    /// Parsed `@lanes(...)` options when present.
    pub lanes: Option<slime_syntax::lanes::LanesAttr>,
    /// `@on_cancel` cleanup method invoked when a task cancels holding a `@linear` value.
    pub is_on_cancel: bool,
    /// `@!trusted` module attribute enabling `extern "c"` / `Ptr<T>` / `MutPtr<T>`.
    pub is_trusted: bool,
    /// `@uniform` GPU uniform binding marker.
    pub is_uniform: bool,
    /// `@gpu(vertex | fragment | compute)` stage.
    pub gpu_stage: Option<GpuStage>,
    /// `@within(ulps)` maximum allowed GPU floating-point ULP tolerance (`None` = exact 0 ULP).
    pub within_ulps: Option<u32>,
    /// `@cpu_gpu` dual CPU + `@gpu(compute)` pure kernel marker.
    pub is_cpu_gpu: bool,
    /// `@interpolate(flat)` flat shader varying interpolation qualifier.
    pub is_flat_interpolate: bool,
    /// `@export` or `@export("symbol_name")`.
    pub export: Option<Option<String>>,
    /// `@location(index)` shader varying location.
    pub location: Option<u32>,
    /// Explicit shader resource address as (group, slot).
    pub binding: Option<(u32, u32)>,
    /// `@builtin(name)` shader built-in binding.
    pub builtin: Option<String>,
    /// `@storage(read | read_write)` shader storage buffer access.
    pub storage: Option<StorageAccess>,
    /// `@workgroup_size(x, y, z)` compute workgroup dimensions.
    pub workgroup_size: Option<[u32; 3]>,
    /// `@budget(...)` contracts.
    pub budgets: Vec<BudgetAttr>,
    /// `@derive(...)` trait names.
    pub derives: Vec<String>,
    /// `@derive_fn` compile-time typed derivation function marker.
    pub is_derive_fn: bool,
    /// `@when(<cond>)` typed target/capability/feature guard.
    pub when_cond: Option<slime_syntax::targets::TargetCond>,
    /// Source span of the `@when` / `@!when` attribute that produced `when_cond`.
    pub when_span: Option<Span>,
}

/// Validates a slice of AST attributes and extracts structured [`ValidatedAttrs`].
pub fn validate_attrs(
    attrs: &[Attribute],
    is_module: bool,
    diagnostics: &mut DiagnosticBag,
) -> ValidatedAttrs {
    let site = if is_module { AttrSite::Module } else { AttrSite::Other };
    validate_for_site(attrs, site, diagnostics)
}

pub(crate) fn validate_fn_attrs(
    attrs: &[Attribute],
    diagnostics: &mut DiagnosticBag,
) -> ValidatedAttrs {
    validate_for_site(attrs, AttrSite::Fn, diagnostics)
}

pub(crate) fn validate_const_attrs(
    attrs: &[Attribute],
    diagnostics: &mut DiagnosticBag,
) -> ValidatedAttrs {
    validate_for_site(attrs, AttrSite::Const, diagnostics)
}

pub(crate) fn validate_test_attrs(attrs: &[Attribute], diagnostics: &mut DiagnosticBag) -> ValidatedAttrs {
    validate_for_site(attrs, AttrSite::Test, diagnostics)
}

pub(crate) fn validate_param_attrs(
    attrs: &[Attribute],
    diagnostics: &mut DiagnosticBag,
) -> ValidatedAttrs {
    validate_for_site(attrs, AttrSite::Param, diagnostics)
}

fn validate_for_site(
    attrs: &[Attribute],
    site: AttrSite,
    diagnostics: &mut DiagnosticBag,
) -> ValidatedAttrs {
    let is_module = site == AttrSite::Module;
    let is_param = site == AttrSite::Param;
    let is_test = site == AttrSite::Test;
    let mut out = ValidatedAttrs::default();

    for attr in attrs {
        match attr.name.name.as_str() {
            "max_steps" => {
                let limit = match attr.args.as_slice() {
                    [arg] if arg.name.is_none() => match &arg.value.kind {
                        ExprKind::Literal(Literal::Int { text, base, suffix: None }) =>
                            u64::from_str_radix(&text.replace('_', ""), base.radix()).ok(),
                        _ => None,
                    },
                    _ => None,
                };
                if !is_test || out.max_steps.is_some() || limit.is_none() {
                    diagnostics.push(Diagnostic::error("expected one @max_steps(N) on a test")
                        .with_code("E0200").with_primary(attr.span, "use a single unsigned integer budget"));
                } else {
                    out.max_steps = limit;
                }
            }
            "copy" => {
                require_no_args(attr, diagnostics);
                out.is_copy = true;
            }
            "once" => {
                require_no_args(attr, diagnostics);
                if site != AttrSite::Const {
                    diagnostics.push(
                        Diagnostic::error("`@once` may only be applied to a `const` item")
                            .with_code("E0200")
                            .with_primary(attr.span, "move `@once` to a `const` declaration"),
                    );
                } else {
                    out.is_once = true;
                }
            }
            "linear" => {
                require_no_args(attr, diagnostics);
                out.is_linear = true;
            }
            "world" => {
                require_no_args(attr, diagnostics);
                out.is_world = true;
            }
            "step" => {
                require_no_args(attr, diagnostics);
                out.is_step = true;
            }
            "render" => {
                require_no_args(attr, diagnostics);
                out.is_render = true;
            }
            "params" => {
                require_no_args(attr, diagnostics);
                out.is_params = true;
            }
            "no_alloc" => {
                require_no_args(attr, diagnostics);
                out.is_no_alloc = true;
            }
            "real_time" | "realtime" => {
                require_no_args(attr, diagnostics);
                out.is_real_time = true;
                out.is_no_alloc = true;
            }
            "may_park" => {
                require_no_args(attr, diagnostics);
                out.is_may_park = true;
            }
            "worker_blocking" => {
                require_no_args(attr, diagnostics);
                out.is_worker_blocking = true;
            }
            "specialize" => {
                require_no_args(attr, diagnostics);
                out.is_specialize = true;
            }
            "cpu_gpu" => {
                require_no_args(attr, diagnostics);
                out.is_cpu_gpu = true;
            }
            "interpolate" => {
                if attr.args.len() != 1 || arg_as_ident(&attr.args[0].value) != Some("flat") {
                    diagnostics.push(
                        Diagnostic::error("`@interpolate` currently supports only `flat`")
                            .with_code("E0203")
                            .with_primary(attr.span, "expected `@interpolate(flat)`"),
                    );
                } else {
                    out.is_flat_interpolate = true;
                }
            }
            "fast_math" => {
                require_no_args(attr, diagnostics);
                out.is_fast_math = true;
            }
            "lanes" => {
                if is_param {
                    diagnostics.push(
                        Diagnostic::error("`@lanes` may only be applied to a function")
                            .with_code("E0216")
                            .with_primary(attr.span, "move `@lanes` to the function item"),
                    );
                } else if out.lanes.is_some() {
                    diagnostics.push(
                        Diagnostic::error("duplicate `@lanes` attribute on the same item")
                            .with_code("E0216")
                            .with_primary(attr.span, "remove duplicate `@lanes`"),
                    );
                } else {
                    match slime_syntax::lanes::parse_lanes_attr(attr) {
                        Ok(parsed) => {
                            out.is_lanes = true;
                            out.lanes = Some(parsed);
                        }
                        Err(diag) => diagnostics.push(*diag),
                    }
                }
            }
            "on_cancel" => {
                require_no_args(attr, diagnostics);
                out.is_on_cancel = true;
            }
            "trusted" => {
                require_no_args(attr, diagnostics);
                out.is_trusted = true;
            }
            "binding" => {
                let address = match attr.args.as_slice() {
                    [group, slot] if group.name.is_none() && slot.name.is_none() => {
                        arg_as_u32(&group.value).zip(arg_as_u32(&slot.value))
                    }
                    _ => None,
                };
                let message = match address {
                    _ if !is_param => "`@binding` belongs on a shader entry parameter",
                    _ if out.binding.is_some() => "duplicate `@binding` attribute",
                    None => "expected `@binding(group, slot)` with two unsigned integers",
                    Some((0..=3, 0..=999)) => {
                        out.binding = address;
                        continue;
                    }
                    _ => "portable GPU bindings require group 0..=3 and slot 0..=999",
                };
                diagnostics.push(Diagnostic::error(message)
                    .with_code("E0215").with_primary(attr.span, "invalid binding"));
            }
            "uniform" => {
                require_no_args(attr, diagnostics);
                out.is_uniform = true;
            }
            "gpu" => {
                if out.gpu_stage.is_some() {
                    diagnostics.push(Diagnostic::error("duplicate shader stage")
                        .with_code("E0201").with_primary(attr.span, "choose exactly one GPU stage"));
                    continue;
                }
                if attr.args.len() != 1 {
                    diagnostics.push(
                        Diagnostic::error("`@gpu` expects exactly one stage: `vertex`, `fragment`, or `compute`")
                            .with_code("E0201")
                            .with_primary(attr.span, "expected `@gpu(vertex|fragment|compute)`"),
                    );
                    continue;
                }
                match arg_as_ident(&attr.args[0].value) {
                    Some("vertex") => out.gpu_stage = Some(GpuStage::Vertex),
                    Some("fragment") => out.gpu_stage = Some(GpuStage::Fragment),
                    Some("compute") => out.gpu_stage = Some(GpuStage::Compute),
                    _ => diagnostics.push(
                        Diagnostic::error("invalid `@gpu` stage")
                            .with_code("E0201")
                            .with_primary(attr.args[0].span, "expected `vertex`, `fragment`, or `compute`"),
                    ),
                }
            }
            "within" => {
                if site != AttrSite::Fn {
                    diagnostics.push(
                        Diagnostic::error("`@within` is only allowed on functions")
                            .with_code("E0201")
                            .with_primary(attr.span, "move `@within(ulps)` onto the function declaration"),
                    );
                    continue;
                }
                if out.within_ulps.is_some() {
                    diagnostics.push(
                        Diagnostic::error("duplicate `@within` attribute")
                            .with_code("E0201")
                            .with_primary(attr.span, "choose at most one `@within(ulps)` tolerance"),
                    );
                    continue;
                }
                let ulps = match attr.args.as_slice() {
                    [arg] if arg.name.is_none() && arg.op.is_none() => match &arg.value.kind {
                        ExprKind::Literal(Literal::Int {
                            text,
                            base: IntBase::Decimal,
                            suffix,
                        }) if (suffix.is_none() || matches!(suffix.as_deref(), Some("u32")))
                            && !text.is_empty()
                            && text.bytes().all(|b| b.is_ascii_digit()) =>
                        {
                            text.parse::<u32>().ok()
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(ulps) = ulps {
                    out.within_ulps = Some(ulps);
                } else {
                    diagnostics.push(
                        Diagnostic::error("`@within` expects one decimal non-negative `u32` literal")
                            .with_code("E0201")
                            .with_primary(attr.span, "expected `@within(ulps)` with digits only (optional `u32` suffix)"),
                    );
                }
            }
            "export" => {
                if attr.args.is_empty() {
                    out.export = Some(None);
                } else if attr.args.len() == 1 {
                    match &attr.args[0].value.kind {
                        ExprKind::Literal(Literal::String(sym)) => {
                            out.export = Some(Some(sym.clone()));
                        }
                        _ => diagnostics.push(
                            Diagnostic::error("`@export` symbol override must be a string literal")
                                .with_code("E0202")
                                .with_primary(attr.args[0].span, "expected string literal"),
                        ),
                    }
                } else {
                    diagnostics.push(
                        Diagnostic::error("`@export` accepts zero or one string literal argument")
                            .with_code("E0202")
                            .with_primary(attr.span, "too many arguments"),
                    );
                }
            }
            "location" => {
                if attr.args.len() != 1 {
                    diagnostics.push(
                        Diagnostic::error("`@location` expects a single non-negative integer index")
                            .with_code("E0203")
                            .with_primary(attr.span, "expected `@location(N)`"),
                    );
                    continue;
                }
                if let Some(n) = arg_as_u32(&attr.args[0].value) {
                    out.location = Some(n);
                } else {
                    diagnostics.push(
                        Diagnostic::error("`@location` index must be a non-negative integer literal")
                            .with_code("E0203")
                            .with_primary(attr.args[0].span, "expected integer literal"),
                    );
                }
            }
            "builtin" => {
                if attr.args.len() != 1 {
                    diagnostics.push(
                        Diagnostic::error("`@builtin` expects a single identifier name")
                            .with_code("E0204")
                            .with_primary(attr.span, "expected `@builtin(name)`"),
                    );
                    continue;
                }
                if let Some(name) = arg_as_ident(&attr.args[0].value) {
                    out.builtin = Some(name.to_owned());
                } else {
                    diagnostics.push(
                        Diagnostic::error("`@builtin` argument must be an identifier")
                            .with_code("E0204")
                            .with_primary(attr.args[0].span, "expected identifier"),
                    );
                }
            }
            "storage" => {
                if attr.args.len() != 1 {
                    diagnostics.push(
                        Diagnostic::error("`@storage` expects `read` or `read_write`")
                            .with_code("E0205")
                            .with_primary(attr.span, "expected `@storage(read|read_write)`"),
                    );
                    continue;
                }
                match arg_as_ident(&attr.args[0].value) {
                    Some("read") => out.storage = Some(StorageAccess::Read),
                    Some("read_write") => out.storage = Some(StorageAccess::ReadWrite),
                    _ => diagnostics.push(
                        Diagnostic::error("invalid `@storage` access mode")
                            .with_code("E0205")
                            .with_primary(attr.args[0].span, "expected `read` or `read_write`"),
                    ),
                }
            }
            "workgroup_size" => {
                if attr.args.is_empty() || attr.args.len() > 3 {
                    diagnostics.push(
                        Diagnostic::error("`@workgroup_size` expects 1 to 3 positive integer dimensions")
                            .with_code("E0206")
                            .with_primary(attr.span, "expected `@workgroup_size(x, y, z)`"),
                    );
                    continue;
                }
                let mut dims = [1u32; 3];
                let mut valid = true;
                for (i, arg) in attr.args.iter().enumerate() {
                    match arg_as_u32(&arg.value) {
                        Some(v) if v > 0 => dims[i] = v,
                        _ => {
                            diagnostics.push(
                                Diagnostic::error("`@workgroup_size` dimension must be a positive integer")
                                    .with_code("E0206")
                                    .with_primary(arg.span, "expected positive integer"),
                            );
                            valid = false;
                        }
                    }
                }
                if valid {
                    out.workgroup_size = Some(dims);
                }
            }
            "budget" => {
                if attr.args.is_empty() {
                    diagnostics.push(
                        Diagnostic::error("`@budget` expects a comparison such as `binary_kb <= 512`")
                            .with_code("E0207")
                            .with_primary(attr.span, "missing budget constraint"),
                    );
                    continue;
                }
                for arg in &attr.args {
                    if let (Some(metric), Some(op), Some(limit)) = (
                        arg.name.as_ref(),
                        arg.op,
                        arg_as_f64(&arg.value),
                    ) {
                        if !matches!(op, AttrArgOp::Le | AttrArgOp::Lt | AttrArgOp::Eq) {
                            diagnostics.push(
                                Diagnostic::error("`@budget` operator must be `<=`, `<`, or `==`")
                                    .with_code("E0207")
                                    .with_primary(arg.span, "unsupported budget operator"),
                            );
                        } else {
                            if metric.name == "steps" {
                                let bound = match &arg.value.kind {
                                    ExprKind::Literal(Literal::Int { text, base, suffix: None }) =>
                                        u64::from_str_radix(&text.replace('_', ""), base.radix()).ok(),
                                    _ => None,
                                };
                                if site != AttrSite::Fn || op != AttrArgOp::Le || bound.is_none()
                                    || out.max_steps.is_some()
                                {
                                    diagnostics.push(Diagnostic::error("expected one @budget(steps <= N) on a function")
                                        .with_code("E0207").with_primary(arg.span, "use an unsigned integer step bound"));
                                    continue;
                                }
                                out.max_steps = bound;
                            }
                            out.budgets.push(BudgetAttr {
                                metric: metric.name.clone(),
                                op,
                                limit,
                                span: attr.span,
                            });
                        }
                    } else {
                        diagnostics.push(
                            Diagnostic::error("invalid `@budget` constraint")
                                .with_code("E0207")
                                .with_primary(arg.span, "expected `metric <= number`"),
                        );
                    }
                }
            }
            "when" => {
                if is_param {
                    diagnostics.push(
                        Diagnostic::error("`@when` is not allowed on parameters")
                            .with_code("E0218")
                            .with_primary(attr.span, "move `@when(...)` to the enclosing item"),
                    );
                    continue;
                }
                if out.when_cond.is_some() {
                    diagnostics.push(
                        Diagnostic::error("duplicate `@when` attribute on the same item")
                            .with_code("E0218")
                            .with_primary(attr.span, "combine conditions with `&&` or `all(...)`"),
                    );
                    continue;
                }
                match slime_syntax::targets::parse_when_attr(attr) {
                    Ok(cond) => {
                        out.when_cond = Some(cond);
                        out.when_span = Some(attr.span);
                    }
                    Err(diag) => diagnostics.push(*diag),
                }
            }
            "derive_fn" => {
                require_no_args(attr, diagnostics);
                out.is_derive_fn = true;
            }
            "derive" => {
                for arg in &attr.args {
                    if let Some(name) = arg_as_ident(&arg.value) {
                        out.derives.push(name.to_owned());
                    } else {
                        diagnostics.push(
                            Diagnostic::error("`@derive` argument must be a trait name")
                                .with_code("E0208")
                                .with_primary(arg.span, "expected trait identifier"),
                        );
                    }
                }
            }
            other if !is_module => {
                diagnostics.push(
                    Diagnostic::warning(format!("unknown attribute `@{other}`"))
                        .with_code("E0209")
                        .with_primary(attr.name.span, "unrecognized attribute"),
                );
            }
            other => {
                diagnostics.push(
                    Diagnostic::warning(format!("unknown module attribute `@!{other}`"))
                        .with_code("E0209")
                        .with_primary(attr.name.span, "unrecognized module attribute"),
                );
            }
        }
    }

    if let Some(first) = attrs.first() {
        if out.is_real_time && (out.is_may_park || out.is_worker_blocking) {
            diagnostics.push(
                Diagnostic::error("`@real_time` cannot be combined with `@may_park` or `@worker_blocking`")
                    .with_code("E0203")
                    .with_primary(first.span, "conflicting execution-class attributes"),
            );
        } else if out.is_may_park && out.is_worker_blocking {
            diagnostics.push(
                Diagnostic::error("`@may_park` cannot be combined with `@worker_blocking`")
                    .with_code("E0203")
                    .with_primary(first.span, "conflicting execution-class attributes"),
            );
        }
    }

    out
}

fn require_no_args(attr: &Attribute, diagnostics: &mut DiagnosticBag) {
    if attr.has_parens || !attr.args.is_empty() {
        diagnostics.push(
            Diagnostic::error(format!("`@{}` does not accept arguments", attr.name.name))
                .with_code("E0200")
                .with_primary(attr.span, "remove arguments"),
        );
    }
}

fn arg_as_ident(expr: &slime_syntax::ast::Expr) -> Option<&str> {
    if let ExprKind::Path(p) = &expr.kind {
        p.as_ident().map(|id| id.name.as_str())
    } else {
        None
    }
}

fn arg_as_u32(expr: &slime_syntax::ast::Expr) -> Option<u32> {
    if let ExprKind::Literal(Literal::Int { text, base, .. }) = &expr.kind {
        u32::from_str_radix(&text.replace('_', ""), base.radix()).ok()
    } else {
        None
    }
}

fn arg_as_f64(expr: &slime_syntax::ast::Expr) -> Option<f64> {
    match &expr.kind {
        ExprKind::Literal(Literal::Int { text, base, .. }) => {
            u64::from_str_radix(&text.replace('_', ""), base.radix()).ok().map(|n| n as f64)
        }
        ExprKind::Literal(Literal::Float { text, .. }) => text.replace('_', "").parse::<f64>().ok(),
        _ => None,
    }
}
