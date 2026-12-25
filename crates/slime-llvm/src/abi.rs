//! Native slice parameters are two-word C structs. SysV AMD64 assigns both
//! words to integer registers or the entire descriptor to the stack. LLVM's
//! default aggregate lowering can split the descriptor across the boundary.
use super::*;

/// AAPCS64 passes a large composite by address, except for homogeneous
/// floating aggregates. Above 16 bytes only three or four doubles can
/// qualify in Slime's C representation. The callee copies into its local.
pub(crate) fn indirect(m: &Module, ty: &Type, opts: &CodegenOptions) -> Option<String> {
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

pub(super) struct Parameters {
    remaining_gprs: Option<u32>,
}

impl Parameters {
    pub(super) fn new(m: &Module, opts: &CodegenOptions, ret: &Type) -> Self {
        let sysv = opts.target == Target::Native
            && opts.native_triple.starts_with("x86_64-")
            && !opts.native_triple.contains("windows");
        // LLVM introduces the hidden return pointer when a result is too
        // large for the two eightbyte return registers.
        let remaining_gprs = sysv.then(|| {
            let indirect = llvm_type_size_align(m, ret, Target::Native).0 > 16;
            6 - u32::from(indirect)
        });
        Self { remaining_gprs }
    }

    /// Advance the integer argument bank. SSE arguments and aggregates
    /// already passed by memory do not consume integer argument registers.
    pub(super) fn stack_slice(&mut self, m: &Module, ty: &Type) -> bool {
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
        Type::ColumnsView { fields, .. } => u32::try_from(fields.len()).unwrap_or(0).saturating_add(1),
        _ => 1,
    }
}

pub(super) fn signature(m: &Module, f: &Function, opts: &CodegenOptions) -> Vec<String> {
    let mut params = Parameters::new(m, opts, &f.ret_ty);
    f.param_locals()
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let lty = llvm_type(m, &l.ty);
            if params.stack_slice(m, &l.ty) {
                format!("ptr byval(%slime.Slice) align 8 %p{i}")
            } else if native_slice_ref(&l.ty, opts.target) {
                format!("{} %p{i}", view::header(m, &l.ty))
            } else if let Some(prefix) = indirect(m, &l.ty, opts) {
                format!("{prefix} %p{i}")
            } else {
                format!("{lty} %p{i}")
            }
        })
        .collect()
}
