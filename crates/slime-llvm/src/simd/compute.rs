//! Batch adapters for Wasm and native SIMD maps, plus structured missed-optimization reporting.
use super::super::*;
use std::collections::BTreeSet;
use std::fmt;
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

/// Structured reason a kernel or loop could not be vectorized or used a narrower width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MissedOptReason {
    FastMathEnabled,
    UnsupportedParamCount { expected: &'static str, got: usize },
    UnsupportedReturnType { ty: String },
    UnsupportedParamType { index: usize, ty: String },
    BufferCountMismatch { expected: usize, got: usize },
    BroadcastUniformUnsupported { index: usize },
    UnsupportedBufferLayout { index: usize, stride: u32, expected_stride: u32 },
    MultipleBasicBlocks { count: usize },
    NonArithmeticStatement { index: usize, detail: String },
    UnsupportedOperator { op: String },
    NonFiniteConstant,
    NonReturnTerminator,
    UnusedInput { missing_mask: u8 },
    EmptyKernelBody,
    TargetLacksFeature { required: String, triple: String, cpu: String },
    VectorWidthFallback { requested_bits: u32, selected_bits: u32, reason: String },
}

/// Human- and machine-readable missed-optimization report tied directly to the planner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedOptReport {
    pub function: String,
    pub stage: &'static str,
    pub reason: MissedOptReason,
    pub message: String,
    pub hint: String,
}

impl MissedOptReport {
    pub(crate) fn new(
        function: &str,
        stage: &'static str,
        reason: MissedOptReason,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            function: function.to_owned(),
            stage,
            reason,
            message: message.into(),
            hint: hint.into(),
        }
    }
}

impl fmt::Display for MissedOptReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}]: {} (hint: {})", self.function, self.stage, self.message, self.hint)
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
                "native SIMD requires an ARM64 or x86-64 scalar/vector map for {}",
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
    let mut params = abi::Parameters::new(module, opts, &func.ret_ty);
    for (i, (buffer, ty)) in buffers.iter().zip(types).enumerate() {
        let (size, align) = llvm_type_size_align(module, ty, opts.target);
        let bytes: u32 = buffer.fields.iter().map(|f| f.end - f.start).sum();
        let max_align = if opts.target == Target::Native { 8 } else { 4 };
        if size != bytes || size == 0 || align > max_align {
            return Err(format!(
                "incompatible compute layout for {} buffer {i}: CPU {size} bytes, GPU {bytes} live bytes",
                func.name
            ));
        }
        let lty = llvm_type(module, ty);
        if opts.target == Target::Native {
            // Use element indices so a valid large count cannot overflow a signed i32 byte offset.
            let _ = writeln!(
                body,
                "  %element{i} = getelementptr {lty}, ptr %buf{i}, i32 %i"
            );
        } else {
            let _ = writeln!(body, "  %offset{i} = mul i32 %i, {}", buffer.stride);
            let _ = writeln!(
                body,
                "  %element{i} = getelementptr i8, ptr %buf{i}, i32 %offset{i}"
            );
        }
        let ptr = if buffer.needs_pack() {
            let _ = writeln!(ir, "  %packed{i} = alloca {lty}, align {align}");
            if i != out {
                buffer.transfer(&mut body, i, false);
            }
            format!("%packed{i}")
        } else {
            format!("%element{i}")
        };
        if i == out {
            match abi::return_abi(module, ty, opts) {
                abi::ReturnAbi::Sret { lty: sret_lty, align: sret_al } => {
                    args.insert(0, format!("ptr sret({sret_lty}) align {sret_al} {ptr}"));
                    let _ = writeln!(body, "  call void @{}({})", func.name, args.join(", "));
                }
                abi::ReturnAbi::Coerced(cty) => {
                    let cal = abi::coerced_align(cty, align);
                    let _ = writeln!(ir, "  %rescs = alloca {cty}, align {cal}");
                    let _ = writeln!(
                        body,
                        "  %result = call {cty} @{}({})",
                        func.name,
                        args.join(", ")
                    );
                    let _ = writeln!(body, "  store {cty} %result, ptr %rescs, align {cal}");
                    let _ = writeln!(body, "  %resraw = load {lty}, ptr %rescs, align {align}");
                    let _ = writeln!(body, "  store {lty} %resraw, ptr {ptr}, align {align}");
                }
                abi::ReturnAbi::Direct => {
                    let _ = writeln!(
                        body,
                        "  %result = call {lty} @{}({})",
                        func.name,
                        args.join(", ")
                    );
                    let _ = writeln!(body, "  store {lty} %result, ptr {ptr}, align {align}");
                }
            }
            if buffer.needs_pack() {
                buffer.transfer(&mut body, i, true);
            }
        } else {
            match params.next(module, ty, opts) {
                abi::ParamAbi::Indirect(prefix) => args.push(format!("{prefix} {ptr}")),
                abi::ParamAbi::Coerced(cty) => {
                    let cal = abi::coerced_align(cty, align);
                    let _ = writeln!(ir, "  %argcs{i} = alloca {cty}, align {cal}");
                    let _ = writeln!(body, "  store {cty} zeroinitializer, ptr %argcs{i}, align {cal}");
                    let _ = writeln!(body, "  %argraw{i} = load {lty}, ptr {ptr}, align {align}");
                    let _ = writeln!(body, "  store {lty} %argraw{i}, ptr %argcs{i}, align {align}");
                    let _ = writeln!(body, "  %arg{i} = load {cty}, ptr %argcs{i}, align {cal}");
                    args.push(format!("{cty} %arg{i}"));
                }
                abi::ParamAbi::StackSlice => {
                    args.push(format!("ptr byval(%slime.Slice) align 8 {ptr}"));
                }
                abi::ParamAbi::Direct => {
                    let _ = writeln!(body, "  %arg{i} = load {lty}, ptr {ptr}, align {align}");
                    args.push(format!("{lty} %arg{i}"));
                }
            }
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
enum PlanVal {
    Local(usize),
    Const(ConstValue),
}

pub(crate) struct VectorPlan {
    elem_ty: Type,
    result_local: usize,
    local_count: usize,
    first_op: &'static str,
}

impl VectorPlan {
    pub(crate) fn elem_bits(&self) -> u32 {
        match self.elem_ty {
            Type::F64 | Type::I64 | Type::U64 => 64,
            _ => 32,
        }
    }

    pub(crate) fn scalar_llvm_ty(&self) -> &'static str {
        match self.elem_ty {
            Type::F32 => "float",
            Type::F64 => "double",
            Type::I32 | Type::U32 => "i32",
            Type::I64 | Type::U64 => "i64",
            _ => unreachable!(),
        }
    }

    fn is_signed(&self) -> bool {
        matches!(self.elem_ty, Type::I32 | Type::I64)
    }

    fn render_const(&self, c: &ConstValue, lanes: u32) -> String {
        let sty = self.scalar_llvm_ty();
        let val = match c {
            ConstValue::F32(v) => fmt_f32(*v),
            ConstValue::F64(v) => fmt_f64(*v),
            ConstValue::I32(v) => v.to_string(),
            ConstValue::U32(v) => (*v as i32).to_string(),
            ConstValue::I64(v) => v.to_string(),
            ConstValue::U64(v) => (*v as i64).to_string(),
            _ => unreachable!(),
        };
        let parts = std::iter::repeat_n(format!("{sty} {val}"), lanes as usize)
            .collect::<Vec<_>>()
            .join(", ");
        format!("<{parts}>")
    }
}

/// Keep the Web adapter restricted to its original ordered binary contract.
pub fn simd_op(func: &Function, buffers: &[Buffer]) -> Option<&'static str> {
    plan_vector_internal(func, buffers, Target::Wasm32)
        .ok()
        .map(|plan| plan.first_op)
}

pub fn supports_native_simd(func: &Function, buffers: &[Buffer]) -> bool {
    plan_vector_internal(func, buffers, Target::Native).is_ok()
}

/// Returns the exact structured reason `func` cannot be vectorized on native CPU,
/// or `None` when it is eligible.
pub fn explain_native_simd_miss(func: &Function, buffers: &[Buffer]) -> Option<MissedOptReport> {
    plan_vector_internal(func, buffers, Target::Native)
        .err()
        .map(|b| *b)
}

/// Returns the exact structured reason `func` cannot be vectorized on Wasm32 SIMD128.
pub fn explain_wasm_simd_miss(func: &Function, buffers: &[Buffer]) -> Option<MissedOptReport> {
    plan_vector_internal(func, buffers, Target::Wasm32)
        .err()
        .map(|b| *b)
}

/// Map each MIR definition to a fresh SIMD SSA value. Preserve operand order
/// and intermediate rounding, including when a local is reassigned.
/// Reject the whole batch for any non-arithmetic statement or control flow.
// Retained as the crate-internal alias verified by `h10_public_api_surface.rs`.
#[allow(dead_code)]
pub(crate) fn vector_plan(
    func: &Function,
    buffers: &[Buffer],
    target: Target,
) -> Option<VectorPlan> {
    plan_vector_internal(func, buffers, target).ok()
}

#[derive(Clone)]
struct PlannedStep {
    index: usize,
    dst: usize,
    op: Option<BinOp>,
    lhs: PlanVal,
    rhs: Option<PlanVal>,
}

impl VectorPlan {
    fn render_lanes(&self, lanes: u32, steps: &[PlannedStep], decls: &mut BTreeSet<String>) -> (String, String, Option<String>) {
        let sty = self.scalar_llvm_ty();
        let vty = format!("<{lanes} x {sty}>");
        let ovf_vty = format!("<{lanes} x i1>");
        let bits = self.elem_bits();
        let sign_pfx = if self.is_signed() { "s" } else { "u" };
        let mut values: Vec<Option<String>> = vec![None; self.local_count];
        values[0] = Some("%x".to_owned());
        values[1] = Some("%y".to_owned());
        let mut body = String::new();
        let mut ovf_acc: Option<String> = None;
        for step in steps {
            let l_op = match &step.lhs {
                PlanVal::Local(id) => values[*id].clone().expect("lhs local assigned"),
                PlanVal::Const(c) => self.render_const(c, lanes),
            };
            let result = match step.op {
                None => l_op,
                Some(op) => {
                    let r_op = match step.rhs.as_ref().expect("binop rhs") {
                        PlanVal::Local(id) => values[*id].clone().expect("rhs local assigned"),
                        PlanVal::Const(c) => self.render_const(c, lanes),
                    };
                    let dst = format!("%lane{}", step.index);
                    match op {
                        BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv => {
                            let opcode = match op {
                                BinOp::FAdd => "fadd",
                                BinOp::FSub => "fsub",
                                BinOp::FMul => "fmul",
                                BinOp::FDiv => "fdiv",
                                _ => unreachable!(),
                            };
                            let _ = writeln!(body, "  {dst} = {opcode} {vty} {l_op}, {r_op}");
                        }
                        BinOp::WrapAdd | BinOp::WrapSub | BinOp::WrapMul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                            let opcode = match op {
                                BinOp::WrapAdd => "add",
                                BinOp::WrapSub => "sub",
                                BinOp::WrapMul => "mul",
                                BinOp::BitAnd => "and",
                                BinOp::BitOr => "or",
                                BinOp::BitXor => "xor",
                                _ => unreachable!(),
                            };
                            let _ = writeln!(body, "  {dst} = {opcode} {vty} {l_op}, {r_op}");
                        }
                        BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul => {
                            let stem = match op {
                                BinOp::CheckedAdd => "add",
                                BinOp::CheckedSub => "sub",
                                BinOp::CheckedMul => "mul",
                                _ => unreachable!(),
                            };
                            let intr = format!("llvm.{sign_pfx}{stem}.with.overflow.v{lanes}i{bits}");
                            decls.insert(format!(
                                "declare {{ {vty}, {ovf_vty} }} @{intr}({vty}, {vty})"
                            ));
                            let pair = format!("%ovfp{}", step.index);
                            let flag = format!("%ovff{}", step.index);
                            let _ = writeln!(body, "  {pair} = call {{ {vty}, {ovf_vty} }} @{intr}({vty} {l_op}, {vty} {r_op})");
                            let _ = writeln!(body, "  {dst} = extractvalue {{ {vty}, {ovf_vty} }} {pair}, 0");
                            let _ = writeln!(body, "  {flag} = extractvalue {{ {vty}, {ovf_vty} }} {pair}, 1");
                            ovf_acc = Some(match ovf_acc {
                                None => flag,
                                Some(prev) => {
                                    let merged = format!("%ovfa{}", step.index);
                                    let _ = writeln!(body, "  {merged} = or {ovf_vty} {prev}, {flag}");
                                    merged
                                }
                            });
                        }
                        _ => unreachable!(),
                    }
                    dst
                }
            };
            values[step.dst] = Some(result);
        }
        let ret = values[self.result_local].clone().expect("result local assigned");
        (body, ret, ovf_acc)
    }
}

/// We store PlannedSteps inside VectorPlan directly via `plan_steps` to avoid
/// duplicating validation or losing local destination indices.
pub(crate) struct FullVectorPlan {
    pub(crate) elem_ty: Type,
    steps: Vec<PlannedStep>,
    result_local: usize,
    local_count: usize,
    pub(crate) first_op: &'static str,
}

impl FullVectorPlan {
    pub(crate) fn elem_bits(&self) -> u32 {
        match self.elem_ty {
            Type::F64 | Type::I64 | Type::U64 => 64,
            _ => 32,
        }
    }

    pub(crate) fn elem_bytes(&self) -> u32 {
        self.elem_bits() / 8
    }

    pub(crate) fn scalar_llvm_ty(&self) -> &'static str {
        match self.elem_ty {
            Type::F32 => "float",
            Type::F64 => "double",
            Type::I32 | Type::U32 => "i32",
            Type::I64 | Type::U64 => "i64",
            _ => unreachable!(),
        }
    }

    fn as_vector_plan(&self) -> VectorPlan {
        VectorPlan {
            elem_ty: self.elem_ty.clone(),
            result_local: self.result_local,
            local_count: self.local_count,
            first_op: self.first_op,
        }
    }
}

fn plan_vector_internal(
    func: &Function,
    buffers: &[Buffer],
    target: Target,
) -> Result<VectorPlan, Box<MissedOptReport>> {
    plan_full_internal(func, buffers, target).map(|p| p.as_vector_plan())
}

pub(crate) fn vector_plan_full(
    func: &Function,
    buffers: &[Buffer],
    target: Target,
) -> Result<FullVectorPlan, Box<MissedOptReport>> {
    plan_full_internal(func, buffers, target)
}

fn is_native_simd_elem(ty: &Type) -> bool {
    matches!(
        ty,
        Type::F32 | Type::F64 | Type::I32 | Type::U32 | Type::I64 | Type::U64
    )
}

fn elem_byte_width(ty: &Type) -> u32 {
    match ty {
        Type::F64 | Type::I64 | Type::U64 => 8,
        _ => 4,
    }
}

fn plan_full_internal(
    func: &Function,
    buffers: &[Buffer],
    target: Target,
) -> Result<FullVectorPlan, Box<MissedOptReport>> {
    let stage = if target == Target::Native { "native-simd" } else { "wasm-simd128" };
    if func.is_fast_math {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::FastMathEnabled,
            "fast-math kernels are rejected by strict SIMD vectorization",
            "remove fast-math so IEEE-754 rounding and signed-zero semantics stay exact",
        )));
    }
    if func.param_count != 2 {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnsupportedParamCount { expected: "2", got: func.param_count },
            format!("expected 2 parameters for batch map ABI, got {}", func.param_count),
            "use native_cpu::emit_native_map_kernel for arbitrary 1..=N arity",
        )));
    }
    let elem_ty = func.ret_ty.clone();
    let valid_ty = if target == Target::Native {
        is_native_simd_elem(&elem_ty)
    } else {
        elem_ty == Type::F32
    };
    if !valid_ty {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnsupportedReturnType { ty: format!("{elem_ty:?}") },
            format!("unsupported return type {elem_ty:?}"),
            if target == Target::Native {
                "supported element types are f32, f64, i32, u32, i64, u64"
            } else {
                "Wasm SIMD128 batch maps require f32"
            },
        )));
    }
    for (idx, p) in func.param_locals().iter().enumerate() {
        if p.ty != elem_ty {
            return Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::UnsupportedParamType { index: idx, ty: format!("{:?}", p.ty) },
                format!("parameter {idx} has type {:?}, expected {elem_ty:?}", p.ty),
                "match all parameter types to the return element type",
            )));
        }
    }
    if buffers.len() != 3 {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::BufferCountMismatch { expected: 3, got: buffers.len() },
            format!("expected 3 buffer bindings (2 inputs + 1 output), got {}", buffers.len()),
            "supply contiguous input/input/output buffer descriptors",
        )));
    }
    let expected_stride = elem_byte_width(&elem_ty);
    for (idx, b) in buffers.iter().enumerate() {
        if b.stride == 0 {
            return Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::BroadcastUniformUnsupported { index: idx },
                format!("buffer {idx} is a broadcast uniform (stride 0)"),
                "pass contiguous array buffers rather than a broadcast uniform",
            )));
        }
        if b.stride != expected_stride || b.fields.len() != 1 || b.fields[0] != (0..expected_stride) {
            return Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::UnsupportedBufferLayout {
                    index: idx,
                    stride: b.stride,
                    expected_stride,
                },
                format!("buffer {idx} has stride {} (expected tightly packed {expected_stride})", b.stride),
                "pack elements contiguously without padding gaps",
            )));
        }
    }
    let [block] = func.blocks.as_slice() else {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::MultipleBasicBlocks { count: func.blocks.len() },
            format!("kernel has {} basic blocks (control flow prevents straight-line SIMD)", func.blocks.len()),
            "replace branches/loops inside the element kernel with straight-line arithmetic",
        )));
    };
    let mut inputs = vec![None::<u8>; func.locals.len()];
    inputs[0] = Some(1);
    inputs[1] = Some(2);
    let mut steps = Vec::new();
    let mut first_op = None;

    let read_val = |arg: &Operand, map: &[Option<u8>]| -> Result<(PlanVal, u8), Box<MissedOptReport>> {
        match arg {
            Operand::Move(p) | Operand::Copy(p) if p.projections.is_empty() => {
                let li = p.local.index();
                let mask = map.get(li).and_then(|v| *v).ok_or_else(|| {
                    Box::new(MissedOptReport::new(
                        &func.name,
                        stage,
                        MissedOptReason::NonArithmeticStatement {
                            index: 0,
                            detail: format!("read of uninitialized local %{li}"),
                        },
                        format!("reads local %{li} before arithmetic definition"),
                        "ensure every operand originates from parameters or finite constants",
                    ))
                })?;
                Ok((PlanVal::Local(li), mask))
            }
            Operand::Const(c) if target == Target::Native => {
                let matches_ty = matches!(
                    (&elem_ty, c),
                    (Type::F32, ConstValue::F32(v)) if v.is_finite()
                ) || matches!(
                    (&elem_ty, c),
                    (Type::F64, ConstValue::F64(v)) if v.is_finite()
                ) || matches!(
                    (&elem_ty, c),
                    (Type::I32, ConstValue::I32(_))
                        | (Type::U32, ConstValue::U32(_))
                        | (Type::I64, ConstValue::I64(_))
                        | (Type::U64, ConstValue::U64(_))
                );
                if matches_ty {
                    Ok((PlanVal::Const(c.clone()), 0))
                } else {
                    Err(Box::new(MissedOptReport::new(
                        &func.name,
                        stage,
                        MissedOptReason::NonFiniteConstant,
                        format!("constant {c:?} is non-finite or does not match {elem_ty:?}"),
                        "use finite constants matching the kernel element type",
                    )))
                }
            }
            other => Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::NonArithmeticStatement {
                    index: 0,
                    detail: format!("unsupported operand {other:?}"),
                },
                format!("unsupported operand {other:?} in vector kernel"),
                "use plain scalar parameters, locals, or finite constants",
            ))),
        }
    };

    for (index, stmt) in block.stmts.iter().enumerate() {
        match stmt {
            Statement::StorageLive { .. }
            | Statement::StorageDead { .. }
            | Statement::Nop { .. } => {}
            Statement::Assign { place, rvalue, .. }
                if place.projections.is_empty()
                    && func.locals.get(place.local.index()).is_some_and(|l| l.ty == elem_ty) =>
            {
                let dst = place.local.index();
                match rvalue {
                    Rvalue::Use(arg) => {
                        let (val, mask) = read_val(arg, &inputs)?;
                        inputs[dst] = Some(mask);
                        steps.push(PlannedStep { index, dst, op: None, lhs: val, rhs: None });
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } => {
                        let (lval, lmask) = read_val(lhs, &inputs)?;
                        let (rval, rmask) = read_val(rhs, &inputs)?;
                        if target == Target::Wasm32 && (first_op.is_some() || lmask != 1 || rmask != 2) {
                            return Err(Box::new(MissedOptReport::new(
                                &func.name,
                                stage,
                                MissedOptReason::UnsupportedOperator { op: format!("{op:?}") },
                                "Wasm SIMD128 batch adapter requires a single ordered (x op y) step",
                                "keep Wasm batch maps to a single binary op or target native CPU",
                            )));
                        }
                        let opcode = if elem_ty.is_float() {
                            match op {
                                BinOp::FAdd => "fadd",
                                BinOp::FSub => "fsub",
                                BinOp::FMul => "fmul",
                                BinOp::FDiv => "fdiv",
                                other => {
                                    return Err(Box::new(MissedOptReport::new(
                                        &func.name,
                                        stage,
                                        MissedOptReason::UnsupportedOperator { op: format!("{other:?}") },
                                        format!("unsupported floating-point op {other:?}"),
                                        "use +, -, *, or / (or native_cpu for fmin/fmax/fneg)",
                                    )));
                                }
                            }
                        } else {
                            match op {
                                BinOp::WrapAdd => "add",
                                BinOp::WrapSub => "sub",
                                BinOp::WrapMul => "mul",
                                BinOp::CheckedAdd => "sadd_ovf",
                                BinOp::CheckedSub => "ssub_ovf",
                                BinOp::CheckedMul => "smul_ovf",
                                BinOp::BitAnd => "and",
                                BinOp::BitOr => "or",
                                BinOp::BitXor => "xor",
                                other => {
                                    return Err(Box::new(MissedOptReport::new(
                                        &func.name,
                                        stage,
                                        MissedOptReason::UnsupportedOperator { op: format!("{other:?}") },
                                        format!("unsupported integer op {other:?} in batch SIMD map"),
                                        "vector integer maps support checked/wrapping +,-,* and bitwise &,|,^",
                                    )));
                                }
                            }
                        };
                        first_op.get_or_insert(opcode);
                        inputs[dst] = Some(lmask | rmask);
                        steps.push(PlannedStep {
                            index,
                            dst,
                            op: Some(*op),
                            lhs: lval,
                            rhs: Some(rval),
                        });
                    }
                    other => {
                        return Err(Box::new(MissedOptReport::new(
                            &func.name,
                            stage,
                            MissedOptReason::NonArithmeticStatement {
                                index,
                                detail: format!("{other:?}"),
                            },
                            format!("statement {index} performs non-vectorizable rvalue {other:?}"),
                            "remove calls, memory ops, and casts from the pointwise kernel",
                        )));
                    }
                }
            }
            other => {
                return Err(Box::new(MissedOptReport::new(
                    &func.name,
                    stage,
                    MissedOptReason::NonArithmeticStatement {
                        index,
                        detail: format!("{other:?}"),
                    },
                    format!("statement {index} is not a straight-line {elem_ty:?} arithmetic assignment"),
                    "remove calls, projections, traps, or mixed-type statements",
                )));
            }
        }
    }
    let Terminator::Return { value, .. } = &block.terminator else {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::NonReturnTerminator,
            "kernel block does not end with a plain return terminator",
            "remove branches, calls, and traps from the element kernel",
        )));
    };
    let (PlanVal::Local(result_local), mask) = read_val(value, &inputs)? else {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnusedInput { missing_mask: 3 },
            "kernel returns a constant without reading either input buffer",
            "use both input parameters or emit a scalar fill loop",
        )));
    };
    if mask != 3 {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnusedInput { missing_mask: (!mask) & 3 },
            format!("kernel does not depend on both storage inputs (used mask={mask:#b})"),
            "reference both input arrays (or use native_cpu::emit_native_map_kernel for 1-input maps)",
        )));
    }
    let first_op = first_op.ok_or_else(|| {
        Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::EmptyKernelBody,
            "kernel contains no arithmetic operations",
            "add at least one arithmetic operation to justify SIMD dispatch",
        ))
    })?;
    Ok(FullVectorPlan {
        elem_ty,
        steps,
        result_local,
        local_count: func.locals.len(),
        first_op,
    })
}

/// Use unaligned vector loads: chunk buffers are packed end to end, and
/// even a page-aligned start does not imply a vector-aligned second array.
pub(crate) fn append_simd(ir: &mut String, batch: &str, plan: &FullVectorPlan, target: Target) {
    let mut decls = BTreeSet::new();
    let (suffix, lanes) = ("_simd", 128 / plan.elem_bits());
    append_simd_variant(ir, batch, suffix, plan, target, lanes, "", &mut decls);
    for decl in decls {
        ir.push_str(&decl);
        ir.push('\n');
    }
}

/// Emits a width-specific native SIMD variant (`_simd_w256`, `_simd_w512`, etc.)
/// using unaligned vector loads, exact checked-overflow cold scalar replay, and
/// safe scalar tail processing for the remaining `count % lanes` elements.
pub(crate) fn append_simd_width_named(
    ir: &mut String,
    batch: &str,
    suffix: &str,
    width_bits: u32,
    plan: &FullVectorPlan,
    cold_true: &str,
    decls: &mut BTreeSet<String>,
) {
    let lanes = width_bits / plan.elem_bits();
    if lanes < 2 {
        return;
    }
    append_simd_variant(ir, batch, suffix, plan, Target::Native, lanes, cold_true, decls);
}

pub(crate) fn append_simd_width(
    ir: &mut String,
    batch: &str,
    width_bits: u32,
    plan: &FullVectorPlan,
    cold_true: &str,
    decls: &mut BTreeSet<String>,
) {
    let suffix = format!("_simd_w{width_bits}");
    append_simd_width_named(ir, batch, &suffix, width_bits, plan, cold_true, decls);
}

#[allow(clippy::too_many_arguments)]
fn append_simd_variant(
    ir: &mut String,
    batch: &str,
    suffix: &str,
    plan: &FullVectorPlan,
    target: Target,
    lanes: u32,
    cold_true: &str,
    decls: &mut BTreeSet<String>,
) {
    let sty = plan.scalar_llvm_ty();
    let vty = format!("<{lanes} x {sty}>");
    let elem_bytes = plan.elem_bytes();
    let vp = plan.as_vector_plan();
    let (body, value, ovf_acc) = vp.render_lanes(lanes, &plan.steps, decls);
    let mask = -(lanes as i32);
    let shift = lanes.trailing_zeros();
    let (result, guard, finish) = match target {
        Target::Wasm32 => ("void", String::new(), "ret void".to_owned()),
        Target::Native => (
            "i32",
            native_guard(lanes, elem_bytes),
            format!("%groups = lshr i32 %count, {shift}\n  ret i32 %groups"),
        ),
    };
    let (vector_entry, attrs) = if target == Target::Native {
        ("start", " #0")
    } else {
        ("entry", "")
    };
    if let Some(ovf_vec) = ovf_acc {
        let ovf_intr = format!("llvm.vector.reduce.or.v{lanes}i1");
        decls.insert(format!("declare i1 @{ovf_intr}(<{lanes} x i1>)"));
        let _ = writeln!(
            ir,
            r#"
define {result} @{batch}{suffix}(i32 %count, ptr %a, ptr %b, ptr %out) nounwind{attrs} {{
entry:
{guard}  %end = and i32 %count, {mask}
  %short = icmp eq i32 %end, 0
  br i1 %short, label %tail, label %vector
vector:
  %i = phi i32 [0, %{vector_entry}], [%next, %commit]
  %pa = getelementptr {sty}, ptr %a, i32 %i
  %pb = getelementptr {sty}, ptr %b, i32 %i
  %po = getelementptr {sty}, ptr %out, i32 %i
  %x = load {vty}, ptr %pa, align 1
  %y = load {vty}, ptr %pb, align 1
{body}  %any_ovf = call i1 @{ovf_intr}(<{lanes} x i1> {ovf_vec})
  br i1 %any_ovf, label %ovf_tail, label %commit{cold_true}
commit:
  store {vty} {value}, ptr %po, align 1
  %next = add i32 %i, {lanes}
  %more = icmp ult i32 %next, %end
  br i1 %more, label %vector, label %tail
ovf_tail:
  %ovf_rem = sub i32 %count, %i
  %ovf_a = getelementptr {sty}, ptr %a, i32 %i
  %ovf_b = getelementptr {sty}, ptr %b, i32 %i
  %ovf_o = getelementptr {sty}, ptr %out, i32 %i
  call void @{batch}(i32 %ovf_rem, ptr %ovf_a, ptr %ovf_b, ptr %ovf_o)
  %ovf_groups = lshr i32 %count, {shift}
  ret i32 %ovf_groups
tail:
  %remaining = sub i32 %count, %end
  %ta = getelementptr {sty}, ptr %a, i32 %end
  %tb = getelementptr {sty}, ptr %b, i32 %end
  %to = getelementptr {sty}, ptr %out, i32 %end
  call void @{batch}(i32 %remaining, ptr %ta, ptr %tb, ptr %to)
  {finish}
}}"#
        );
    } else {
        let _ = writeln!(
            ir,
            r#"
define {result} @{batch}{suffix}(i32 %count, ptr %a, ptr %b, ptr %out) nounwind{attrs} {{
entry:
{guard}  %end = and i32 %count, {mask}
  %short = icmp eq i32 %end, 0
  br i1 %short, label %tail, label %vector
vector:
  %i = phi i32 [0, %{vector_entry}], [%next, %vector]
  %pa = getelementptr {sty}, ptr %a, i32 %i
  %pb = getelementptr {sty}, ptr %b, i32 %i
  %po = getelementptr {sty}, ptr %out, i32 %i
  %x = load {vty}, ptr %pa, align 1
  %y = load {vty}, ptr %pb, align 1
{body}  store {vty} {value}, ptr %po, align 1
  %next = add i32 %i, {lanes}
  %more = icmp ult i32 %next, %end
  br i1 %more, label %vector, label %tail
tail:
  %remaining = sub i32 %count, %end
  %ta = getelementptr {sty}, ptr %a, i32 %end
  %tb = getelementptr {sty}, ptr %b, i32 %end
  %to = getelementptr {sty}, ptr %out, i32 %end
  call void @{batch}(i32 %remaining, ptr %ta, ptr %tb, ptr %to)
  {finish}
}}"#
        );
    }
}

/// The scalar ABI returns the number of elements, including counts below the lane width.
pub(crate) fn append_scalar_bytes(ir: &mut String, batch: &str, elem_bytes: u32) {
    let guard = native_guard(1, elem_bytes);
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
pub(crate) fn append_auto_target(ir: &mut String, batch: &str, simd_suffix: &str, lanes: u32) {
    let _ = writeln!(
        ir,
        r#"
define i32 @{batch}_auto(i32 %count, ptr %a, ptr %b, ptr %out) nounwind #0 {{
entry:
  %short = icmp ult i32 %count, {lanes}
  br i1 %short, label %scalar, label %simd
scalar:
  %elements = tail call i32 @{batch}_scalar(i32 %count, ptr %a, ptr %b, ptr %out) noinline
  ret i32 %elements
simd:
  %groups = call i32 @{batch}{simd_suffix}(i32 %count, ptr %a, ptr %b, ptr %out) noinline
  %ok = icmp ne i32 %groups, 0
  %processed = select i1 %ok, i32 %count, i32 0
  ret i32 %processed
}}"#
    );
}

// Signed GEP indices require a positive i32 count. Reject overlaps before
// the first write, including partial overlaps in either direction. The two
// read-only arrays may alias. Array capacity remains a C caller obligation.
pub(crate) fn native_guard(minimum: u32, elem_bytes: u32) -> String {
    let shift = elem_bytes.trailing_zeros();
    let align_mask = elem_bytes - 1;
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
  %low = and i64 %bits, {align_mask}
  %unaligned = icmp ne i64 %low, 0
  %length = zext i32 %count to i64
  %bytes = shl i64 %length, {shift}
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
