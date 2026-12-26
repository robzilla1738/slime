//! Project a straight-line, nontrapping predicate without running a callback
//! speculatively. Tables and handle-free columns share the same proof and
//! vector instructions, then pack the resulting masks independently.
use super::*;
use std::collections::HashMap;

const WIDTH: usize = 16;

pub(super) struct Predicate {
    ops: Vec<Op>,
    result: usize,
}

enum Op {
    Column(usize),
    Splat { value: String, literal_zero: bool },
    Arithmetic(&'static str, usize, usize),
    Comparison(&'static str, usize, usize),
    ColumnOrder { direct: usize, original: usize },
}

impl Predicate {
    pub(super) fn project<'a>(
        cb: &Function,
        column_types: impl Iterator<Item = &'a str>,
        args: impl ExactSizeIterator<Item = &'a str>,
    ) -> Option<Self> {
        let [block] = cb.blocks.as_slice() else {
            return None;
        };
        let Terminator::Return { value, .. } = &block.terminator else {
            return None;
        };
        if cb.is_fast_math {
            return None;
        }
        let (param, captures) = cb.param_locals().split_first()?;
        if captures.len() != args.len() {
            return None;
        }
        let mut ops = Vec::new();
        let mut values = HashMap::new();
        for (i, ty) in column_types.enumerate() {
            if ty == "float" {
                values.insert(Place::local(param.id).deref().field(i as u32), ops.len());
                ops.push(Op::Column(i));
            }
        }
        for (capture, arg) in captures.iter().zip(args) {
            if capture.ty != Type::F32 {
                return None;
            }
            values.insert(Place::local(capture.id), ops.len());
            ops.push(Op::Splat {
                value: arg.to_owned(),
                literal_zero: false,
            });
        }

        let valid = |p: &Place| match p.projections.as_slice() {
            [] => p.local != param.id,
            [Projection::Deref, Projection::Field(_)] => p.local == param.id,
            _ => false,
        };

        // Every assignment gets a fresh value. A copy made before a field
        // update must continue to refer to the old contents of that field.
        for stmt in &block.stmts {
            let (place, rvalue) = match stmt {
                Statement::Assign { place, rvalue, .. } => (place, rvalue),
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => continue,
                _ => return None,
            };
            if !valid(place) {
                return None;
            }
            let mut operand = |v: &Operand| match v {
                Operand::Const(c @ ConstValue::F32(x)) => {
                    ops.push(Op::Splat {
                        value: format!("float {}", llvm_const(c)),
                        literal_zero: *x == 0.0,
                    });
                    Some(ops.len() - 1)
                }
                Operand::Copy(p) | Operand::Move(p) => values.get(p).copied(),
                _ => None,
            };
            let id = match rvalue {
                Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) if !valid(p) => return None,
                Rvalue::Use(v) => operand(v),
                Rvalue::BinaryOp { op, lhs, rhs } => {
                    for v in [lhs, rhs] {
                        if matches!(v, Operand::Copy(p) | Operand::Move(p) if !valid(p)) {
                            return None;
                        }
                    }
                    if matches!(
                        op,
                        BinOp::VecScale | BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul
                    ) {
                        // Only unobserved vector updates may be discarded.
                        values.remove(place);
                        continue;
                    }
                    let a = operand(lhs)?;
                    let b = operand(rhs)?;
                    // Eq and Ne are overloaded. A prior comparison produces a
                    // mask, never a float vector, even after copies through locals.
                    if [a, b].iter().any(|&i| matches!(ops[i], Op::Comparison(..))) {
                        return None;
                    }
                    ops.push(match op {
                        BinOp::FAdd => Op::Arithmetic("fadd", a, b),
                        BinOp::FSub => Op::Arithmetic("fsub", a, b),
                        BinOp::FMul => Op::Arithmetic("fmul", a, b),
                        BinOp::Eq => Op::Comparison("fcmp oeq", a, b),
                        BinOp::Ne => Op::Comparison("fcmp une", a, b),
                        BinOp::Lt => Op::Comparison("fcmp olt", a, b),
                        BinOp::Le => Op::Comparison("fcmp ole", a, b),
                        BinOp::Gt => Op::Comparison("fcmp ogt", a, b),
                        BinOp::Ge => Op::Comparison("fcmp oge", a, b),
                        _ => return None,
                    });
                    Some(ops.len() - 1)
                }
                _ => return None,
            };
            if let Some(id) = id {
                values.insert(place.clone(), id);
            } else {
                values.remove(place);
            }
        }
        let (Operand::Copy(p) | Operand::Move(p)) = value else {
            return None;
        };
        let result = *values.get(p)?;
        if !matches!(&ops[result], Op::Comparison(..)) {
            return None;
        }
        Some(Self { ops, result })
    }

    /// Compare x and y directly when the sign of x - y determines survival.
    /// Ordered strict comparisons also reject NaNs and equal infinities.
    /// With either operand at least 2^-102 in magnitude, the gap to either
    /// neighbor is at least 2^-126, so even flush-to-zero preserves the sign.
    /// Keep the original arithmetic for actual row updates and dynamic bounds.
    pub(super) fn specialize_column_order(&mut self, out: &mut String, pending: &mut Vec<String>) {
        let Op::Comparison(op @ ("fcmp ogt" | "fcmp olt"), left, right) = self.ops[self.result]
        else {
            return;
        };
        let (x, y) = match (&self.ops[left], &self.ops[right]) {
            (
                Op::Arithmetic("fsub", x, y),
                Op::Splat {
                    literal_zero: true, ..
                },
            ) => (*x, *y),
            (
                Op::Splat {
                    literal_zero: true, ..
                },
                Op::Arithmetic("fsub", x, y),
            ) => (*y, *x),
            _ => return,
        };
        let ((Op::Splat { value, .. }, _) | (_, Op::Splat { value, .. })) =
            (&self.ops[x], &self.ops[y])
        else {
            return;
        };
        const DECL: &str = "declare i1 @llvm.is.constant.i1(i1)\n";
        if !pending.iter().any(|item| item == DECL) {
            pending.push(DECL.to_owned());
        }
        let min_gap_bound = (f32::MIN_POSITIVE * (1 << f32::MANTISSA_DIGITS) as f32).to_bits();
        let _ = writeln!(
            out,
            "  %order_bits = bitcast {value} to i32
  %order_abs = and i32 %order_bits, 2147483647
  %order_safe = icmp uge i32 %order_abs, {min_gap_bound}
  %order_known = call i1 @llvm.is.constant.i1(i1 %order_safe)
  %order_direct = and i1 %order_known, %order_safe"
        );
        let direct = self.ops.len();
        self.ops.push(Op::Comparison(op, x, y));
        self.ops.push(Op::ColumnOrder {
            direct,
            original: self.result,
        });
        self.result = self.ops.len() - 1;
    }

    /// Emit the same ordered floating-point operations into either an existing
    /// function or a standalone helper with its own SSA namespace.
    pub(super) fn vector<const LANES: usize>(
        &self,
        index: &str,
        column: impl Fn(usize) -> (String, String),
        mut emit: impl FnMut(std::fmt::Arguments<'_>) -> String,
    ) -> String {
        let mut names = Vec::with_capacity(self.ops.len());
        for op in &self.ops {
            let name = match op {
                Op::Column(i) => {
                    let (base, tag) = column(*i);
                    let ptr = emit(format_args!(
                        "getelementptr inbounds float, ptr {base}, {index}"
                    ));
                    emit(format_args!(
                        "load <{LANES} x float>, ptr {ptr}, align 4{tag}"
                    ))
                }
                Op::Splat { value, .. } => {
                    let first = emit(format_args!(
                        "insertelement <{LANES} x float> poison, {value}, i32 0"
                    ));
                    emit(format_args!("shufflevector <{LANES} x float> {first}, <{LANES} x float> poison, <{LANES} x i32> zeroinitializer"))
                }
                Op::Arithmetic(op, a, b) | Op::Comparison(op, a, b) => emit(format_args!(
                    "{op} <{LANES} x float> {}, {}",
                    names[*a], names[*b]
                )),
                Op::ColumnOrder { direct, original } => emit(format_args!(
                    "select i1 %order_direct, <{LANES} x i1> {}, <{LANES} x i1> {}",
                    names[*direct], names[*original]
                )),
            };
            names.push(name);
        }
        names.swap_remove(self.result)
    }

    pub(super) fn mask<const LANES: usize>(
        &self,
        em: &mut FnEmitter<'_>,
        row: &RowLayout<'_>,
        idx: &str,
    ) -> String {
        let index = row_index(em, idx);
        let result = self.vector::<LANES>(
            &index,
            |i| (row.col_ptrs[i].clone(), row.col_tbaa[i].clone()),
            |rhs| {
                let name = em.next_tmp();
                let _ = writeln!(em.out, "  {name} = {rhs}");
                name
            },
        );
        let bits = em.next_tmp();
        let _ = writeln!(
            em.out,
            "  {bits} = bitcast <{LANES} x i1> {result} to i{LANES}"
        );
        bits
    }
}

pub(super) fn scan(
    em: &mut FnEmitter<'_>,
    row: &RowLayout<'_>,
    predicate: &Predicate,
    len: &str,
    start: &str,
) -> (String, String) {
    let header = em.next_lbl("prefix_check");
    let batch = em.next_lbl("prefix_batch");
    let resume = em.next_lbl("prefix_resume");
    let idx = em.next_tmp();
    let next = em.next_tmp();
    let remaining = em.next_tmp();
    let full = em.next_tmp();
    let _ = writeln!(em.out, "  br label %{header}");
    let _ = writeln!(em.out, "{header}:");
    let _ = writeln!(
        em.out,
        "  {idx} = phi i32 [ 1, %{start} ], [ {next}, %{batch} ]"
    );
    // Row zero was rejected. Leave a scalar tail whenever len > 1 so the
    // caller can still use its original len > 1 check. Advancing cannot wrap.
    let _ = writeln!(em.out, "  {remaining} = sub nuw i32 {len}, {idx}");
    let _ = writeln!(em.out, "  {full} = icmp ugt i32 {remaining}, {WIDTH}");
    let _ = writeln!(em.out, "  br i1 {full}, label %{batch}, label %{resume}");
    let _ = writeln!(em.out, "{batch}:");
    let bits = predicate.mask::<WIDTH>(em, row, &idx);
    let any = em.next_tmp();
    let _ = writeln!(em.out, "  {any} = icmp ne i{WIDTH} {bits}, 0");
    let _ = writeln!(em.out, "  {next} = add nuw i32 {idx}, {WIDTH}");
    let _ = writeln!(em.out, "  br i1 {any}, label %{resume}, label %{header}");
    let _ = writeln!(em.out, "{resume}:");
    (idx, resume)
}
