//! Batch adapters for Wasm and native SIMD maps.
use super::*;
use std::ops::Range;

pub struct Batch {
    pub function: String,
    pub symbol: String,
    pub buffers: Vec<Buffer>,
    pub simd: bool,
}

pub struct Buffer {
    /// Zero for a broadcast uniform.
    pub stride: u32,
    /// Byte ranges occupied by the packed CPU value in a shader record.
    pub fields: Vec<Range<u32>>,
}

impl Buffer {
    fn needs_pack(&self) -> bool {
        self.fields.len() != 1 || self.fields[0].start != 0
    }

    fn transfer(&self, ir: &mut String, index: usize, output: bool) {
        let mut packed = 0;
        for field in &self.fields {
            let start = field.start;
            let size = field.end - start;
            let src = format!("%source{index}_{start}");
            let dst = format!("%dest{index}_{start}");
            let _ = writeln!(
                ir,
                "  {src} = getelementptr i8, ptr %element{index}, i32 {start}"
            );
            let _ = writeln!(
                ir,
                "  {dst} = getelementptr i8, ptr %packed{index}, i32 {packed}"
            );
            let (from, to) = if output { (dst, src) } else { (src, dst) };
            let _ = writeln!(
                ir,
                "  call void @llvm.memcpy.p0.p0.i64(ptr {to}, ptr {from}, i64 {size}, i1 false)"
            );
            packed += size;
        }
    }
}

/// The last buffer is the destination. All views use WebGPU strides so both
/// backends accept the same arrays, even when a record contains a vec3.
pub(super) fn append_batch(
    ir: &mut String,
    module: &Module,
    opts: &CodegenOptions,
    func: &Function,
    symbol: &str,
    buffers: &[Buffer],
) -> Result<(), String> {
    let out = func.param_locals().len();
    if buffers.len() != out + 1 {
        return Err(format!("invalid compute signature for {}", func.name));
    }
    // Native adapters must keep the same CPU features as their scalar
    // helper even when exported IR is compiled without driver flags.
    let (linkage, attrs) = if opts.target == Target::Native {
        if !(is_aarch64_native(opts) || is_x86_64_native(opts)) {
            return Err(format!(
                "native SIMD requires an ARM64 or x86-64 binary f32 map for {}",
                func.name
            ));
        }
        ("internal ", " #0")
    } else {
        ("", "")
    };
    let _ = write!(ir, "\ndefine {linkage}void @{symbol}(i32 %count");
    for i in 0..buffers.len() {
        let _ = write!(ir, ", ptr %buf{i}");
    }
    let _ = writeln!(ir, ") nounwind{attrs} {{\nentry:");
    let types = func
        .param_locals()
        .iter()
        .map(|p| &p.ty)
        .chain([&func.ret_ty]);
    let mut body = String::new();
    let mut args = Vec::new();
    for (i, (buffer, ty)) in buffers.iter().zip(types).enumerate() {
        let (size, align) = llvm_type_size_align(module, ty, opts.target);
        let bytes: u32 = buffer.fields.iter().map(|f| f.end - f.start).sum();
        if size != bytes || size == 0 || align > 4 {
            return Err(format!("incompatible compute layout for {} buffer {i}: CPU {size} bytes, GPU {bytes} live bytes", func.name));
        }
        let lty = llvm_type(module, ty);
        let _ = writeln!(body, "  %offset{i} = mul i32 %i, {}", buffer.stride);
        let _ = writeln!(
            body,
            "  %element{i} = getelementptr i8, ptr %buf{i}, i32 %offset{i}"
        );
        let ptr = if buffer.needs_pack() {
            let _ = writeln!(ir, "  %packed{i} = alloca {lty}, align 4");
            if i != out {
                buffer.transfer(&mut body, i, false);
            }
            format!("%packed{i}")
        } else {
            format!("%element{i}")
        };
        if i == out {
            let _ = writeln!(
                body,
                "  %result = call {lty} @{}({})",
                func.name,
                args.join(", ")
            );
            let _ = writeln!(body, "  store {lty} %result, ptr {ptr}, align 4");
            if buffer.needs_pack() {
                buffer.transfer(&mut body, i, true);
            }
        } else if let Some(prefix) = abi::indirect(module, ty, opts) {
            args.push(format!("{prefix} {ptr}"));
        } else {
            let _ = writeln!(body, "  %arg{i} = load {lty}, ptr {ptr}, align 4");
            args.push(format!("{lty} %arg{i}"));
        }
    }
    let _ = writeln!(
        ir,
        "  %empty = icmp eq i32 %count, 0
  br i1 %empty, label %done, label %loop
loop:
  %i = phi i32 [0, %entry], [%next, %loop]
{body}  %next = add i32 %i, 1
  %more = icmp ult i32 %next, %count
  br i1 %more, label %loop, label %done
done:
  ret void
}}"
    );
    Ok(())
}

/// Prove that the returned scalar is exactly one IEEE binary operation on
/// two distinct storage arguments. Follow lowered copies, never calls, state
/// accesses, casts, projections or branches. Unrecognized MIR stays scalar.
pub fn simd_op(func: &Function, buffers: &[Buffer]) -> Option<&'static str> {
    if func.is_fast_math
        || func.param_count != 2
        || func.ret_ty != Type::F32
        || func.param_locals().iter().any(|p| p.ty != Type::F32)
        || buffers.len() != 3
        || buffers.iter().any(|b| b.stride != 4 || b.needs_pack())
    {
        return None;
    }
    let [block] = func.blocks.as_slice() else {
        return None;
    };
    let mut values = vec![None; func.locals.len()];
    values[0] = Some(0);
    values[1] = Some(1);
    let read = |arg: &Operand, map: &[Option<u8>]| match arg {
        Operand::Move(p) | Operand::Copy(p) if p.projections.is_empty() => map[p.local.0 as usize],
        _ => None,
    };
    let mut operation = None;
    for stmt in &block.stmts {
        match stmt {
            Statement::StorageLive { .. }
            | Statement::StorageDead { .. }
            | Statement::Nop { .. } => {}
            Statement::Assign { place, rvalue, .. } if place.projections.is_empty() => {
                let value = match rvalue {
                    Rvalue::Use(arg) => read(arg, &values)?,
                    Rvalue::BinaryOp { op, lhs, rhs }
                        if operation.is_none()
                            && read(lhs, &values)? == 0
                            && read(rhs, &values)? == 1 =>
                    {
                        operation = Some(match op {
                            BinOp::FAdd => "fadd",
                            BinOp::FSub => "fsub",
                            BinOp::FMul => "fmul",
                            BinOp::FDiv => "fdiv",
                            _ => return None,
                        });
                        2
                    }
                    _ => return None,
                };
                values[place.local.0 as usize] = Some(value);
            }
            _ => return None,
        }
    }
    match &block.terminator {
        Terminator::Return { value, .. } if read(value, &values)? == 2 => operation,
        _ => None,
    }
}

/// Use unaligned vector loads: chunk buffers are packed end to end, and
/// even a page-aligned start does not imply a 16-byte-aligned second array.
pub(super) fn append_simd(ir: &mut String, batch: &str, op: &str, target: Target) {
    let (result, guard, finish) = match target {
        Target::Wasm32 => ("void", "", "ret void"),
        Target::Native => (
            "i32",
            NATIVE_GUARD,
            "%groups = lshr i32 %count, 2\n  ret i32 %groups",
        ),
    };
    let (vector_entry, attrs) = if target == Target::Native {
        ("start", " #0")
    } else {
        ("entry", "")
    };
    let _ = writeln!(
        ir,
        r#"
define {result} @{batch}_simd(i32 %count, ptr %a, ptr %b, ptr %out) nounwind{attrs} {{
entry:
{guard}  %end = and i32 %count, -4
  %short = icmp eq i32 %end, 0
  br i1 %short, label %tail, label %vector
vector:
  %i = phi i32 [0, %{vector_entry}], [%next, %vector]
  %pa = getelementptr float, ptr %a, i32 %i
  %pb = getelementptr float, ptr %b, i32 %i
  %po = getelementptr float, ptr %out, i32 %i
  %x = load <4 x float>, ptr %pa, align 1
  %y = load <4 x float>, ptr %pb, align 1
  %result = {op} <4 x float> %x, %y
  store <4 x float> %result, ptr %po, align 1
  %next = add i32 %i, 4
  %more = icmp ult i32 %next, %end
  br i1 %more, label %vector, label %tail
tail:
  %remaining = sub i32 %count, %end
  %ta = getelementptr float, ptr %a, i32 %end
  %tb = getelementptr float, ptr %b, i32 %end
  %to = getelementptr float, ptr %out, i32 %end
  call void @{batch}(i32 %remaining, ptr %ta, ptr %tb, ptr %to)
  {finish}
}}"#
    );
}

// Signed GEP indices require a positive i32 count. Reject overlaps before
// the first write, including partial overlaps in either direction. The two
// read-only arrays may alias. Array capacity remains a C caller obligation.
const NATIVE_GUARD: &str = r#"  %short_count = icmp slt i32 %count, 4
  %aa = ptrtoint ptr %a to i64
  %bb = ptrtoint ptr %b to i64
  %oo = ptrtoint ptr %out to i64
  %null_a = icmp eq i64 %aa, 0
  %null_b = icmp eq i64 %bb, 0
  %null_out = icmp eq i64 %oo, 0
  %null_in = or i1 %null_a, %null_b
  %null = or i1 %null_in, %null_out
  %in_bits = or i64 %aa, %bb
  %bits = or i64 %in_bits, %oo
  %low = and i64 %bits, 3
  %unaligned = icmp ne i64 %low, 0
  %length = zext i32 %count to i64
  %bytes = shl i64 %length, 2
  %ao = sub i64 %aa, %oo
  %oa = sub i64 %oo, %aa
  %bo = sub i64 %bb, %oo
  %ob = sub i64 %oo, %bb
  %a_after = icmp ult i64 %ao, %bytes
  %a_before = icmp ult i64 %oa, %bytes
  %b_after = icmp ult i64 %bo, %bytes
  %b_before = icmp ult i64 %ob, %bytes
  %alias_a = or i1 %a_after, %a_before
  %alias_b = or i1 %b_after, %b_before
  %alias = or i1 %alias_a, %alias_b
  %bad_ptr = or i1 %null, %unaligned
  %bad_range = or i1 %short_count, %alias
  %reject = or i1 %bad_ptr, %bad_range
  br i1 %reject, label %invalid, label %start
invalid:
  ret i32 0
start:
"#;
