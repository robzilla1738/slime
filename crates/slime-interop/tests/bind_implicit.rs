//! Compiler-provided declarations are distinct from real header declarations.
use std::process::Command;

use slime_interop::{parse_clang_ast_json, TargetAbi};

#[test]
fn windows_builtin_guid_is_not_part_of_a_plain_c_header() {
    let header = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../slime-cli/tests/golden/commands/bind/fixtures/api.h"
    );
    let ast = Command::new("clang")
        .args(["--target=x86_64-pc-windows-msvc", "-x", "c", "-std=c11"])
        .args(["-Xclang", "-ast-dump=json", "-fsyntax-only", header])
        .output()
        .expect("run Clang");
    assert!(ast.status.success(), "{}", String::from_utf8_lossy(&ast.stderr));
    let json = String::from_utf8(ast.stdout).expect("Clang JSON");
    for include_system in [false, true] {
        let bound = parse_clang_ast_json(&json, header, "api", TargetAbi::NATIVE64, include_system)
            .expect("bind Windows header");
        assert_eq!(bound.functions.len(), 1);
        assert_eq!(bound.functions[0].name, "add");
        assert!(bound.structs.is_empty(), "{:?}", bound.structs);
    }
}

#[test]
fn explicit_guid_forward_declaration_stays_visible() {
    let ast = r#"{"inner":[
        {"kind":"RecordDecl","name":"_GUID","isImplicit":true,"loc":{}},
        {"kind":"RecordDecl","name":"_GUID","loc":{"file":"api.h"}}
    ]}"#;
    let bound = parse_clang_ast_json(ast, "api.h", "api", TargetAbi::NATIVE64, false)
        .expect("bind user declaration");
    assert_eq!(bound.structs.len(), 1);
    assert_eq!(bound.structs[0].name, "_GUID");
    assert!(bound.structs[0].is_opaque);
}
