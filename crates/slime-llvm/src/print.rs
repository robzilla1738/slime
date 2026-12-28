//! Optional zero-bloat `print`/`println` runtime IR helpers.
//!
//! When a module contains zero `Statement::Print` instructions, nothing from
//! this module is emitted (preserving byte-identical `.wasm` outputs such as
//! `order_policy.wasm`).

use std::fmt::Write as _;

use slime_mir::{Module, PrintFormat, Statement};

use crate::emit::Target;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PrintUsage {
    pub empty: bool,
    pub str_val: bool,
    pub string_val: bool,
    pub bool_val: bool,
    pub signed: bool,
    pub unsigned: bool,
    pub f32_val: bool,
    pub f64_val: bool,
    pub eprintln: bool,
}

impl PrintUsage {
    pub(super) fn scan(m: &Module) -> Self {
        let mut u = Self::default();
        for f in &m.functions {
            for b in &f.blocks {
                for s in &b.stmts {
                    match s {
                        Statement::Print { format, .. } => match format {
                            PrintFormat::Empty => u.empty = true,
                            PrintFormat::Str => u.str_val = true,
                            PrintFormat::String => u.string_val = true,
                            PrintFormat::Bool => u.bool_val = true,
                            PrintFormat::Signed => u.signed = true,
                            PrintFormat::Unsigned => u.unsigned = true,
                            PrintFormat::F32 => u.f32_val = true,
                            PrintFormat::F64 => u.f64_val = true,
                        },
                        Statement::CapabilityCall { cap, method, .. }
                            if cap == "Console" && method == "eprintln" =>
                        {
                            u.eprintln = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        u
    }

    pub(super) fn any(self) -> bool {
        self.empty
            || self.str_val
            || self.string_val
            || self.bool_val
            || self.signed
            || self.unsigned
            || self.f32_val
            || self.f64_val
    }
}

pub(super) fn emit_helpers(out: &mut String, usage: PrintUsage, target: Target) {
    if !usage.any() && !usage.eprintln {
        return;
    }
    let need_u64 = usage.unsigned || usage.signed || usage.f32_val || usage.f64_val;
    let need_u32_bytes = usage.str_val || (usage.string_val && target == Target::Wasm32);
    let need_float = usage.f32_val || usage.f64_val;

    let _ = writeln!(out, "@.slime.p.nl = private unnamed_addr constant [1 x i8] c\"\\0A\", align 1");
    if target == Target::Native {
        let _ = writeln!(out, "declare i64 @write(i32, ptr, i64)");
        if usage.eprintln {
            let _ = writeln!(
                out,
                r#"
define internal void @__slime_eprintln_raw(ptr %buf, i64 %len) nounwind #0 {{
entry:
  br label %loop
loop:
  %off = phi i64 [ 0, %entry ], [ %next, %cont ]
  %rem = sub i64 %len, %off
  %more = icmp sgt i64 %rem, 0
  br i1 %more, label %step, label %nl
step:
  %p = getelementptr i8, ptr %buf, i64 %off
  %n = call i64 @write(i32 2, ptr %p, i64 %rem)
  %ok = icmp sgt i64 %n, 0
  br i1 %ok, label %cont, label %nl
cont:
  %next = add i64 %off, %n
  br label %loop
nl:
  %n2 = call i64 @write(i32 2, ptr @.slime.p.nl, i64 1)
  ret void
}}
"#
            );
        }
        if !usage.any() {
            return;
        }
        let _ = writeln!(
            out,
            r#"
define internal void @__slime_print_raw(ptr %buf, i64 %len) nounwind #0 {{
entry:
  br label %loop
loop:
  %off = phi i64 [ 0, %entry ], [ %next, %cont ]
  %rem = sub i64 %len, %off
  %more = icmp sgt i64 %rem, 0
  br i1 %more, label %step, label %done
step:
  %p = getelementptr i8, ptr %buf, i64 %off
  %n = call i64 @write(i32 1, ptr %p, i64 %rem)
  %ok = icmp sgt i64 %n, 0
  br i1 %ok, label %cont, label %done
cont:
  %next = add i64 %off, %n
  br label %loop
done:
  ret void
}}
"#
        );
    } else {
        if !usage.any() {
            return;
        }
        let _ = writeln!(
            out,
            "declare void @__slime_print_str(ptr, i32) \"wasm-import-module\"=\"env\" \"wasm-import-name\"=\"__slime_print_str\""
        );
        let _ = writeln!(
            out,
            r#"
define internal void @__slime_print_raw(ptr %buf, i64 %len) nounwind #0 {{
  %ok = icmp sgt i64 %len, 0
  br i1 %ok, label %emit, label %done
emit:
  %n = trunc i64 %len to i32
  call void @__slime_print_str(ptr %buf, i32 %n)
  br label %done
done:
  ret void
}}
"#
        );
    }

    let _ = writeln!(
        out,
        r#"define internal void @__slime_print_nl() nounwind #0 {{
  call void @__slime_print_raw(ptr @.slime.p.nl, i64 1)
  ret void
}}
"#
    );

    if need_u32_bytes {
        let _ = writeln!(
            out,
            r#"define internal void @__slime_print_u32_bytes(ptr %data, i64 %len, i1 %nl) nounwind #0 {{
entry:
  %buf = alloca [256 x i8], align 1
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %next ]
  %blen = phi i64 [ 0, %entry ], [ %nblen, %next ]
  %more = icmp ult i64 %i, %len
  br i1 %more, label %body, label %tail
body:
  %ep = getelementptr i32, ptr %data, i64 %i
  %w = load i32, ptr %ep
  %b = trunc i32 %w to i8
  %lead = icmp uge i64 %blen, 252
  %hi = and i8 %b, -64
  %not_cont = icmp ne i8 %hi, -128
  %split_safe = and i1 %lead, %not_cont
  %full = icmp eq i64 %blen, 256
  %flush = or i1 %split_safe, %full
  br i1 %flush, label %do_flush, label %store
do_flush:
  call void @__slime_print_raw(ptr %buf, i64 %blen)
  br label %store
store:
  %cur = phi i64 [ %blen, %body ], [ 0, %do_flush ]
  %bp = getelementptr i8, ptr %buf, i64 %cur
  store i8 %b, ptr %bp
  %nblen = add i64 %cur, 1
  %ni = add i64 %i, 1
  br label %next
next:
  br label %loop
tail:
  %has = icmp ugt i64 %blen, 0
  br i1 %has, label %tail_flush, label %maybe_nl
tail_flush:
  call void @__slime_print_raw(ptr %buf, i64 %blen)
  br label %maybe_nl
maybe_nl:
  br i1 %nl, label %emit_nl, label %done
emit_nl:
  call void @__slime_print_nl()
  br label %done
done:
  ret void
}}
"#
        );
    }

    if usage.bool_val {
        let _ = writeln!(
            out,
            r#"@.slime.p.true = private unnamed_addr constant [4 x i8] c"true", align 1
@.slime.p.false = private unnamed_addr constant [5 x i8] c"false", align 1
define internal void @__slime_print_bool(i1 %v, i1 %nl) nounwind #0 {{
  %p = select i1 %v, ptr @.slime.p.true, ptr @.slime.p.false
  %n = select i1 %v, i64 4, i64 5
  call void @__slime_print_raw(ptr %p, i64 %n)
  br i1 %nl, label %emit_nl, label %done
emit_nl:
  call void @__slime_print_nl()
  br label %done
done:
  ret void
}}
"#
        );
    }

    if need_u64 {
        let _ = writeln!(
            out,
            r#"define internal void @__slime_print_u64(i64 %v, i1 %nl) nounwind #0 {{
entry:
  %buf = alloca [32 x i8], align 1
  %is0 = icmp eq i64 %v, 0
  br i1 %is0, label %zero, label %loop
zero:
  store i8 48, ptr %buf
  call void @__slime_print_raw(ptr %buf, i64 1)
  br label %maybe_nl
loop:
  %cur = phi i64 [ %v, %entry ], [ %q, %loop ]
  %pos = phi i64 [ 32, %entry ], [ %npos, %loop ]
  %q = udiv i64 %cur, 10
  %r = urem i64 %cur, 10
  %r8 = trunc i64 %r to i8
  %ch = add i8 %r8, 48
  %npos = sub i64 %pos, 1
  %dp = getelementptr i8, ptr %buf, i64 %npos
  store i8 %ch, ptr %dp
  %done_loop = icmp eq i64 %q, 0
  br i1 %done_loop, label %emit, label %loop
emit:
  %start = getelementptr i8, ptr %buf, i64 %npos
  %len = sub i64 32, %npos
  call void @__slime_print_raw(ptr %start, i64 %len)
  br label %maybe_nl
maybe_nl:
  br i1 %nl, label %emit_nl, label %done
emit_nl:
  call void @__slime_print_nl()
  br label %done
done:
  ret void
}}
"#
        );
    }

    if usage.signed {
        let _ = writeln!(
            out,
            r#"@.slime.p.minus = private unnamed_addr constant [1 x i8] c"-", align 1
define internal void @__slime_print_i64(i64 %v, i1 %nl) nounwind #0 {{
entry:
  %neg = icmp slt i64 %v, 0
  br i1 %neg, label %is_neg, label %emit
is_neg:
  call void @__slime_print_raw(ptr @.slime.p.minus, i64 1)
  %mag = sub i64 0, %v
  br label %emit
emit:
  %u = phi i64 [ %v, %entry ], [ %mag, %is_neg ]
  call void @__slime_print_u64(i64 %u, i1 %nl)
  ret void
}}
"#
        );
    }

    if need_float {
        if !usage.signed {
            let _ = writeln!(
                out,
                "@.slime.p.minus = private unnamed_addr constant [1 x i8] c\"-\", align 1"
            );
        }
        let _ = writeln!(
            out,
            r#"@.slime.p.nan = private unnamed_addr constant [3 x i8] c"NaN", align 1
@.slime.p.inf = private unnamed_addr constant [3 x i8] c"inf", align 1
@.slime.p.dot = private unnamed_addr constant [1 x i8] c".", align 1
@.slime.p.exp = private unnamed_addr constant [1 x i8] c"e", align 1
define internal void @__slime_print_frac(i64 %frac_in, i32 %digits) nounwind #0 {{
entry:
  %buf = alloca [24 x i8], align 1
  %z = icmp eq i64 %frac_in, 0
  br i1 %z, label %done, label %fill
fill:
  %val = phi i64 [ %frac_in, %entry ], [ %q, %fill ]
  %i = phi i32 [ %digits, %entry ], [ %ni, %fill ]
  %ni = sub i32 %i, 1
  %q = udiv i64 %val, 10
  %r = urem i64 %val, 10
  %r8 = trunc i64 %r to i8
  %ch = add i8 %r8, 48
  %idx = zext i32 %ni to i64
  %dp = getelementptr i8, ptr %buf, i64 %idx
  store i8 %ch, ptr %dp
  %cont = icmp ugt i32 %ni, 0
  br i1 %cont, label %fill, label %trim
trim:
  %end = phi i32 [ %digits, %fill ], [ %nend, %trim_step ]
  %gt0 = icmp ugt i32 %end, 0
  br i1 %gt0, label %trim_check, label %emit
trim_check:
  %nend = sub i32 %end, 1
  %tidx = zext i32 %nend to i64
  %tp = getelementptr i8, ptr %buf, i64 %tidx
  %tc = load i8, ptr %tp
  %is_z = icmp eq i8 %tc, 48
  br i1 %is_z, label %trim_step, label %emit
trim_step:
  br label %trim
emit:
  %elen = zext i32 %end to i64
  call void @__slime_print_raw(ptr @.slime.p.dot, i64 1)
  call void @__slime_print_raw(ptr %buf, i64 %elen)
  br label %done
done:
  ret void
}}

define internal void @__slime_print_f64(double %v, i1 %nl, i1 %is_f32) nounwind #0 {{
entry:
  %isnan = fcmp uno double %v, %v
  br i1 %isnan, label %nan, label %check_sign
nan:
  call void @__slime_print_raw(ptr @.slime.p.nan, i64 3)
  br label %maybe_nl
check_sign:
  %bits = bitcast double %v to i64
  %neg = icmp slt i64 %bits, 0
  br i1 %neg, label %emit_neg, label %after_sign
emit_neg:
  call void @__slime_print_raw(ptr @.slime.p.minus, i64 1)
  br label %after_sign
after_sign:
  %abits = and i64 %bits, 9223372036854775807
  %abs = bitcast i64 %abits to double
  %isinf = fcmp oeq double %abs, 0x7FF0000000000000
  br i1 %isinf, label %inf, label %check_zero
inf:
  call void @__slime_print_raw(ptr @.slime.p.inf, i64 3)
  br label %maybe_nl
check_zero:
  %iszero = fcmp oeq double %abs, 0.0
  br i1 %iszero, label %zero, label %check_range
zero:
  call void @__slime_print_u64(i64 0, i1 false)
  br label %maybe_nl
check_range:
  %big = fcmp oge double %abs, 1.0e+15
  %tiny = fcmp olt double %abs, 1.0e-5
  %sci = or i1 %big, %tiny
  br i1 %sci, label %sci_init, label %fixed
sci_init:
  br label %sci_up
sci_up:
  %su_v = phi double [ %abs, %sci_init ], [ %su_nv, %sci_up_step ]
  %su_e = phi i32 [ 0, %sci_init ], [ %su_ne, %sci_up_step ]
  %need_dn = fcmp oge double %su_v, 10.0
  br i1 %need_dn, label %sci_up_step, label %sci_dn
sci_up_step:
  %su_nv = fdiv double %su_v, 10.0
  %su_ne = add i32 %su_e, 1
  br label %sci_up
sci_dn:
  %sd_v = phi double [ %su_v, %sci_up ], [ %sd_nv, %sci_dn_step ]
  %sd_e = phi i32 [ %su_e, %sci_up ], [ %sd_ne, %sci_dn_step ]
  %need_up = fcmp olt double %sd_v, 1.0
  br i1 %need_up, label %sci_dn_step, label %sci_emit
sci_dn_step:
  %sd_nv = fmul double %sd_v, 10.0
  %sd_ne = sub i32 %sd_e, 1
  br label %sci_dn
sci_emit:
  %se_sc_f = select i1 %is_f32, double 1.0e+6, double 1.0e+15
  %se_sc_i = select i1 %is_f32, i64 1000000, i64 1000000000000000
  %se_digs = select i1 %is_f32, i32 6, i32 15
  %se_ip0 = fptoui double %sd_v to i64
  %se_ipf = uitofp i64 %se_ip0 to double
  %se_rem = fsub double %sd_v, %se_ipf
  %se_scaled = fmul double %se_rem, %se_sc_f
  %se_round = fadd double %se_scaled, 0.5
  %se_fp0 = fptoui double %se_round to i64
  %se_carry = icmp uge i64 %se_fp0, %se_sc_i
  %se_ip_inc = add i64 %se_ip0, 1
  %se_ip_raw = select i1 %se_carry, i64 %se_ip_inc, i64 %se_ip0
  %se_ovf = icmp uge i64 %se_ip_raw, 10
  %se_ip = select i1 %se_ovf, i64 1, i64 %se_ip_raw
  %se_e_inc = add i32 %sd_e, 1
  %se_e_adj = select i1 %se_ovf, i32 %se_e_inc, i32 %sd_e
  %se_fp = select i1 %se_carry, i64 0, i64 %se_fp0
  call void @__slime_print_u64(i64 %se_ip, i1 false)
  call void @__slime_print_frac(i64 %se_fp, i32 %se_digs)
  call void @__slime_print_raw(ptr @.slime.p.exp, i64 1)
  %se_e64 = sext i32 %se_e_adj to i64
  %se_neg = icmp slt i64 %se_e64, 0
  br i1 %se_neg, label %sci_eneg, label %sci_epos
sci_eneg:
  call void @__slime_print_raw(ptr @.slime.p.minus, i64 1)
  %se_emag = sub i64 0, %se_e64
  call void @__slime_print_u64(i64 %se_emag, i1 false)
  br label %maybe_nl
sci_epos:
  call void @__slime_print_u64(i64 %se_e64, i1 false)
  br label %maybe_nl
fixed:
  %sc_f = select i1 %is_f32, double 1.0e+6, double 1.0e+15
  %sc_i = select i1 %is_f32, i64 1000000, i64 1000000000000000
  %digs = select i1 %is_f32, i32 6, i32 15
  %ip0 = fptoui double %abs to i64
  %ipf = uitofp i64 %ip0 to double
  %rem = fsub double %abs, %ipf
  %scaled = fmul double %rem, %sc_f
  %rounded = fadd double %scaled, 0.5
  %fp0 = fptoui double %rounded to i64
  %carry = icmp uge i64 %fp0, %sc_i
  %ip_inc = add i64 %ip0, 1
  %ip = select i1 %carry, i64 %ip_inc, i64 %ip0
  %fp = select i1 %carry, i64 0, i64 %fp0
  call void @__slime_print_u64(i64 %ip, i1 false)
  call void @__slime_print_frac(i64 %fp, i32 %digs)
  br label %maybe_nl
maybe_nl:
  br i1 %nl, label %emit_nl, label %done
emit_nl:
  call void @__slime_print_nl()
  br label %done
done:
  ret void
}}
"#
        );
    }
}
