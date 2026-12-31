//! Native slice parameters are two-word C structs. SysV AMD64 assigns both
//! words to integer registers or the entire descriptor to the stack. LLVM's
//! default aggregate lowering can split the descriptor across the boundary.
use super::super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParamAbi {
    Direct,
    Indirect(String),
    Coerced(&'static str),
    StackSlice,
}

pub(crate) fn is_win64(opts: &CodegenOptions) -> bool {
    opts.target == Target::Native
        && opts.native_triple.starts_with("x86_64-")
        && opts.native_triple.contains("windows")
}

fn is_sysv_x86_64(opts: &CodegenOptions) -> bool {
    opts.target == Target::Native
        && opts.native_triple.starts_with("x86_64-")
        && !opts.native_triple.contains("windows")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReturnAbi {
    Direct,
    Coerced(&'static str),
    Sret { lty: String, align: u32 },
}

pub(crate) fn return_abi(m: &Module, ty: &Type, opts: &CodegenOptions) -> ReturnAbi {
    if !is_win64(opts) {
        return ReturnAbi::Direct;
    }
    if matches!(
        ty,
        Type::Struct(_)
            | Type::Tuple(_)
            | Type::Array(_, _)
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
            | Type::Mat4
            | Type::Slice { .. }
    ) {
        let (sz, al) = llvm_type_size_align(m, ty, opts.target);
        return match sz {
            0 => ReturnAbi::Direct,
            1 => ReturnAbi::Coerced("i8"),
            2 => ReturnAbi::Coerced("i16"),
            4 => ReturnAbi::Coerced("i32"),
            8 => ReturnAbi::Coerced("i64"),
            _ => ReturnAbi::Sret {
                lty: llvm_type(m, ty),
                align: al.max(1),
            },
        };
    }
    ReturnAbi::Direct
}

pub(crate) fn return_header<'a>(ret_abi: &ReturnAbi, ret_lty: &'a str) -> &'a str {
    match ret_abi {
        ReturnAbi::Sret { .. } => "void",
        ReturnAbi::Coerced(cty) => cty,
        ReturnAbi::Direct if ret_lty == "{}" => "void",
        ReturnAbi::Direct => ret_lty,
    }
}

/// Type coercion applied when a parameter stays passed by value in registers
/// (Win64 `{1,2,4,8}`-byte aggregates -> integer scalar; SysV x86-64 `Vec3` ->
/// `{ <2 x float>, float }`, which LLVM lowers to `(<2 x float>, float)`).
pub(crate) fn coerced_param(m: &Module, ty: &Type, opts: &CodegenOptions) -> Option<&'static str> {
    if is_win64(opts) {
        if matches!(ty, Type::Struct(_) | Type::Tuple(_) | Type::Array(_, _) | Type::Vec2) {
            let (sz, _) = llvm_type_size_align(m, ty, opts.target);
            return match sz {
                1 => Some("i8"),
                2 => Some("i16"),
                4 => Some("i32"),
                8 => Some("i64"),
                _ => None,
            };
        }
        return None;
    }
    if is_sysv_x86_64(opts) && matches!(ty, Type::Vec3) {
        return Some("{ <2 x float>, float }");
    }
    None
}

/// Alignment required on the temporary stack slot used to bitcast between
/// `llvm_type(m, ty)` and `coerced_param(m, ty, opts)`.
pub(crate) fn coerced_align(coerced_ty: &str, natural_align: u32) -> u32 {
    let min_align = match coerced_ty {
        "i8" => 1,
        "i16" => 2,
        "i32" => 4,
        "i64" | "{ <2 x float>, float }" => 8,
        _ => 1,
    };
    natural_align.max(min_align)
}

/// Emit `dst = <coerced_ty>` loaded from a temporary stack slot holding `src_val` of `src_lty`.
pub(crate) fn emit_coerce_to_abi(
    scratch: &mut String,
    out: &mut String,
    next_tmp: &mut impl FnMut() -> String,
    src_lty: &str,
    src_val: &str,
    coerced_ty: &str,
    align: u32,
) -> String {
    let slot = next_tmp();
    let val = next_tmp();
    let _ = writeln!(scratch, "  {slot} = alloca {coerced_ty}, align {align}");
    let _ = writeln!(out, "  store {coerced_ty} zeroinitializer, ptr {slot}, align {align}");
    let _ = writeln!(out, "  store {src_lty} {src_val}, ptr {slot}, align {align}");
    let _ = writeln!(out, "  {val} = load {coerced_ty}, ptr {slot}, align {align}");
    val
}

/// Emit `dst = <dst_lty>` loaded from a temporary stack slot holding `src_val` of `coerced_ty`.
pub(crate) fn emit_coerce_from_abi(
    out: &mut String,
    next_tmp: &mut impl FnMut() -> String,
    coerced_ty: &str,
    src_val: &str,
    dst_lty: &str,
    align: u32,
) -> String {
    let slot = next_tmp();
    let val = next_tmp();
    let _ = writeln!(out, "  {slot} = alloca {coerced_ty}, align {align}");
    let _ = writeln!(out, "  store {coerced_ty} {src_val}, ptr {slot}, align {align}");
    let _ = writeln!(out, "  {val} = load {dst_lty}, ptr {slot}, align {align}");
    val
}

/// AAPCS64 passes a large composite by address, except for homogeneous
/// floating aggregates. Above 16 bytes only three or four doubles can
/// qualify in Slime's C representation. Win64 passes every aggregate whose
/// size is not in `{1, 2, 4, 8}` bytes indirectly by pointer (no `byval`).
/// The callee copies into its local.
pub(crate) fn indirect(m: &Module, ty: &Type, opts: &CodegenOptions) -> Option<String> {
    if is_win64(opts) {
        if native_slice_ref(ty, opts.target) {
            return Some("ptr".into());
        }
        let aggregate = matches!(
            ty,
            Type::Struct(_)
                | Type::Tuple(_)
                | Type::Array(_, _)
                | Type::Vec3
                | Type::Vec4
                | Type::Mat4
                | Type::Slice { .. }
        );
        if aggregate {
            let (sz, _) = llvm_type_size_align(m, ty, opts.target);
            if sz > 0 && !matches!(sz, 1 | 2 | 4 | 8) {
                return Some("ptr".into());
            }
        }
        return None;
    }
    if !uses_byval(m, ty, opts.target) {
        return None;
    }
    if opts.target == Target::Native
        && matches!(
            opts.native_triple.split('-').next(),
            Some("arm64" | "aarch64")
        )
    {
        if matches!(double_lanes(m, ty), Some(3 | 4)) {
            return None;
        }
        return Some("ptr".into());
    }
    let lty = llvm_type(m, ty);
    let (_, al) = llvm_type_size_align(m, ty, opts.target);
    Some(format!("ptr byval({lty}) align({al})"))
}

fn double_lanes(m: &Module, ty: &Type) -> Option<u32> {
    match ty {
        Type::F64 => Some(1),
        Type::Array(elem, n) => double_lanes(m, elem)?.checked_mul(*n),
        Type::Tuple(fields) => fields
            .iter()
            .try_fold(0u32, |n, ty| n.checked_add(double_lanes(m, ty)?)),
        Type::Struct(id) => m.structs[id.index()]
            .fields
            .iter()
            .try_fold(0u32, |n, field| n.checked_add(double_lanes(m, &field.ty)?)),
        _ => None,
    }
}

pub(crate) struct Parameters {
    remaining_gprs: Option<u32>,
    remaining_xmms: Option<u32>,
}

impl Parameters {
    pub(crate) fn new(m: &Module, opts: &CodegenOptions, ret: &Type) -> Self {
        let sysv = is_sysv_x86_64(opts);
        // LLVM introduces the hidden return pointer when a result is too
        // large for the two eightbyte return registers.
        let remaining_gprs = sysv.then(|| {
            let indirect = llvm_type_size_align(m, ret, Target::Native).0 > 16;
            6 - u32::from(indirect)
        });
        let remaining_xmms = sysv.then_some(8);
        Self {
            remaining_gprs,
            remaining_xmms,
        }
    }

    /// Classify the next parameter and advance the SysV integer/SSE register banks.
    pub(crate) fn next(&mut self, m: &Module, ty: &Type, opts: &CodegenOptions) -> ParamAbi {
        if self.stack_slice(m, ty) {
            return ParamAbi::StackSlice;
        }
        if let Some(xmms) = &mut self.remaining_xmms {
            if matches!(ty, Type::Vec3) {
                if *xmms < 2 {
                    return ParamAbi::Indirect("ptr byval([3 x float]) align 8".to_owned());
                }
                *xmms -= 2;
                return ParamAbi::Coerced("{ <2 x float>, float }");
            }
            *xmms = xmms.saturating_sub(sse_regs(m, ty));
        }
        if let Some(ind) = indirect(m, ty, opts) {
            return ParamAbi::Indirect(ind);
        }
        if let Some(cty) = coerced_param(m, ty, opts) {
            return ParamAbi::Coerced(cty);
        }
        ParamAbi::Direct
    }

    /// Advance the integer argument bank. SSE arguments and aggregates
    /// already passed by memory do not consume integer argument registers.
    pub(crate) fn stack_slice(&mut self, m: &Module, ty: &Type) -> bool {
        let Some(available) = &mut self.remaining_gprs else {
            return false;
        };
        // Adapted descriptors are internal LLVM values. Both sides use the
        // same aggregate signature rather than the public two-word C ABI.
        if m.adapted_slice(ty) {
            *available = 0;
            return false;
        }
        let slice = ty.is_slice() || native_slice_ref(ty, Target::Native);
        if slice && *available < 2 {
            return true;
        }
        let words = if slice { 2 } else { integer_words(m, ty) };
        *available = available.saturating_sub(words);
        false
    }
}

fn sse_regs(m: &Module, ty: &Type) -> u32 {
    if uses_byval(m, ty, Target::Native) {
        return 0;
    }
    match ty {
        Type::F32 | Type::F64 => 1,
        Type::Vec2 | Type::Vec3 => 2,
        Type::Vec4 => 4,
        Type::Mat4 => 16,
        Type::Struct(id) => m.structs[id.index()]
            .fields
            .iter()
            .map(|f| sse_regs(m, &f.ty))
            .sum(),
        Type::Tuple(fields) => fields.iter().map(|t| sse_regs(m, t)).sum(),
        Type::Array(elem, n) => sse_regs(m, elem).saturating_mul(*n),
        _ => 0,
    }
}

// Count the integer components of the LLVM values that precede a descriptor.
// Large byval parameters occupy stack space only.
fn integer_words(m: &Module, ty: &Type) -> u32 {
    if uses_byval(m, ty, Target::Native) {
        return 0;
    }
    match ty {
        Type::Unit | Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => 0,
        Type::Struct(id) => m.structs[id.index()]
            .fields
            .iter()
            .map(|f| integer_words(m, &f.ty))
            .sum(),
        Type::Tuple(fields) => fields.iter().map(|ty| integer_words(m, ty)).sum(),
        Type::Array(elem, n) => integer_words(m, elem).saturating_mul(*n),
        Type::Slice { .. } => 2,
        Type::Handle(_) => 3,
        Type::Enum(_) => llvm_type_size_align(m, ty, Target::Native).0.div_ceil(8),
        Type::Table(_) => 6,
        Type::Columns(_) => 2,
        Type::ColumnsView { fields, .. } => {
            u32::try_from(fields.len()).unwrap_or(0).saturating_add(1)
        }
        _ => 1,
    }
}

pub(crate) fn argument_type(m: &Module, ty: &Type, opts: &CodegenOptions, mode: &ParamAbi) -> String {
    match mode {
        ParamAbi::StackSlice => "ptr byval(%slime.Slice) align 8".to_owned(),
        ParamAbi::Indirect(prefix) => prefix.clone(),
        ParamAbi::Coerced(cty) => (*cty).to_owned(),
        ParamAbi::Direct if native_slice_ref(ty, opts.target) => view::header(m, ty).to_owned(),
        ParamAbi::Direct => llvm_type(m, ty),
    }
}

pub(crate) fn signature(m: &Module, f: &Function, opts: &CodegenOptions) -> Vec<String> {
    signature_with_facts(m, f, opts, None)
}

pub(crate) fn signature_with_facts(
    m: &Module,
    f: &Function,
    opts: &CodegenOptions,
    facts: Option<&crate::facts::proved::FnFacts>,
) -> Vec<String> {
    let mut out = Vec::new();
    if let ReturnAbi::Sret { lty, align } = return_abi(m, &f.ret_ty, opts) {
        out.push(format!("ptr sret({lty}) align {align} %__sret"));
    }
    let mut params = Parameters::new(m, opts, &f.ret_ty);
    out.extend(f.param_locals().iter().enumerate().map(|(i, l)| {
        let mode = params.next(m, &l.ty, opts);
        let mut abi = argument_type(m, &l.ty, opts, &mode);
        if let Some(pf) = facts.and_then(|ff| ff.params.get(i)) {
            if mode == ParamAbi::Direct && !native_slice_ref(&l.ty, opts.target) {
                if matches!(l.ty, Type::Ref { .. }) {
                    abi.push_str(&pf.format_ptr_attrs());
                } else if matches!(l.ty, Type::I32 | Type::U32 | Type::I64 | Type::U64) {
                    abi.push_str(&pf.format_scalar_range_attr());
                }
            }
        }
        format!("{abi} %p{i}")
    }));
    out
}

/// Forward the arguments after the receiver. Replacing a two-word fat pointer
/// with its data pointer can move a SysV slice between registers and the stack.
pub(crate) fn method_arguments(
    out: &mut String,
    m: &Module,
    opts: &CodegenOptions,
    stub: &Function,
    method: &Function,
    table: u32,
    args: &mut Vec<String>,
) {
    let mut incoming = Parameters::new(m, opts, &stub.ret_ty);
    let mut outgoing = Parameters::new(m, opts, &method.ret_ty);
    let _ = incoming.next(m, &stub.locals[0].ty, opts);
    let _ = outgoing.next(m, &method.locals[0].ty, opts);
    for (i, param) in stub.param_locals().iter().enumerate().skip(1) {
        let from = incoming.next(m, &param.ty, opts);
        let to = outgoing.next(m, &param.ty, opts);
        let abi = argument_type(m, &param.ty, opts, &to);
        let from_stack = from == ParamAbi::StackSlice;
        let to_stack = to == ParamAbi::StackSlice;
        if from_stack == to_stack {
            let value = match (&from, &to) {
                (ParamAbi::Coerced(cty), ParamAbi::Indirect(_)) => {
                    let (_, al) = llvm_type_size_align(m, &param.ty, opts.target);
                    let cal = coerced_align(cty, al);
                    let slot = format!("%vec_{table}_{i}");
                    let _ = writeln!(out, "  {slot} = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p{i}, ptr {slot}, align {cal}");
                    slot
                }
                (ParamAbi::Indirect(_), ParamAbi::Coerced(cty)) => {
                    let lty = llvm_type(m, &param.ty);
                    let (_, al) = llvm_type_size_align(m, &param.ty, opts.target);
                    let cal = coerced_align(cty, al);
                    let raw = format!("%vec_{table}_{i}_raw");
                    let slot = format!("%vec_{table}_{i}_slot");
                    let val = format!("%vec_{table}_{i}");
                    let _ = writeln!(out, "  {raw} = load {lty}, ptr %p{i}, align {al}");
                    let _ = writeln!(out, "  {slot} = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} zeroinitializer, ptr {slot}, align {cal}");
                    let _ = writeln!(out, "  store {lty} {raw}, ptr {slot}, align {al}");
                    let _ = writeln!(out, "  {val} = load {cty}, ptr {slot}, align {cal}");
                    val
                }
                _ => format!("%p{i}"),
            };
            args.push(format!("{abi} {value}"));
            continue;
        }
        let value = format!("%slice_{table}_{i}");
        if to_stack {
            let _ = writeln!(out, "  {value} = alloca %slime.Slice, align 8");
            let _ = writeln!(out, "  store %slime.Slice %p{i}, ptr {value}, align 8");
        } else {
            let _ = writeln!(out, "  {value} = load %slime.Slice, ptr %p{i}, align 8");
        }
        args.push(format!("{abi} {value}"));
    }
}
