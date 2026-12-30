//! Independent adversarial tests for LLVM IR CGU partitioning.
use slime_llvm::cgu::{auto_codegen_units, partition_module_ir};
use std::process::Command;

fn verify_ir_parses(ir: &str, label: &str) {
    let dir = std::env::temp_dir().join(format!(
        "slime_b02_rev_cgu_{}_{}",
        std::process::id(),
        label
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("unit.ll");
    let obj = dir.join("unit.o");
    std::fs::write(&ll, ir).expect("write ir");
    let out = Command::new("clang")
        .args(["-c", "-x", "ir", "-Wno-override-module"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("invoke clang");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{label}: clang rejected partitioned IR:\n--- IR ---\n{ir}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn quoted_function_name_with_parens_roundtrips_cross_unit_declare() {
    let ir = "\
source_filename = \"parens\"
target triple = \"x86_64-pc-linux-gnu\"
define internal i32 @\"__pkg_a__fn(with)parens\"(i32 %x) nounwind {
  %r = add i32 %x, 42
  ret i32 %r
}
define i32 @__pkg_b__caller() nounwind {
  %v = call i32 @\"__pkg_a__fn(with)parens\"(i32 1)
  ret i32 %v
}
";
    let units = (2..=8)
        .find_map(|n| {
            let us = partition_module_ir(ir, n, false).expect("partition ok")?;
            us.iter()
                .any(|u| u.contains("define i32 @__pkg_b__caller") && u.contains("declare "))
                .then_some(us)
        })
        .expect("should split quoted-paren fn and caller across some unit count");
    let caller_unit = units
        .iter()
        .find(|u| u.contains("define i32 @__pkg_b__caller"))
        .expect("caller unit");
    assert!(
        caller_unit.contains("declare hidden i32 @\"__slime_cgu___pkg_a__fn(with)parens\"(i32 %x)")
            || caller_unit.contains("declare hidden i32 @\"__pkg_a__fn(with)parens\"(i32 %x)"),
        "quoted function name containing parens must not truncate declare:\n{caller_unit}"
    );
    for (i, u) in units.iter().enumerate() {
        verify_ir_parses(u, &format!("parens_u{i}"));
    }
}

#[test]
fn define_with_section_or_comdat_falls_back_instead_of_dropping_attr() {
    let with_section = "\
source_filename = \"sec\"
target triple = \"x86_64-pc-linux-gnu\"
define internal i32 @__pkg_a__hot() section \".text.hot\" {
  ret i32 7
}
define i32 @__pkg_b__main() {
  %v = call i32 @__pkg_a__hot()
  ret i32 %v
}
";
    assert!(
        partition_module_ir(with_section, 2, false)
            .expect("ok")
            .is_none(),
        "define with section \"...\" must decline partitioning"
    );

    let with_comdat = "\
source_filename = \"comdat\"
target triple = \"x86_64-pc-linux-gnu\"
$__pkg_a__grp = comdat any
define linkonce_odr i32 @__pkg_a__fn() comdat($__pkg_a__grp) {
  ret i32 9
}
define i32 @__pkg_b__main() {
  %v = call i32 @__pkg_a__fn()
  ret i32 %v
}
";
    assert!(
        partition_module_ir(with_comdat, 2, false)
            .expect("ok")
            .is_none(),
        "define with comdat must decline partitioning"
    );
}

#[test]
fn global_string_containing_align_keyword_does_not_corrupt_extern_decl() {
    let ir = "\
source_filename = \"align_str\"
target triple = \"x86_64-pc-linux-gnu\"
@__pkg_a__msg = internal constant [16 x i8] c\"foo, align 16\\00\\00\\00\"
define ptr @__pkg_a__get() {
  ret ptr @__pkg_a__msg
}
define ptr @__pkg_b__read() {
  ret ptr @__pkg_a__msg
}
";
    let units = partition_module_ir(ir, 2, false)
        .expect("ok")
        .expect("should partition");
    let reader = units
        .iter()
        .find(|u| u.contains("define ptr @__pkg_b__read"))
        .expect("reader unit");
    assert!(
        !reader.contains("external hidden constant [16 x i8], align 16"),
        "\", align \" inside string literal leaked into extern declaration:\n{reader}"
    );
    for (i, u) in units.iter().enumerate() {
        verify_ir_parses(u, &format!("align_str_u{i}"));
    }
}

#[test]
fn multiline_hex_escaped_quotes_and_package_locality() {
    let make_ir = |val: i32| {
        let mut ir = String::from(
            "source_filename = \"esc\"\n\
             target triple = \"x86_64-pc-linux-gnu\"\n\
             ; define internal i32 @__pkg_a__f(i32 %x) {\n\
             @__slime_dbg_str = private unnamed_addr constant [24 x i8] c\"!llvm.dbg.cu = \\22@fake\\22\\00\"\n\
             @__slime_shared = internal global i64 5, align 8\n\
             @__slime_exported = global i64 9, align 8\n",
        );
        for (idx, pkg) in ["a", "b", "c", "d"].iter().enumerate() {
            let v = if idx == 0 { val } else { idx as i32 };
            ir.push_str(&format!(
                "define internal i64 @__pkg_{pkg}__f(i64 %x) nounwind {{\n\
                   %p = load i64, ptr @__slime_shared\n\
                   %s = add i64 %p, %x\n\
                   %t = add i64 %s, {v}\n\
                   ret i64 %t\n\
                 }}\n"
            ));
        }
        ir.push_str(
            "define i32 @main() nounwind {\n\
               %r0 = call i64 @__pkg_a__f(i64 1)\n\
               %r1 = call i64 @__pkg_b__f(i64 %r0)\n\
               %r2 = call i64 @__pkg_c__f(i64 %r1)\n\
               %r3 = call i64 @__pkg_d__f(i64 %r2)\n\
               %out = trunc i64 %r3 to i32\n\
               ret i32 %out\n\
             }\n",
        );
        ir
    };
    let u1 = partition_module_ir(&make_ir(10), 4, false)
        .expect("ok")
        .expect("partitioned");
    let u2 = partition_module_ir(&make_ir(77), 4, false)
        .expect("ok")
        .expect("partitioned");
    assert_eq!(u1.len(), 4);
    assert_eq!(u2.len(), 4);
    let changed = (0..4).filter(|&i| u1[i] != u2[i]).count();
    assert_eq!(changed, 1, "editing one package body must change exactly 1 unit");
    assert!(
        u1[0].contains("@__slime_exported = global i64 9, align 8"),
        "unreferenced external global must remain in unit 0"
    );
    let win = partition_module_ir(&make_ir(10), 4, true)
        .expect("ok")
        .expect("partitioned win");
    assert!(
        win.iter().all(|u| !u.contains(" hidden ")),
        "Windows promotion must not emit ELF hidden visibility"
    );
    let tiny = "define i32 @main() {\n  ret i32 0\n}\n";
    assert_eq!(auto_codegen_units(tiny, 8), 1);
    for (i, u) in u1.iter().enumerate() {
        verify_ir_parses(u, &format!("esc_u{i}"));
    }
}

#[test]
fn real_dbg_cu_at_line_start_still_disables_partitioning_and_string_does_not() {
    let mut big = String::from("@.s = private unnamed_addr constant [18 x i8] c\"!llvm.dbg.cu = !0\\00\"\n");
    for i in 0..20 {
        big.push_str(&format!(
            "define internal i32 @f{i}() {{\n{}\n  ret i32 {i}\n}}\n",
            "  ; padding line for realistic module size\n".repeat(400)
        ));
    }
    assert!(
        auto_codegen_units(&big, 8) > 1,
        "string literal containing !llvm.dbg.cu = must not disable auto_codegen_units"
    );
    big.push_str("!llvm.dbg.cu = !{!0}\n");
    assert_eq!(
        auto_codegen_units(&big, 8),
        1,
        "real !llvm.dbg.cu metadata must disable auto_codegen_units"
    );
}
