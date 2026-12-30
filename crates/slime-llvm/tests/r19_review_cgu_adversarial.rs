//! Independent adversarial review tests for `slime_llvm::cgu::partition_module_ir`.
use std::collections::BTreeSet;

use slime_llvm::cgu::partition_module_ir;

fn strip_quotes(sym: &str) -> &str {
    sym.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(sym)
}

fn defined_symbol_names(units: &[String]) -> Vec<String> {
    let mut defs = Vec::new();
    for unit in units {
        for line in unit.lines() {
            if line.starts_with("define ") {
                if let Some(after) = line.split_once('@').map(|(_, r)| r) {
                    let sym = if let Some(rest) = after.strip_prefix('"') {
                        let end = rest.find('"').expect("closing quote");
                        &rest[..end]
                    } else {
                        let len = after
                            .bytes()
                            .take_while(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-')
                            })
                            .count();
                        &after[..len]
                    };
                    let before_at = line.split_once('@').map_or(line, |(b, _)| b);
                    if !before_at.contains(" internal ") && !before_at.contains(" private ") {
                        defs.push(sym.to_owned());
                    }
                }
            }
        }
    }
    defs
}

#[test]
fn libc_names_comments_strings_and_punctuation_identifiers_stay_isolated() {
    let ir = "\
source_filename = \"libc_mix\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
@errno = internal global i32 0, align 4\n\
@environ = private global ptr null, align 8\n\
@.str1 = private unnamed_addr constant [8 x i8] c\"@send\\\\\\00\", align 1\n\
@.str2 = private unnamed_addr constant [10 x i8] c\"a\\22@open\\22b\", align 1\n\
@.str3 = private unnamed_addr constant [11 x i8] c\"foo;@write\\00\", align 1\n\
declare i32 @open(ptr, i32)\n\
declare i64 @read(i32, ptr, i64)\n\
declare i64 @write(i32, ptr, i64)\n\
declare i32 @close(i32)\n\
declare ptr @malloc(i64)\n\
declare void @free(ptr)\n\
declare i64 @recv(i32, ptr, i64, i32)\n\
define internal void @send(ptr %p) nounwind #0 {\n\
  ; unmatched \" quote and @send @read @write @malloc @free\n\
  store i32 7, ptr @errno\n\
  %m = call ptr @malloc(i64 16)\n\
  %n = call i64 @recv(i32 0, ptr %m, i64 1, i32 0)\n\
  call void @free(ptr %m)\n\
  ret void\n\
}\n\
define internal void @send.1() nounwind #0 {\n\
  ret void\n\
}\n\
define internal void @send-2() nounwind #0 {\n\
  ret void\n\
}\n\
define internal void @send$3() nounwind #0 {\n\
  ret void\n\
}\n\
define internal void @__slime_cgu_send() nounwind #0 {\n\
  ret void\n\
}\n\
define internal void @__slime_cgu_1_send() nounwind #0 {\n\
  ret void\n\
}\n\
define internal void @\"malloc\"() nounwind #0 {\n\
  %e = load i32, ptr @errno\n\
  store ptr @.str1, ptr @environ\n\
  ret void\n\
}\n\
define internal void @\"café.send-1$2\"() nounwind #0 {\n\
  ret void\n\
}\n\
define i32 @main() nounwind #0 {\n\
  %e = load i32, ptr @errno\n\
  %env = load ptr, ptr @environ\n\
  call void @send(ptr @.str1)\n\
  call void @send.1()\n\
  call void @send-2()\n\
  call void @send$3()\n\
  call void @__slime_cgu_send()\n\
  call void @__slime_cgu_1_send()\n\
  call void @\"malloc\"()\n\
  call void @\"café.send-1$2\"()\n\
  %fd = call i32 @open(ptr @.str2, i32 0)\n\
  %r = call i64 @read(i32 %fd, ptr @.str3, i64 4)\n\
  %w = call i64 @write(i32 %fd, ptr @.str3, i64 4)\n\
  %c = call i32 @close(i32 %fd)\n\
  ret i32 %e\n\
}\n\
attributes #0 = { \"target-cpu\"=\"x86-64\" \"note\"=\"@send\" }\n";

    let units = partition_module_ir(ir, 4, false)
        .expect("ok")
        .expect("partitioned");
    let joined = units.join("\n");

    // External libc declares remain unmangled.
    for decl in [
        "declare i32 @open(ptr, i32)",
        "declare i64 @read(i32, ptr, i64)",
        "declare i64 @write(i32, ptr, i64)",
        "declare i32 @close(i32)",
        "declare ptr @malloc(i64)",
        "declare void @free(ptr)",
        "declare i64 @recv(i32, ptr, i64, i32)",
    ] {
        assert!(joined.contains(decl), "missing external decl: {decl}\n{joined}");
    }

    // Comments, strings, and attribute strings keep literal `@...` untouched.
    assert!(joined.contains("; unmatched \" quote and @send @read @write @malloc @free"));
    assert!(joined.contains("c\"@send\\\\\\00\""));
    assert!(joined.contains("c\"a\\22@open\\22b\""));
    assert!(joined.contains("c\"foo;@write\\00\""));
    assert!(joined.contains("\"note\"=\"@send\""));

    // `@send` skips both `@__slime_cgu_send` and `@__slime_cgu_1_send`.
    assert!(joined.contains("@__slime_cgu_2_send("), "{joined}");
    // Punctuation-suffixed identifiers are distinct tokens, never partially rewritten.
    assert!(joined.contains("void @__slime_cgu_send.1()") || joined.contains("void @send.1()"));
    assert!(joined.contains("void @__slime_cgu_send-2()") || joined.contains("void @send-2()"));
    assert!(joined.contains("void @__slime_cgu_send$3()") || joined.contains("void @send$3()"));
    assert!(!joined.contains("@__slime_cgu_2_send.1"), "{joined}");
    assert!(!joined.contains("@__slime_cgu_2_send-2"), "{joined}");
    assert!(!joined.contains("@__slime_cgu_2_send$3"), "{joined}");
    // Unicode quoted identifier preserves quotes without panicking.
    assert!(
        joined.contains("@\"__slime_cgu_café.send-1$2\"()")
            || joined.contains("@\"café.send-1$2\"()"),
        "{joined}"
    );
    // No duplicate externally visible definitions.
    let defs = defined_symbol_names(&units);
    let uniq: BTreeSet<&str> = defs.iter().map(String::as_str).collect();
    assert_eq!(defs.len(), uniq.len(), "duplicate promoted symbols: {defs:?}");
    let _ = strip_quotes;
}

#[test]
fn unsupported_constructs_fall_back_to_single_unit() {
    let base = "\
define internal void @a() { ret void }\n\
define i32 @main() { call void @a() ret i32 0 }\n";
    let comdat = format!("$c = comdat any\n{base}");
    let alias = format!("@send = alias void (), ptr @a\n{base}");
    let ifunc = format!("@send = ifunc void (), ptr @a\n{base}");
    let section = "@g = global i32 0, section \"custom\"\n".to_owned() + base;
    for ir in [comdat, alias, ifunc, section] {
        assert!(
            partition_module_ir(&ir, 2, false).expect("ok").is_none(),
            "expected single-unit fallback for:\n{ir}"
        );
    }
}

#[test]
fn quoted_and_unquoted_promoted_names_must_not_collide() {
    // In LLVM IR and the linker namespace, `@"send"` and `@send` are identical.
    // Force cross-unit references from multiple units so both are promoted.
    let ir = "\
source_filename = \"qcoll\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
define internal void @\"send\"() nounwind {\n\
  ret void\n\
}\n\
define internal void @__slime_cgu_send() nounwind {\n\
  ret void\n\
}\n\
define internal void @u1() nounwind {\n\
  call void @\"send\"()\n\
  call void @__slime_cgu_send()\n\
  ret void\n\
}\n\
define internal void @u2() nounwind {\n\
  call void @\"send\"()\n\
  call void @__slime_cgu_send()\n\
  ret void\n\
}\n\
define i32 @main() nounwind {\n\
  call void @\"send\"()\n\
  call void @__slime_cgu_send()\n\
  call void @u1()\n\
  call void @u2()\n\
  ret i32 0\n\
}\n";
    let units = partition_module_ir(ir, 3, false)
        .expect("ok")
        .expect("partitioned");
    let defs = defined_symbol_names(&units);
    let uniq: BTreeSet<&str> = defs.iter().map(String::as_str).collect();
    assert_eq!(
        defs.len(),
        uniq.len(),
        "quoted/unquoted promoted symbol collision: {defs:?}\n{}",
        units.join("\n---\n")
    );
}

#[test]
fn quoted_1_send_and_unquoted_send_must_not_collide_after_mangling() {
    let ir = "\
source_filename = \"qcoll2\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
define internal void @\"1_send\"() nounwind {\n\
  ret void\n\
}\n\
define internal void @send() nounwind {\n\
  ret void\n\
}\n\
define internal void @__slime_cgu_send() nounwind {\n\
  ret void\n\
}\n\
define i32 @main() nounwind {\n\
  call void @\"1_send\"()\n\
  call void @send()\n\
  call void @__slime_cgu_send()\n\
  ret i32 0\n\
}\n";
    let units = partition_module_ir(ir, 4, false)
        .expect("ok")
        .expect("partitioned");
    let defs = defined_symbol_names(&units);
    let uniq: BTreeSet<&str> = defs.iter().map(String::as_str).collect();
    assert_eq!(
        defs.len(),
        uniq.len(),
        "collision between promoted @\"1_send\" and @send: {defs:?}\n{}",
        units.join("\n---\n")
    );
}

#[test]
fn metadata_trailer_references_to_promoted_internal_symbols_are_rewritten() {
    let ir = "\
source_filename = \"meta\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
define internal void @send() nounwind {\n\
  ret void\n\
}\n\
define internal void @helper() nounwind {\n\
  call void @send()\n\
  ret void\n\
}\n\
define i32 @main() nounwind {\n\
  call void @send()\n\
  call void @helper()\n\
  ret i32 0\n\
}\n\
!0 = !{ptr @send}\n";
    let units = partition_module_ir(ir, 3, false)
        .expect("ok")
        .expect("partitioned");
    let joined = units.join("\n");
    assert!(
        joined.contains("!0 = !{ptr @__slime_cgu_send}"),
        "metadata node kept stale unmangled @send reference:\n{joined}"
    );
}

#[test]
fn same_name_personality_in_define_header_is_rewritten() {
    let ir = "\
source_filename = \"pers\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
define internal i32 @send() nounwind {\n\
  ret i32 0\n\
}\n\
define internal void @caller() personality ptr @send {\n\
  %r = call i32 @send()\n\
  ret void\n\
}\n\
define i32 @main() nounwind {\n\
  call void @caller()\n\
  %r = call i32 @send()\n\
  ret i32 %r\n\
}\n";
    let units = partition_module_ir(ir, 3, false)
        .expect("ok")
        .expect("partitioned");
    let joined = units.join("\n");
    assert!(!joined.contains("personality ptr @send"), "{joined}");
    assert!(!joined.contains("define hidden i32 @send("), "{joined}");
    assert!(!joined.contains("declare hidden i32 @send("), "{joined}");
}

#[test]
fn declare_line_personality_reference_to_promoted_internal_symbol_is_rewritten() {
    let ir = "\
source_filename = \"dpers\"\n\
target triple = \"x86_64-pc-linux-gnu\"\n\
declare void @ext_fn() personality ptr @send\n\
define internal i32 @send() nounwind {\n\
  ret i32 0\n\
}\n\
define internal void @caller() nounwind {\n\
  call void @ext_fn()\n\
  ret void\n\
}\n\
define i32 @main() nounwind {\n\
  call void @caller()\n\
  %r = call i32 @send()\n\
  ret i32 %r\n\
}\n";
    let units = partition_module_ir(ir, 3, false)
        .expect("ok")
        .expect("partitioned");
    let joined = units.join("\n");
    assert!(joined.contains("personality ptr @__slime_cgu_send"), "{joined}");
    assert!(!joined.contains("personality ptr @send"), "{joined}");
}
