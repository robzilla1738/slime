//! Optional zero-bloat `print`/`println` runtime IR helpers.
//!
//! When a module contains zero `Statement::Print` instructions, nothing from
//! this module is emitted (preserving byte-identical `.wasm` outputs such as
//! `order_policy.wasm`).

use std::fmt::Write as _;

use slime_mir::{Module, PrintFormat, Statement};

use crate::emit::Target;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PrintUsage {
    pub empty: bool,
    pub str_val: bool,
    pub string_val: bool,
    pub bool_val: bool,
    pub signed: bool,
    pub unsigned: bool,
    pub eprintln: bool,
}

impl PrintUsage {
    pub(crate) fn scan(m: &Module) -> Self {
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

    pub(crate) fn any(self) -> bool {
        self.empty
            || self.str_val
            || self.string_val
            || self.bool_val
            || self.signed
            || self.unsigned
    }
}

pub(crate) fn emit_helpers(out: &mut String, usage: PrintUsage, target: Target) {
    if !usage.any() && !usage.eprintln {
        return;
    }
    let need_u64 = usage.unsigned || usage.signed;
    let need_u32_bytes = usage.str_val || (usage.string_val && target == Target::Wasm32);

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


}
