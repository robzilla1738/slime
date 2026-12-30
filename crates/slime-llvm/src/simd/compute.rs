//! Batch adapters for Wasm and native SIMD maps.
use super::super::*;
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
pub(crate) fn append_batch(
    ir: &mut String,
    module: &Module,
    opts: &CodegenOptions,
    func: &Function,
    symbol: &str,
    buffers: &[Buffer],
    scalar_loop: Option<usize>,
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
                "native SIMD requires an ARM64 or x86-64 two-input f32 map for {}",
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
        if opts.target == Target::Native {
            // Only f32 arrays reach this path. Use element indices so a valid
            // large count cannot overflow a signed i32 byte offset.
            let _ = writeln!(
                body,
                "  %element{i} = getelementptr float, ptr %buf{i}, i32 %i"
            );
        } else {
            let _ = writeln!(body, "  %offset{i} = mul i32 %i, {}", buffer.stride);
            let _ = writeln!(
                body,
                "  %element{i} = getelementptr i8, ptr %buf{i}, i32 %offset{i}"
            );
        }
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
    let hint = scalar_loop.map_or_else(String::new, |id| format!(", !llvm.loop !{id}"));
    let _ = writeln!(
        ir,
        "  %empty = icmp eq i32 %count, 0
  br i1 %empty, label %done, label %loop
loop:
  %i = phi i32 [0, %entry], [%next, %loop]
{body}  %next = add i32 %i, 1
  %more = icmp ult i32 %next, %count
  br i1 %more, label %loop, label %done{hint}
done:
  ret void
}}"
    );
    Ok(())
}

#[derive(Clone)]
struct Lanes {
    operand: String,
    // Bits 0 and 1 identify storage inputs contributing to this value.
    inputs: u8,
}

pub(crate) struct VectorPlan {
    instructions: String,
    result: String,
    first_op: &'static str,
}

/// Keep the Web adapter restricted to its original ordered binary contract.
pub fn simd_op(func: &Function, buffers: &[Buffer]) -> Option<&'static str> {
    vector_plan(func, buffers, Target::Wasm32).map(|plan| plan.first_op)
}

pub fn supports_native_simd(func: &Function, buffers: &[Buffer]) -> bool {
    vector_plan(func, buffers, Target::Native).is_some()
}

/// Map each MIR definition to a fresh four-lane SSA value. Preserve operand
/// order and intermediate rounding, including when a local is reassigned.
/// Reject the whole batch for any non-arithmetic statement or control flow.
pub(crate) fn vector_plan(
    func: &Function,
    buffers: &[Buffer],
    target: Target,
) -> Option<VectorPlan> {
    if func.is_fast_math
        || func.param_count != 2
        || func.ret_ty != Type::F32
        || func.param_locals().iter().any(|p| p.ty != Type::F32)
        || buffers.len() != 3
        || buffers
            .iter()
            .any(|b| b.stride != 4 || b.fields.len() != 1 || b.fields[0] != (0..4))
    {
        return None;
    }
    let [block] = func.blocks.as_slice() else {
        return None;
    };
    let mut values = vec![None; func.locals.len()];
    values[0] = Some(Lanes {
        operand: "%x".into(),
        inputs: 1,
    });
    values[1] = Some(Lanes {
        operand: "%y".into(),
        inputs: 2,
    });
    let read = |arg: &Operand, map: &[Option<Lanes>]| match arg {
        Operand::Move(p) | Operand::Copy(p) if p.projections.is_empty() => {
            map.get(p.local.index())?.clone()
        }
        Operand::Const(ConstValue::F32(v)) if target == Target::Native && v.is_finite() => {
            let c = fmt_f32(*v);
            Some(Lanes {
                operand: format!("<float {c}, float {c}, float {c}, float {c}>"),
                inputs: 0,
            })
        }
        _ => None,
    };
    let mut instructions = String::new();
    let mut first_op = None;
    for (index, stmt) in block.stmts.iter().enumerate() {
        match stmt {
            Statement::StorageLive { .. }
            | Statement::StorageDead { .. }
            | Statement::Nop { .. } => {}
            Statement::Assign { place, rvalue, .. }
                if place.projections.is_empty()
                    && func.locals.get(place.local.index())?.ty == Type::F32 =>
            {
                let value = match rvalue {
                    Rvalue::Use(arg) => read(arg, &values)?,
                    Rvalue::BinaryOp { op, lhs, rhs } => {
                        let lhs = read(lhs, &values)?;
                        let rhs = read(rhs, &values)?;
                        if target == Target::Wasm32
                            && (first_op.is_some() || lhs.inputs != 1 || rhs.inputs != 2)
                        {
                            return None;
                        }
                        let opcode = match op {
                            BinOp::FAdd => "fadd",
                            BinOp::FSub => "fsub",
                            BinOp::FMul => "fmul",
                            BinOp::FDiv => "fdiv",
                            _ => return None,
                        };
                        first_op.get_or_insert(opcode);
                        let operand = format!("%lane{index}");
                        let _ = writeln!(
                            instructions,
                            "  {operand} = {opcode} <4 x float> {}, {}",
                            lhs.operand, rhs.operand
                        );
                        Lanes {
                            operand,
                            inputs: lhs.inputs | rhs.inputs,
                        }
                    }
                    _ => return None,
                };
                values[place.local.index()] = Some(value);
            }
            _ => return None,
        }
    }
    let Terminator::Return { value, .. } = &block.terminator else {
        return None;
    };
    let result = read(value, &values)?;
    if result.inputs != 3 {
        return None;
    }
    Some(VectorPlan {
        instructions,
        result: result.operand,
        first_op: first_op?,
    })
}

/// Use unaligned vector loads: chunk buffers are packed end to end, and
/// even a page-aligned start does not imply a 16-byte-aligned second array.
pub(crate) fn append_simd(ir: &mut String, batch: &str, plan: &VectorPlan, target: Target) {
    let body = &plan.instructions;
    let value = &plan.result;
    let (result, guard, finish) = match target {
        Target::Wasm32 => ("void", String::new(), "ret void"),
        Target::Native => (
            "i32",
            native_guard(4),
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
{body}  store <4 x float> {value}, ptr %po, align 1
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

/// The scalar ABI returns the number of elements, including counts below 4.
pub(crate) fn append_scalar(ir: &mut String, batch: &str) {
    let guard = native_guard(1);
    let _ = writeln!(
        ir,
        r#"
define i32 @{batch}_scalar(i32 %count, ptr %a, ptr %b, ptr %out) nounwind #0 {{
entry:
{guard}  call void @{batch}(i32 %count, ptr %a, ptr %b, ptr %out)
  ret i32 %count
}}"#
    );
}

/// Choose an eligible native loop once. Use the checked forced entry
/// points so the validation and rejection behavior cannot diverge.
/// Keep both bodies out of line to avoid duplicating the vector kernel.
pub(crate) fn append_auto(ir: &mut String, batch: &str) {
    let _ = writeln!(
        ir,
        r#"
define i32 @{batch}_auto(i32 %count, ptr %a, ptr %b, ptr %out) nounwind #0 {{
entry:
  %short = icmp ult i32 %count, 4
  br i1 %short, label %scalar, label %simd
scalar:
  %elements = tail call i32 @{batch}_scalar(i32 %count, ptr %a, ptr %b, ptr %out) noinline
  ret i32 %elements
simd:
  %groups = call i32 @{batch}_simd(i32 %count, ptr %a, ptr %b, ptr %out) noinline
  %ok = icmp ne i32 %groups, 0
  %processed = select i1 %ok, i32 %count, i32 0
  ret i32 %processed
}}"#
    );
}

// Signed GEP indices require a positive i32 count. Reject overlaps before
// the first write, including partial overlaps in either direction. The two
// read-only arrays may alias. Array capacity remains a C caller obligation.
fn native_guard(minimum: u32) -> String {
    format!(
        r#"  %short_count = icmp slt i32 %count, {minimum}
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
"#
    )
}
