use super::super::*;

impl<'a> FnEmitter<'a> {
    pub(crate) fn emit_ovf_binop(
        &mut self,
        intrinsic: &str,
        lty: &str,
        l: &str,
        r: &str,
        kind: TrapOperandKind,
        signed: bool,
    ) -> String {
        let pair = self.next_tmp();
        let val = self.next_tmp();
        let ovf = self.next_tmp();
        let bad = self.next_lbl("ovf");
        let ok = self.next_lbl("ok");
        let _ = writeln!(
            self.out,
            "  {} = call {{ {}, i1 }} @{}({} {}, {} {})",
            pair, lty, intrinsic, lty, l, lty, r
        );
        let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 0", val, lty, pair);
        let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 1", ovf, lty, pair);
        let _ = writeln!(
            self.out,
            "  br i1 {}, label %{}, label %{}{}",
            ovf, bad, ok, self.tbaa.cold_trap_true()
        );
        let _ = writeln!(self.out, "{}:", bad);
        if self.opts.trap_mode == TrapMode::TrapSite {
            let v0 = self.as_i64_operand(l, lty, signed);
            let v1 = self.as_i64_operand(r, lty, signed);
            self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, &v1, "", "");
        } else {
            self.emit_trap(TrapCode::IntegerOverflow);
        }
        let _ = writeln!(self.out, "{}:", ok);
        val
    }

    fn emit_canon_nan(&mut self, lty: &str, is_f32: bool, val: &str) -> String {
        let bits = self.next_tmp();
        let abs_bits = self.next_tmp();
        let is_nan = self.next_tmp();
        let canon_bits = self.next_tmp();
        let canon = self.next_tmp();
        let (ity, abs_mask, inf_bits, canon_val) = if is_f32 {
            ("i32", "2147483647", "2139095040", "2143289344")
        } else {
            ("i64", "9223372036854775807", "9218868437227405312", "9221120237041090560")
        };
        let _ = writeln!(self.out, "  {bits} = bitcast {lty} {val} to {ity}");
        let _ = writeln!(self.out, "  {abs_bits} = and {ity} {bits}, {abs_mask}");
        let _ = writeln!(self.out, "  {is_nan} = icmp ugt {ity} {abs_bits}, {inf_bits}");
        let _ = writeln!(self.out, "  {canon_bits} = select i1 {is_nan}, {ity} {canon_val}, {ity} {bits}");
        let _ = writeln!(self.out, "  {canon} = bitcast {ity} {canon_bits} to {lty}");
        canon
    }

    pub(crate) fn fp_flags(&self) -> &'static str {
        if self.f.is_fast_math { " fast" } else { "" }
    }

    pub(crate) fn emit_binop(&mut self, op: BinOp, lt: &Type, l: &str, r: &str) -> Result<String, CodegenError> {
        let lty = llvm_type(self.m, lt);
        let signed = lt.is_signed_int();
        let out = self.next_tmp();
        Ok(match op {
            BinOp::CheckedAdd => {
                let intr = format!("llvm.{}add.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let kind = match (signed, lty.as_str()) {
                    (true, "i32") => TrapOperandKind::AddI32,
                    (true, _) => TrapOperandKind::AddI64,
                    (false, "i32") => TrapOperandKind::AddU32,
                    (false, _) => TrapOperandKind::AddU64,
                };
                return Ok(self.emit_ovf_binop(&intr, &lty, l, r, kind, signed));
            }
            BinOp::CheckedSub => {
                let intr = format!("llvm.{}sub.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let kind = match (signed, lty.as_str()) {
                    (true, "i32") => TrapOperandKind::SubI32,
                    (true, _) => TrapOperandKind::SubI64,
                    (false, "i32") => TrapOperandKind::SubU32,
                    (false, _) => TrapOperandKind::SubU64,
                };
                return Ok(self.emit_ovf_binop(&intr, &lty, l, r, kind, signed));
            }
            BinOp::CheckedMul => {
                let intr = format!("llvm.{}mul.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let kind = match (signed, lty.as_str()) {
                    (true, "i32") => TrapOperandKind::MulI32,
                    (true, _) => TrapOperandKind::MulI64,
                    (false, "i32") => TrapOperandKind::MulU32,
                    (false, _) => TrapOperandKind::MulU64,
                };
                return Ok(self.emit_ovf_binop(&intr, &lty, l, r, kind, signed));
            }
            BinOp::CheckedDiv | BinOp::CheckedRem => {
                let is_z = self.next_tmp();
                let bad_z = self.next_lbl("div0");
                let nz = self.next_lbl("div_nz");
                let _ = writeln!(self.out, "  {} = icmp eq {} {}, 0", is_z, lty, r);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", is_z, bad_z, nz, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad_z);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let kind = match (op, signed, lty.as_str()) {
                        (BinOp::CheckedDiv, true, "i32") => TrapOperandKind::DivByZeroI32,
                        (BinOp::CheckedDiv, true, _) => TrapOperandKind::DivByZeroI64,
                        (BinOp::CheckedDiv, false, "i32") => TrapOperandKind::DivByZeroU32,
                        (BinOp::CheckedDiv, false, _) => TrapOperandKind::DivByZeroU64,
                        (BinOp::CheckedRem, true, "i32") => TrapOperandKind::RemByZeroI32,
                        (BinOp::CheckedRem, true, _) => TrapOperandKind::RemByZeroI64,
                        (BinOp::CheckedRem, false, "i32") => TrapOperandKind::RemByZeroU32,
                        (_, false, _) => TrapOperandKind::RemByZeroU64,
                        _ => unreachable!(),
                    };
                    let v0 = self.as_i64_operand(l, &lty, signed);
                    self.emit_trap_ops(TrapCode::DivideByZero, kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::DivideByZero);
                }
                let _ = writeln!(self.out, "{}:", nz);
                if signed {
                    let min_v = if *lt == Type::I32 {
                        "-2147483648"
                    } else {
                        "-9223372036854775808"
                    };
                    let is_min = self.next_tmp();
                    let is_m1 = self.next_tmp();
                    let ovf = self.next_tmp();
                    let bad_o = self.next_lbl("div_ovf");
                    let ok = self.next_lbl("div_ok");
                    let _ = writeln!(self.out, "  {} = icmp eq {} {}, {}", is_min, lty, l, min_v);
                    let _ = writeln!(self.out, "  {} = icmp eq {} {}, -1", is_m1, lty, r);
                    let _ = writeln!(self.out, "  {} = and i1 {}, {}", ovf, is_min, is_m1);
                    let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", ovf, bad_o, ok, self.tbaa.cold_trap_true());
                    let _ = writeln!(self.out, "{}:", bad_o);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let kind = match (op, lty.as_str()) {
                            (BinOp::CheckedDiv, "i32") => TrapOperandKind::DivOverflowI32,
                            (BinOp::CheckedDiv, _) => TrapOperandKind::DivOverflowI64,
                            (BinOp::CheckedRem, "i32") => TrapOperandKind::RemOverflowI32,
                            (_, _) => TrapOperandKind::RemOverflowI64,
                        };
                        let v0 = self.as_i64_operand(l, &lty, true);
                        let v1 = self.as_i64_operand(r, &lty, true);
                        self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, &v1, "", "");
                    } else {
                        self.emit_trap(TrapCode::IntegerOverflow);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                }
                let insn = match (op, signed) {
                    (BinOp::CheckedDiv, true) => "sdiv",
                    (BinOp::CheckedDiv, false) => "udiv",
                    (BinOp::CheckedRem, true) => "srem",
                    (BinOp::CheckedRem, false) => "urem",
                    _ => unreachable!(),
                };
                let _ = writeln!(self.out, "  {} = {} {} {}, {}", out, insn, lty, l, r);
                out
            }
            BinOp::WrapAdd => {
                let _ = writeln!(self.out, "  {} = add {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::WrapSub => {
                let _ = writeln!(self.out, "  {} = sub {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::WrapMul => {
                let _ = writeln!(self.out, "  {} = mul {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::SatAdd => {
                let intr = format!("llvm.{}add.sat.{}", if signed { "s" } else { "u" }, lty);
                let _ = writeln!(self.out, "  {} = call {} @{}({} {}, {} {})", out, lty, intr, lty, l, lty, r);
                out
            }
            BinOp::SatSub => {
                let intr = format!("llvm.{}sub.sat.{}", if signed { "s" } else { "u" }, lty);
                let _ = writeln!(self.out, "  {} = call {} @{}({} {}, {} {})", out, lty, intr, lty, l, lty, r);
                out
            }
            BinOp::SatMul => {
                let intr = format!("llvm.{}mul.with.overflow.{}", if signed { "s" } else { "u" }, lty);
                let pair = self.next_tmp();
                let val = self.next_tmp();
                let ovf = self.next_tmp();
                let _ = writeln!(self.out, "  {} = call {{ {}, i1 }} @{}({} {}, {} {})", pair, lty, intr, lty, l, lty, r);
                let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 0", val, lty, pair);
                let _ = writeln!(self.out, "  {} = extractvalue {{ {}, i1 }} {}, 1", ovf, lty, pair);
                if signed {
                    let max_v = if *lt == Type::I32 { "2147483647" } else { "9223372036854775807" };
                    let min_v = if *lt == Type::I32 { "-2147483648" } else { "-9223372036854775808" };
                    let xr = self.next_tmp();
                    let neg = self.next_tmp();
                    let sat = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = xor {} {}, {}", xr, lty, l, r);
                    let _ = writeln!(self.out, "  {} = icmp slt {} {}, 0", neg, lty, xr);
                    let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", sat, neg, lty, min_v, lty, max_v);
                    let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", out, ovf, lty, sat, lty, val);
                } else {
                    let _ = writeln!(self.out, "  {} = select i1 {}, {} -1, {} {}", out, ovf, lty, lty, val);
                }
                out
            }
            BinOp::BitAnd => {
                let _ = writeln!(self.out, "  {} = and {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::BitOr => {
                let _ = writeln!(self.out, "  {} = or {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::BitXor => {
                let _ = writeln!(self.out, "  {} = xor {} {}, {}", out, lty, l, r);
                out
            }
            BinOp::Shl | BinOp::Shr => {
                let width = lt.int_bit_width().unwrap_or(32);
                let bad_c = self.next_tmp();
                let bad = self.next_lbl("sh_bad");
                let ok = self.next_lbl("sh_ok");
                let _ = writeln!(self.out, "  {} = icmp uge i32 {}, {}", bad_c, r, width);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", bad_c, bad, ok, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let kind = if op == BinOp::Shl {
                        TrapOperandKind::ShlOverflow
                    } else {
                        TrapOperandKind::ShrOverflow
                    };
                    let v0 = self.as_i64_operand(r, "i32", false);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, &width.to_string(), "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let sh_amt = if *lt == Type::I64 || *lt == Type::U64 {
                    let t = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = zext i32 {} to i64", t, r);
                    t
                } else {
                    r.to_string()
                };
                let insn = match (op, signed) {
                    (BinOp::Shl, _) => "shl",
                    (BinOp::Shr, true) => "ashr",
                    (BinOp::Shr, false) => "lshr",
                    _ => unreachable!(),
                };
                let _ = writeln!(self.out, "  {} = {} {} {}, {}", out, insn, lty, l, sh_amt);
                out
            }
            BinOp::FAdd => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fadd{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FSub => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fsub{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FMul => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fmul{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FDiv => {
                let ff = self.fp_flags();
                let _ = writeln!(self.out, "  {} = fdiv{} {} {}, {}", out, ff, lty, l, r);
                out
            }
            BinOp::FAtan2 => {
                let ff = self.fp_flags();
                let symbol = math_symbol(self.opts.target, "atan2", *lt == Type::F32);
                let _ = writeln!(self.out, "  {out} = call{ff} {lty} @{symbol}({lty} {l}, {lty} {r})");
                out
            }
            BinOp::FPow => {
                let ff = self.fp_flags();
                let symbol = math_symbol(self.opts.target, "pow", *lt == Type::F32);
                let _ = writeln!(
                    self.out,
                    "  {out} = call{ff} {lty} @{symbol}({lty} {l}, {lty} {r})"
                );
                out
            }
            BinOp::FRem => {
                let ff = self.fp_flags();
                let symbol = math_symbol(self.opts.target, "fmod", *lt == Type::F32);
                let _ = writeln!(
                    self.out,
                    "  {out} = call{ff} {lty} @{symbol}({lty} {l}, {lty} {r})"
                );
                out
            }
            BinOp::FMin | BinOp::FMax => {
                let pred = if op == BinOp::FMin { "olt" } else { "ogt" };
                let (ity, canon_val) = if *lt == Type::F32 {
                    ("i32", "2143289344")
                } else {
                    ("i64", "9221120237041090560")
                };
                let tie_op = if op == BinOp::FMin { "or" } else { "and" };
                let a_nan = self.next_tmp();
                let b_nan = self.next_tmp();
                let both_nan = self.next_tmp();
                let cmp = self.next_tmp();
                let eq_v = self.next_tmp();
                let li = self.next_tmp();
                let ri = self.next_tmp();
                let ti = self.next_tmp();
                let tf = self.next_tmp();
                let cf = self.next_tmp();
                let s1 = self.next_tmp();
                let s_eq = self.next_tmp();
                let s2 = self.next_tmp();
                let s3 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = fcmp uno {} {}, {}", a_nan, lty, l, l);
                let _ = writeln!(self.out, "  {} = fcmp uno {} {}, {}", b_nan, lty, r, r);
                let _ = writeln!(self.out, "  {} = and i1 {}, {}", both_nan, a_nan, b_nan);
                let _ = writeln!(self.out, "  {} = fcmp {} {} {}, {}", cmp, pred, lty, l, r);
                let _ = writeln!(self.out, "  {} = fcmp oeq {} {}, {}", eq_v, lty, l, r);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", li, lty, l, ity);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", ri, lty, r, ity);
                let _ = writeln!(self.out, "  {} = {} {} {}, {}", ti, tie_op, ity, li, ri);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", tf, ity, ti, lty);
                let _ = writeln!(self.out, "  {} = bitcast {} {} to {}", cf, ity, canon_val, lty);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s1, cmp, lty, l, lty, r);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s_eq, eq_v, lty, tf, lty, s1);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s2, a_nan, lty, r, lty, s_eq);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", s3, b_nan, lty, l, lty, s2);
                let _ = writeln!(self.out, "  {} = select i1 {}, {} {}, {} {}", out, both_nan, lty, cf, lty, s3);
                out
            }
            BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecDiv => {
                let n = lt.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let fop = match op {
                    BinOp::VecAdd => "fadd",
                    BinOp::VecSub => "fsub",
                    BinOp::VecMul => "fmul",
                    BinOp::VecDiv => "fdiv",
                    _ => unreachable!(),
                };
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.next_tmp();
                    let b = self.next_tmp();
                    let c = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", a, lty, l, i);
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", b, lty, r, i);
                    let _ = writeln!(self.out, "  {} = {}{} float {}, {}", c, fop, self.fp_flags(), a, b);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, c, i);
                    acc = next;
                }
                acc
            }
            BinOp::VecScale => {
                let n = lt.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.next_tmp();
                    let c = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", a, lty, l, i);
                    let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", c, self.fp_flags(), a, r);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, c, i);
                    acc = next;
                }
                acc
            }
            BinOp::VecDot => {
                let n = lt.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut sum = String::new();
                for i in 0..n {
                    let a = self.next_tmp();
                    let b = self.next_tmp();
                    let p = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", a, lty, l, i);
                    let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", b, lty, r, i);
                    let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p, self.fp_flags(), a, b);
                    if i == 0 {
                        sum = p;
                    } else {
                        let ns = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, p);
                        sum = ns;
                    }
                }
                sum
            }
            BinOp::VecCross => {
                let a = [self.ext_f32(&lty, l, 0), self.ext_f32(&lty, l, 1), self.ext_f32(&lty, l, 2)];
                let b = [self.ext_f32(&lty, r, 0), self.ext_f32(&lty, r, 1), self.ext_f32(&lty, r, 2)];
                let c0 = self.fsub_mul(&a[1], &b[2], &a[2], &b[1]);
                let c1 = self.fsub_mul(&a[2], &b[0], &a[0], &b[2]);
                let c2 = self.fsub_mul(&a[0], &b[1], &a[1], &b[0]);
                let v0 = self.next_tmp();
                let v1 = self.next_tmp();
                let v2 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = insertvalue [3 x float] undef, float {}, 0", v0, c0);
                let _ = writeln!(self.out, "  {} = insertvalue [3 x float] {}, float {}, 1", v1, v0, c1);
                let _ = writeln!(self.out, "  {} = insertvalue [3 x float] {}, float {}, 2", v2, v1, c2);
                v2
            }
            BinOp::MatVecMul => {
                let mut acc = "undef".to_string();
                for row in 0..4 {
                    let mut sum = String::new();
                    for col in 0..4 {
                        let mv = self.ext_f32("[16 x float]", l, col * 4 + row);
                        let vv = self.ext_f32("[4 x float]", r, col);
                        let p = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p, self.fp_flags(), mv, vv);
                        if col == 0 {
                            sum = p;
                        } else {
                            let ns = self.next_tmp();
                            let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, p);
                            sum = ns;
                        }
                    }
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = insertvalue [4 x float] {}, float {}, {}", next, acc, sum, row);
                    acc = next;
                }
                acc
            }
            BinOp::MatMul => {
                let mut acc = "undef".to_string();
                for col in 0..4 {
                    for row in 0..4 {
                        let mut sum = String::new();
                        for k in 0..4 {
                            let av = self.ext_f32("[16 x float]", l, k * 4 + row);
                            let bv = self.ext_f32("[16 x float]", r, col * 4 + k);
                            let p = self.next_tmp();
                            let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p, self.fp_flags(), av, bv);
                            if k == 0 {
                                sum = p;
                            } else {
                                let ns = self.next_tmp();
                                let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, p);
                                sum = ns;
                            }
                        }
                        let next = self.next_tmp();
                        let _ = writeln!(
                            self.out,
                            "  {} = insertvalue [16 x float] {}, float {}, {}",
                            next,
                            acc,
                            sum,
                            col * 4 + row
                        );
                        acc = next;
                    }
                }
                acc
            }
            BinOp::Eq | BinOp::Ne => {
                if *lt == Type::Unit {
                    return Ok(if op == BinOp::Eq { "true" } else { "false" }.into());
                }
                if lt.is_float() {
                    let p = if op == BinOp::Eq { "oeq" } else { "une" };
                    let _ = writeln!(self.out, "  {} = fcmp {} {} {}, {}", out, p, lty, l, r);
                    return Ok(out);
                }
                if let Some(n) = lt.vec_len() {
                    let mut acc = if op == BinOp::Eq { "true" } else { "false" }.to_string();
                    for i in 0..n {
                        let a = self.ext_f32(&lty, l, i);
                        let b = self.ext_f32(&lty, r, i);
                        let c = self.next_tmp();
                        let nacc = self.next_tmp();
                        let p = if op == BinOp::Eq { "oeq" } else { "une" };
                        let _ = writeln!(self.out, "  {} = fcmp {} float {}, {}", c, p, a, b);
                        let comb = if op == BinOp::Eq { "and" } else { "or" };
                        let _ = writeln!(self.out, "  {} = {} i1 {}, {}", nacc, comb, acc, c);
                        acc = nacc;
                    }
                    return Ok(acc);
                }
                if matches!(lt, Type::Handle(_)) {
                    let mut acc = if op == BinOp::Eq { "true" } else { "false" }.to_string();
                    for i in 0..3 {
                        let a = self.next_tmp();
                        let b = self.next_tmp();
                        let c = self.next_tmp();
                        let nacc = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = extractvalue %slime.Handle {}, {}", a, l, i);
                        let _ = writeln!(self.out, "  {} = extractvalue %slime.Handle {}, {}", b, r, i);
                        let p = if op == BinOp::Eq { "eq" } else { "ne" };
                        let _ = writeln!(self.out, "  {} = icmp {} i32 {}, {}", c, p, a, b);
                        let comb = if op == BinOp::Eq { "and" } else { "or" };
                        let _ = writeln!(self.out, "  {} = {} i1 {}, {}", nacc, comb, acc, c);
                        acc = nacc;
                    }
                    return Ok(acc);
                }
                let p = if op == BinOp::Eq { "eq" } else { "ne" };
                let _ = writeln!(self.out, "  {} = icmp {} {} {}, {}", out, p, lty, l, r);
                out
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if lt.is_float() {
                    let p = match op {
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        BinOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(self.out, "  {} = fcmp {} {} {}, {}", out, p, lty, l, r);
                } else {
                    let p = match (op, signed) {
                        (BinOp::Lt, true) => "slt",
                        (BinOp::Lt, false) => "ult",
                        (BinOp::Le, true) => "sle",
                        (BinOp::Le, false) => "ule",
                        (BinOp::Gt, true) => "sgt",
                        (BinOp::Gt, false) => "ugt",
                        (BinOp::Ge, true) => "sge",
                        (BinOp::Ge, false) => "uge",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(self.out, "  {} = icmp {} {} {}, {}", out, p, lty, l, r);
                }
                out
            }
            BinOp::And => {
                let _ = writeln!(self.out, "  {} = and i1 {}, {}", out, l, r);
                out
            }
            BinOp::Or => {
                let _ = writeln!(self.out, "  {} = or i1 {}, {}", out, l, r);
                out
            }
        })
    }

    pub(crate) fn ext_f32(&mut self, lty: &str, vec: &str, idx: usize) -> String {
        let t = self.next_tmp();
        let _ = writeln!(self.out, "  {} = extractvalue {} {}, {}", t, lty, vec, idx);
        t
    }

    pub(crate) fn fsub_mul(&mut self, a: &str, b: &str, c: &str, d: &str) -> String {
        let p1 = self.next_tmp();
        let p2 = self.next_tmp();
        let r = self.next_tmp();
        let ff = self.fp_flags();
        let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p1, ff, a, b);
        let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", p2, ff, c, d);
        let _ = writeln!(self.out, "  {} = fsub{} float {}, {}", r, ff, p1, p2);
        r
    }

    pub(crate) fn emit_unop(&mut self, op: UnOp, t: &Type, v: &str) -> Result<String, CodegenError> {
        let lty = llvm_type(self.m, t);
        let out = self.next_tmp();
        Ok(match op {
            UnOp::CheckedNeg => {
                let min_v = if *t == Type::I32 {
                    "-2147483648"
                } else {
                    "-9223372036854775808"
                };
                let is_min = self.next_tmp();
                let bad = self.next_lbl("neg_ovf");
                let ok = self.next_lbl("neg_ok");
                let _ = writeln!(self.out, "  {} = icmp eq {} {}, {}", is_min, lty, v, min_v);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}{}", is_min, bad, ok, self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let kind = if *t == Type::I32 {
                        TrapOperandKind::NegOverflowI32
                    } else {
                        TrapOperandKind::NegOverflowI64
                    };
                    let v0 = self.as_i64_operand(v, &lty, true);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = sub {} 0, {}", out, lty, v);
                out
            }
            UnOp::WrapNeg => {
                let _ = writeln!(self.out, "  {} = sub {} 0, {}", out, lty, v);
                out
            }
            UnOp::FSqrt | UnOp::FAbs | UnOp::FFloor | UnOp::FCeil => {
                let name = match op {
                    UnOp::FSqrt => "sqrt",
                    UnOp::FAbs => "fabs",
                    UnOp::FFloor => "floor",
                    _ => "ceil",
                };
                let width = if *t == Type::F32 { "f32" } else { "f64" };
                let _ = writeln!(self.out, "  {out} = call {lty} @llvm.{name}.{width}({lty} {v})");
                if op == UnOp::FSqrt {
                    self.emit_canon_nan(&lty, *t == Type::F32, &out)
                } else {
                    out
                }
            }
            UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan | UnOp::FSin | UnOp::FCos | UnOp::FRound => {
                let name = match op {
                    UnOp::FSin => "sin",
                    UnOp::FCos => "cos",
                    UnOp::FRound => "round",
                    UnOp::FExp => "exp",
                    UnOp::FLog => "log",
                    UnOp::FLog2 => "log2",
                    _ => "tan",
                };
                let symbol = math_symbol(self.opts.target, name, *t == Type::F32);
                let _ = writeln!(self.out, "  {out} = call {lty} @{symbol}({lty} {v})");
                if op == UnOp::FRound {
                    self.emit_canon_nan(&lty, *t == Type::F32, &out)
                } else {
                    out
                }
            }
            UnOp::FNeg => {
                let _ = writeln!(self.out, "  {} = fneg{} {} {}", out, self.fp_flags(), lty, v);
                out
            }
            UnOp::Not => {
                let _ = writeln!(self.out, "  {} = xor i1 {}, true", out, v);
                out
            }
            UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros => {
                let (name, extra) = match op {
                    UnOp::CountOnes => ("ctpop", ""),
                    UnOp::LeadingZeros => ("ctlz", ", i1 false"),
                    _ => ("cttz", ", i1 false"),
                };
                let _ = writeln!(self.out, "  {out} = call {lty} @llvm.{name}.{lty}({lty} {v}{extra})");
                out
            }
            UnOp::BitNot => {
                let _ = writeln!(self.out, "  {} = xor {} {}, -1", out, lty, v);
                out
            }
            UnOp::VecNeg => {
                let n = t.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.ext_f32(&lty, v, i);
                    let neg = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = fneg{} float {}", neg, self.fp_flags(), a);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, neg, i);
                    acc = next;
                }
                acc
            }
            UnOp::VecLen => {
                let n = t.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut sum = String::new();
                for i in 0..n {
                    let a = self.ext_f32(&lty, v, i);
                    let sq = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = fmul{} float {}, {}", sq, self.fp_flags(), a, a);
                    if i == 0 {
                        sum = sq;
                    } else {
                        let ns = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = fadd{} float {}, {}", ns, self.fp_flags(), sum, sq);
                        sum = ns;
                    }
                }
                let _ = writeln!(self.out, "  {} = call{} float @llvm.sqrt.f32(float {})", out, self.fp_flags(), sum);
                out
            }
            UnOp::VecNormalize => {
                let len = self.emit_unop(UnOp::VecLen, t, v)?;
                let is_z = self.next_tmp();
                let l_z = self.next_lbl("norm_z");
                let l_nz = self.next_lbl("norm_nz");
                let l_done = self.next_lbl("norm_done");
                let _ = writeln!(self.out, "  {} = fcmp oeq float {}, 0.0", is_z, len);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", is_z, l_z, l_nz);
                let _ = writeln!(self.out, "{}:", l_z);
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_nz);
                let n = t.vec_len().ok_or_else(|| CodegenError::new("expected vector type"))?;
                let mut acc = "undef".to_string();
                for i in 0..n {
                    let a = self.ext_f32(&lty, v, i);
                    let q = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = fdiv{} float {}, {}", q, self.fp_flags(), a, len);
                    let _ = writeln!(self.out, "  {} = insertvalue {} {}, float {}, {}", next, lty, acc, q, i);
                    acc = next;
                }
                let _ = writeln!(self.out, "  br label %{}", l_done);
                let _ = writeln!(self.out, "{}:", l_done);
                let _ = writeln!(self.out, "  {} = phi {} [ zeroinitializer, %{} ], [ {}, %{} ]", out, lty, l_z, acc, l_nz);
                out
            }
        })
    }

    /// Exact IEEE-754 power-of-two scale fold for checked float->signed-int casts:
    /// when `operand` is a local defined in the current block as `x * 2^k` (`k >= 1`,
    /// exact normal power of 2, mantissa 0), `x * 2^k in [-2^B, 2^B)` is bit-identical
    /// to `x in [-2^(B-k), 2^(B-k))` for every float (including NaN, Inf, -0, subnormals).
    pub(crate) fn try_pow2_mul_range(
        &self,
        operand: &Operand,
        is_f32: bool,
    ) -> Option<(Operand, String, String, &'static str, &'static str)> {
        let (Operand::Copy(op_p) | Operand::Move(op_p)) = operand else {
            return None;
        };
        if !op_p.is_plain_local() {
            return None;
        }
        let cur_bb = self.cur_block?;
        let block = self.f.blocks.iter().find(|b| b.id.0 == cur_bb)?;
        let stmts = block.stmts.get(..self.cur_stmt)?;
        let mut mul_idx = None;
        let mut found: Option<(Operand, u32)> = None;
        for (i, s) in stmts.iter().enumerate().rev() {
            if let Statement::Assign { place, rvalue, .. } = s {
                if place.local == op_p.local && place.projections.is_empty() {
                    if let Rvalue::BinaryOp { op: BinOp::FMul, lhs, rhs } = rvalue {
                        let pow2_exp = |o: &Operand| -> Option<u32> {
                            match (is_f32, o) {
                                (true, Operand::Const(ConstValue::F32(c))) => {
                                    let bits = c.to_bits();
                                    let exp = ((bits >> 23) & 0xff) as i32 - 127;
                                    if (bits >> 31) == 0 && (bits & 0x007f_ffff) == 0 && (1..=23).contains(&exp) {
                                        Some(exp as u32)
                                    } else {
                                        None
                                    }
                                }
                                (false, Operand::Const(ConstValue::F64(c))) => {
                                    let bits = c.to_bits();
                                    let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
                                    if (bits >> 63) == 0 && (bits & 0x000f_ffff_ffff_ffff) == 0 && (1..=52).contains(&exp) {
                                        Some(exp as u32)
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        };
                        if let Some(k) = pow2_exp(rhs) {
                            found = Some((lhs.clone(), k));
                        } else if let Some(k) = pow2_exp(lhs) {
                            found = Some((rhs.clone(), k));
                        }
                    }
                    mul_idx = Some(i);
                    break;
                }
            }
        }
        let (base_op, k) = found?;
        let base_local = match &base_op {
            Operand::Copy(p) | Operand::Move(p) => p.local,
            _ => return None,
        };
        let mi = mul_idx?;
        for s in &stmts[mi + 1..] {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    if place.local == base_local {
                        return None;
                    }
                    if matches!(rvalue, Rvalue::Borrow { place: bp, mutable: true } if bp.local == base_local) {
                        return None;
                    }
                }
                Statement::Drop { place, .. } if place.local == base_local => return None,
                _ => {}
            }
        }
        if is_f32 {
            let bound = (1u64 << (31 - k)) as f32;
            Some((base_op, fmt_f32(-bound), fmt_f32(bound), "float", "i32"))
        } else {
            let bound = (1u64 << (63 - k)) as f64;
            Some((base_op, fmt_f64(-bound), fmt_f64(bound), "double", "i64"))
        }
    }

    pub(crate) fn emit_cast(&mut self, kind: CastKind, v: &str) -> Result<String, CodegenError> {
        let out = self.next_tmp();
        Ok(match kind {
            CastKind::I32ToI64 => {
                let _ = writeln!(self.out, "  {} = sext i32 {} to i64", out, v);
                out
            }
            CastKind::I64ToI32Trunc => {
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", out, v);
                out
            }
            CastKind::I64ToI32Checked => {
                let lo = self.next_tmp();
                let hi = self.next_tmp();
                let bad = self.next_tmp();
                let bl = self.next_lbl("cast_bad");
                let ok = self.next_lbl("cast_ok");
                let _ = writeln!(self.out, "  {} = icmp slt i64 {}, -2147483648", lo, v);
                let _ = writeln!(self.out, "  {} = icmp sgt i64 {}, 2147483647", hi, v);
                let _ = writeln!(self.out, "  {} = or i1 {}, {}", bad, lo, hi);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    bad, bl, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bl);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, v, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", out, v);
                out
            }
            CastKind::U32ToU64 | CastKind::U32ToI64 => {
                let _ = writeln!(self.out, "  {} = zext i32 {} to i64", out, v);
                out
            }
            CastKind::U64ToU32Checked => {
                let bad = self.next_tmp();
                let bl = self.next_lbl("cast_bad");
                let ok = self.next_lbl("cast_ok");
                let _ = writeln!(self.out, "  {} = icmp ugt i64 {}, 4294967295", bad, v);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    bad, bl, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bl);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let _ = writeln!(self.out, "  {} = trunc i64 {} to i32", out, v);
                out
            }
            CastKind::I32ToU32Checked | CastKind::U32ToI32Checked
            | CastKind::I64ToU64Checked | CastKind::U64ToI64Checked => {
                let bits = if matches!(kind, CastKind::I64ToU64Checked | CastKind::U64ToI64Checked) { 64 } else { 32 };
                let bad = self.next_tmp();
                let bl = self.next_lbl("cast_bad");
                let ok = self.next_lbl("cast_ok");
                let _ = writeln!(self.out, "  {} = icmp slt i{bits} {}, 0", bad, v);
                let _ = writeln!(
                    self.out,
                    "  br i1 {}, label %{}, label %{}{}",
                    bad, bl, ok, self.tbaa.cold_trap_true()
                );
                let _ = writeln!(self.out, "{}:", bl);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let (op_kind, lty, signed) = match kind {
                        CastKind::I32ToU32Checked => (TrapOperandKind::CastI64, "i32", true),
                        CastKind::I64ToU64Checked => (TrapOperandKind::CastI64, "i64", true),
                        CastKind::U32ToI32Checked => (TrapOperandKind::CastU64, "i32", false),
                        _ => (TrapOperandKind::CastU64, "i64", false),
                    };
                    let v0 = self.as_i64_operand(v, lty, signed);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{}:", ok);
                v.to_string()
            }
            CastKind::I32ToU32Wrap | CastKind::U32ToI32Wrap => v.to_string(),
            CastKind::I32ToF32 => {
                let _ = writeln!(self.out, "  {} = sitofp i32 {} to float", out, v);
                out
            }
            CastKind::I32ToF64 => {
                let _ = writeln!(self.out, "  {} = sitofp i32 {} to double", out, v);
                out
            }
            CastKind::I64ToF32 | CastKind::I64ToF64 | CastKind::U64ToF32 | CastKind::U64ToF64 => {
                let op = if matches!(kind, CastKind::I64ToF32 | CastKind::I64ToF64) { "sitofp" } else { "uitofp" };
                let dest = if matches!(kind, CastKind::I64ToF32 | CastKind::U64ToF32) { "float" } else { "double" };
                let _ = writeln!(self.out, "  {out} = {op} i64 {v} to {dest}");
                out
            }
            CastKind::U32ToF32 => {
                let _ = writeln!(self.out, "  {} = uitofp i32 {} to float", out, v);
                out
            }
            CastKind::U32ToF64 => {
                let _ = writeln!(self.out, "  {} = uitofp i32 {} to double", out, v);
                out
            }
            CastKind::F32ToF64 => {
                let _ = writeln!(self.out, "  {} = fpext float {} to double", out, v);
                out
            }
            CastKind::F64ToF32 => {
                let _ = writeln!(self.out, "  {} = fptrunc double {} to float", out, v);
                out
            }
            CastKind::F32ToU32Checked | CastKind::F64ToU32Checked => {
                let ty = if kind == CastKind::F32ToU32Checked { "float" } else { "double" };
                let nonnegative = self.next_tmp();
                let fits = self.next_tmp();
                let valid = self.next_tmp();
                let trap = self.next_lbl("f2u_bad");
                let ok = self.next_lbl("f2u_ok");
                // Ordered comparisons exclude NaN. Branch before fptoui to avoid poison.
                let _ = writeln!(self.out, "  {nonnegative} = fcmp oge {ty} {v}, 0.0");
                let _ = writeln!(self.out, "  {fits} = fcmp olt {ty} {v}, 4294967296.0");
                let _ = writeln!(self.out, "  {valid} = and i1 {nonnegative}, {fits}");
                let _ = writeln!(
                    self.out,
                    "  br i1 {valid}, label %{ok}, label %{trap}{}",
                    self.tbaa.cold_trap_false()
                );
                let _ = writeln!(self.out, "{trap}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let op_kind = if ty == "float" {
                        TrapOperandKind::CastF32
                    } else {
                        TrapOperandKind::CastF64
                    };
                    let v0 = self.as_i64_operand(v, ty, false);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{ok}:");
                let _ = writeln!(self.out, "  {out} = fptoui {ty} {v} to i32");
                out
            }
            CastKind::F32ToI32Checked | CastKind::F64ToI64Checked => {
                let (fty, ity, lo, hi) = if kind == CastKind::F32ToI32Checked {
                    ("float", "i32", fmt_f32(-2147483648.0), fmt_f32(2147483648.0))
                } else {
                    ("double", "i64", fmt_f64(-9223372036854775808.0), fmt_f64(9223372036854775808.0))
                };
                let valid = self.next_tmp();
                let bl = self.next_lbl("f2i_bad");
                let ok = self.next_lbl("f2i_ok");
                let x86 = is_x86_64_native(self.opts);
                if x86 {
                    // CVTT returns MIN for invalid inputs. Only the exact lower
                    // bound can legitimately truncate to MIN at these widths.
                    // Ordered equality on that cold path also rejects NaNs.
                    let (vector, intrinsic, min) = if kind == CastKind::F32ToI32Checked {
                        ("<4 x float>", "sse.cvttss2si", i64::from(i32::MIN))
                    } else {
                        ("<2 x double>", "sse2.cvttsd2si64", i64::MIN)
                    };
                    let packed = self.next_tmp();
                    let ordinary = self.next_tmp();
                    let check = self.next_lbl("f2i_min");
                    let _ = writeln!(self.out, "  {packed} = insertelement {vector} poison, {fty} {v}, i32 0");
                    let _ = writeln!(self.out, "  {out} = call {ity} @llvm.x86.{intrinsic}({vector} {packed})");
                    let _ = writeln!(self.out, "  {ordinary} = icmp ne {ity} {out}, {min}");
                    let _ = writeln!(self.out, "  br i1 {ordinary}, label %{ok}, label %{check}{}", self.tbaa.cold_trap_false());
                    let _ = writeln!(self.out, "{check}:");
                    let _ = writeln!(self.out, "  {valid} = fcmp oeq {fty} {v}, {lo}");
                } else {
                    let ge_lo = self.next_tmp();
                    let lt_hi = self.next_tmp();
                    let _ = writeln!(self.out, "  {ge_lo} = fcmp oge {fty} {v}, {lo}");
                    let _ = writeln!(self.out, "  {lt_hi} = fcmp olt {fty} {v}, {hi}");
                    let _ = writeln!(self.out, "  {valid} = and i1 {ge_lo}, {lt_hi}");
                }
                let use_sat = is_aarch64_native(self.opts);
                if use_sat {
                    let _ = writeln!(self.out, "  {out} = call {ity} @llvm.fptosi.sat.{ity}.{fty}({fty} {v})");
                }
                let _ = writeln!(
                    self.out,
                    "  br i1 {valid}, label %{ok}, label %{bl}{}",
                    self.tbaa.cold_trap_false()
                );
                let _ = writeln!(self.out, "{bl}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let op_kind = if fty == "float" {
                        TrapOperandKind::CastF32
                    } else {
                        TrapOperandKind::CastF64
                    };
                    let v0 = self.as_i64_operand(v, fty, false);
                    self.emit_trap_ops(TrapCode::IntegerOverflow, op_kind, &v0, "0", "", "");
                } else {
                    self.emit_trap(TrapCode::IntegerOverflow);
                }
                let _ = writeln!(self.out, "{ok}:");
                if !use_sat && !x86 {
                    let _ = writeln!(self.out, "  {out} = fptosi {fty} {v} to {ity}");
                }
                out
            }
            CastKind::I64ToU64Wrap | CastKind::U64ToI64Wrap => v.to_string(),
            CastKind::F32ToBits | CastKind::F64ToBits => {
                let (from, to) = if kind == CastKind::F32ToBits { ("float", "i32") } else { ("double", "i64") };
                let _ = writeln!(self.out, "  {out} = bitcast {from} {v} to {to}");
                out
            }
            CastKind::BitsToF32 | CastKind::BitsToF64 => {
                let (from, to) = if kind == CastKind::BitsToF32 { ("i32", "float") } else { ("i64", "double") };
                let _ = writeln!(self.out, "  {out} = bitcast {from} {v} to {to}");
                out
            }
            CastKind::BoolToU32 => {
                let _ = writeln!(self.out, "  {} = zext i1 {} to i32", out, v);
                out
            }
            CastKind::U32ToBool => {
                let _ = writeln!(self.out, "  {} = icmp ne i32 {}, 0", out, v);
                out
            }
        })
    }
}
