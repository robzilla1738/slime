//! Trusted native FFI operations for exchanging byte buffers with the OS.
//! Raw addresses are valid only for the lifetime of their backing storage.
//! As with other extern calls, the caller must uphold that contract.
use super::super::*;
use slime_mir::ExternFnDef;

pub(crate) fn emit(
    out: &mut String,
    module: &Module,
    ext: &ExternFnDef,
    target: Target,
) -> Result<bool, CodegenError> {
    let name = ext.symbol.as_str();
    let (arguments, result, body): (&[Type], Type, &str) = match name {
        "slime_slice_address" | "slime_mut_address" => (
            &[],
            Type::U64,
            "  %ptr = extractvalue %slime.Slice %p0, 0
  %address = ptrtoint ptr %ptr to i64
  ret i64 %address",
        ),
        "slime_load64" => (
            &[Type::U64],
            Type::U64,
            "  %value = load i64, ptr %ptr, align 1
  ret i64 %value",
        ),
        "slime_eq_mask32" | "slime_lt_mask32" => (
            &[Type::U64, Type::U32],
            Type::U32,
            "  %mask = bitcast <32 x i1> %match to i32
  ret i32 %mask",
        ),
        "slime_peek8" => (
            &[Type::U64],
            Type::U32,
            "  %ptr = inttoptr i64 %p0 to ptr
  %value = load i8, ptr %ptr, align 1
  %byte = zext i8 %value to i32
  ret i32 %byte",
        ),
        "slime_peek64" => (
            &[Type::U64],
            Type::U64,
            "  %ptr = inttoptr i64 %p0 to ptr
  %value = load i64, ptr %ptr, align 1
  ret i64 %value",
        ),
        _ => return Ok(false),
    };
    if target != Target::Native {
        return Err(CodegenError::new(format!(
            "{name} requires a native target"
        )));
    }
    let invalid = || CodegenError::new(format!("invalid native memory signature for {name}"));
    let params = if matches!(name, "slime_peek8" | "slime_peek64") {
        &ext.params[..]
    } else {
        let [data @ Type::Slice { elem, .. }, rest @ ..] = ext.params.as_slice() else {
            return Err(invalid());
        };
        if **elem != Type::U32 || module.adapted_slice(data) {
            return Err(invalid());
        }
        rest
    };
    if params != arguments || ext.ret != result {
        return Err(invalid());
    }
    let params = ext
        .params
        .iter()
        .enumerate()
        .map(|(i, ty)| format!("{} %p{i}", llvm_type(module, ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let ret = llvm_type(module, &result);
    let _ = writeln!(
        out,
        "define internal {ret} @{name}({params}) alwaysinline nounwind #0 {{"
    );
    if matches!(name, "slime_load64" | "slime_eq_mask32" | "slime_lt_mask32") {
        let bytes = if name == "slime_load64" { 8 } else { 32 };
        // Check without adding to the untrusted offset, which may wrap.
        let _ = writeln!(
            out,
            "  %len = extractvalue %slime.Slice %p0, 1
  %short = icmp ult i64 %len, {bytes}
  %last = sub i64 %len, {bytes}
  %past = icmp ugt i64 %p1, %last
  %invalid = or i1 %short, %past
  br i1 %invalid, label %trap, label %read
trap:
  call void @__slime_trap(i32 {bounds})
  unreachable
read:
  %base = extractvalue %slime.Slice %p0, 0
  %ptr = getelementptr inbounds i8, ptr %base, i64 %p1",
            bounds = TrapCode::OutOfBounds as u32
        );
    }
    if matches!(name, "slime_eq_mask32" | "slime_lt_mask32") {
        let predicate = if name == "slime_eq_mask32" {
            "eq"
        } else {
            "ult"
        };
        let _ = writeln!(
            out,
            "  %byte = trunc i32 %p2 to i8
  %first = insertelement <32 x i8> poison, i8 %byte, i32 0
  %needle = shufflevector <32 x i8> %first, <32 x i8> poison, <32 x i32> zeroinitializer
  %data = load <32 x i8>, ptr %ptr, align 1
  %match = icmp {predicate} <32 x i8> %data, %needle"
        );
    }
    let _ = writeln!(out, "{body}\n}}");
    Ok(true)
}
