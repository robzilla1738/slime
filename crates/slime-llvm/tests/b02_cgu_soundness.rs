#![allow(clippy::unwrap_used, missing_docs)]

use slime_llvm::cgu::{auto_codegen_units, partition_module_ir};

#[test]
fn string_literals_with_ir_keywords_do_not_disable_partitioning_or_corrupt_externs() {
    let mut ir = String::from(
        "source_filename = \"lit_test\"\n\
         target triple = \"x86_64-unknown-linux-gnu\"\n\
         @msg_global = internal constant [10 x i8] c\"global x!\\00\", align 1\n\
         @msg_dbg = private unnamed_addr constant [18 x i8] c\"!llvm.dbg.cu = !{\\00\", align 1\n\
         @msg_alias = private unnamed_addr constant [12 x i8] c\" = alias x \\00\", align 1\n\
         @msg_sec = private unnamed_addr constant [14 x i8] c\" section \\22x\\22\\00\", align 1\n",
    );
    for i in 0..16 {
        ir.push_str(&format!(
            "define internal ptr @__pkg_m{i}__f() nounwind {{\n\
               ; padding {}\n\
               %p = getelementptr inbounds [10 x i8], ptr @msg_global, i64 0, i64 0\n\
               ret ptr %p\n\
             }}\n",
            "x".repeat(17 * 1024)
        ));
    }
    ir.push_str(
        "define i32 @main() nounwind {\n\
           %a = call ptr @__pkg_m0__f()\n\
           %b = call ptr @__pkg_m1__f()\n\
           %c = load i8, ptr @msg_dbg\n\
           %d = load i8, ptr @msg_alias\n\
           %e = load i8, ptr @msg_sec\n\
           %sum = add i8 %c, %d\n\
           %sum2 = add i8 %sum, %e\n\
           %r = zext i8 %sum2 to i32\n\
           ret i32 %r\n\
         }\n",
    );

    // String constants containing `!llvm.dbg.cu = ` must not force auto_codegen_units to 1.
    assert!(
        auto_codegen_units(&ir, 4) >= 2,
        "string literal falsely disabled auto_codegen_units"
    );

    // String constants containing ` = alias `, ` section "..."`, or `global ` must not
    // disable partitioning or turn `@msg_global` into an `external global` instead of `constant`.
    let units = partition_module_ir(&ir, 4, false)
        .expect("partition ok")
        .expect("string literals must not disable partition_module_ir");
    let joined = units.join("\n");
    assert!(
        joined.contains("@__slime_cgu_msg_global = external hidden constant [10 x i8], align 1"),
        "expected external hidden constant [10 x i8], got:\n{}",
        joined
            .lines()
            .filter(|l| l.contains("msg_global"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn quoted_symbol_containing_linkage_word_is_not_corrupted_on_promotion() {
    let ir = "\
source_filename = \"lnk\"
define internal void @\" internal \"() {
  ret void
}
define i32 @main() {
  call void @\" internal \"()
  ret i32 0
}
";
    // Pick a unit count where `@" internal "` and `@main` land in separate units.
    let units = (2..=8)
        .find_map(|n| {
            let us = partition_module_ir(ir, n, false).expect("ok")?;
            let joined = us.join("\n");
            joined.contains("declare hidden void @").then_some(joined)
        })
        .expect("should split across at least one unit count");
    assert!(
        units.contains("declare hidden void @\"__slime_cgu_ internal \"()")
            && units.contains("define hidden void @\"__slime_cgu_ internal \"()"),
        "quoted symbol containing linkage word was corrupted:\n{units}"
    );
}

#[test]
fn real_module_constructs_still_disable_partitioning_and_header_comment_is_not_mistaken_for_def() {
    let real_dbg = "\
source_filename = \"dbg\"
define i32 @main() {
  ret i32 0
}
!llvm.dbg.cu = !{!0}
!0 = distinct !DICompileUnit(language: DW_LANG_C)
";
    assert_eq!(partition_module_ir(real_dbg, 4, false).unwrap(), None);

    let real_asm = "\
source_filename = \"asm\"
module asm \"nop\"
define i32 @main() {
  ret i32 0
}
";
    assert_eq!(partition_module_ir(real_asm, 4, false).unwrap(), None);

    let real_alias = "\
source_filename = \"alias\"
@real = internal global i32 0
@a = alias i32, ptr @real
define i32 @main() {
  ret i32 0
}
";
    assert_eq!(partition_module_ir(real_alias, 4, false).unwrap(), None);

    let real_section = "\
source_filename = \"sec\"
@g = global i32 0, section \"custom\", align 4
define i32 @main() {
  ret i32 0
}
";
    assert_eq!(partition_module_ir(real_section, 4, false).unwrap(), None);

    // Header comment containing `define internal void @foo() {` must not be matched by body scan.
    let comment_trap = "\
source_filename = \"trap\"
; define internal void @foo() {
;   call void @nonexistent_sym()
; }
define internal void @foo() {
  call void @real_target()
  ret void
}
define internal void @real_target() {
  ret void
}
define i32 @main() {
  call void @foo()
  ret i32 0
}
";
    let units = partition_module_ir(comment_trap, 4, false)
        .expect("ok")
        .expect("partitioned");
    let foo_unit = units
        .iter()
        .find(|u| {
            u.lines()
                .any(|l| l.starts_with("define ") && l.contains("foo("))
        })
        .expect("unit containing foo");
    let other_has_real_target = units
        .iter()
        .any(|u| u.contains("define ") && u.contains("real_target("));
    assert!(other_has_real_target, "real_target missing:\n{foo_unit}");
    assert!(
        foo_unit.contains("declare hidden void @__slime_cgu_real_target()")
            || (foo_unit.contains("define internal void @real_target()")
                && foo_unit.contains("call void @real_target()")),
        "foo unit missing real_target declaration/definition due to comment match:\n{foo_unit}"
    );
}

#[test]
fn quoted_function_name_with_parens_declares_and_rewrites_intact() {
    let ir = "\
source_filename = \"parens\"
define internal i32 @\"__pkg_a__fn(with)parens\"(i32 %x) nounwind {
  ret i32 %x
}
define i32 @__pkg_b__caller() nounwind {
  %r = call i32 @\"__pkg_a__fn(with)parens\"(i32 7)
  ret i32 %r
}
";
    let units = (2..=8)
        .find_map(|n| {
            let us = partition_module_ir(ir, n, false).expect("ok")?;
            let joined = us.join("\n");
            joined.contains("declare hidden i32 @").then_some(joined)
        })
        .expect("should split across at least one unit count");
    assert!(
        units.contains("declare hidden i32 @\"__slime_cgu___pkg_a__fn(with)parens\"(i32 %x)")
            && units.contains("define hidden i32 @\"__slime_cgu___pkg_a__fn(with)parens\"(i32 %x) nounwind {")
            && units.contains("call i32 @\"__slime_cgu___pkg_a__fn(with)parens\"(i32 7)"),
        "quoted fn name with parens was truncated or missed rewrite:\n{units}"
    );
}

#[test]
fn global_literal_containing_align_does_not_leak_into_extern_declaration() {
    let ir = "\
source_filename = \"align_lit\"
@__pkg_a__msg = internal constant [16 x i8] c\"foo, align 16\\00\\00\\00\"
@__pkg_a__msg2 = internal constant [16 x i8] c\"bar, align 16\\00\\00\\00\", align 4 ; , align 32
define ptr @__pkg_a__owner() nounwind {
  %a = getelementptr inbounds [16 x i8], ptr @__pkg_a__msg, i64 0, i64 0
  %b = getelementptr inbounds [16 x i8], ptr @__pkg_a__msg2, i64 0, i64 0
  ret ptr %b
}
define ptr @__pkg_b__reader() nounwind {
  %a = getelementptr inbounds [16 x i8], ptr @__pkg_a__msg, i64 0, i64 0
  %b = getelementptr inbounds [16 x i8], ptr @__pkg_a__msg2, i64 0, i64 0
  ret ptr %b
}
";
    let units = partition_module_ir(ir, 2, false)
        .expect("ok")
        .expect("partitioned across two packages");
    let joined = units.join("\n");
    assert!(
        joined.contains("@__slime_cgu___pkg_a__msg = external hidden constant [16 x i8]\n"),
        "literal `, align 16` leaked into extern declaration:\n{joined}"
    );
    assert!(
        joined.contains("@__slime_cgu___pkg_a__msg2 = external hidden constant [16 x i8], align 4\n"),
        "real `, align 4` lost or trailing comment leaked:\n{joined}"
    );
}

#[test]
fn define_and_declare_with_section_or_comdat_disable_partitioning() {
    let fn_section = "\
source_filename = \"fn_sec\"
define internal i32 @__pkg_a__hot() section \".text.hot\" {
  ret i32 1
}
define i32 @__pkg_b__main() {
  %r = call i32 @__pkg_a__hot()
  ret i32 %r
}
";
    assert_eq!(partition_module_ir(fn_section, 2, false).unwrap(), None);

    let fn_comdat = "\
source_filename = \"fn_comdat\"
define internal i32 @__pkg_a__grp() comdat {
  ret i32 1
}
define i32 @__pkg_b__main() {
  %r = call i32 @__pkg_a__grp()
  ret i32 %r
}
";
    assert_eq!(partition_module_ir(fn_comdat, 2, false).unwrap(), None);

    let decl_section = "\
source_filename = \"decl_sec\"
declare i32 @ext() section \".text.ext\"
define i32 @__pkg_a__a() {
  ret i32 1
}
define i32 @__pkg_b__b() {
  %r = call i32 @ext()
  ret i32 %r
}
";
    assert_eq!(partition_module_ir(decl_section, 2, false).unwrap(), None);

    // Comment or quoted identifier must not falsely trigger fallback.
    let comment_only = "\
source_filename = \"fn_comment\"
define internal i32 @\"__pkg_a__a comdat\"() {
  ; section \".text.hot\" comdat
  ret i32 1
}
define i32 @__pkg_b__b() {
  %r = call i32 @\"__pkg_a__a comdat\"()
  ret i32 %r
}
";
    assert!(partition_module_ir(comment_only, 2, false).unwrap().is_some());
}
