//! Package names must respect lexical bindings, file spans and module privacy.
use slime_diagnostics::SourceMap;
use slime_pkg::{compile_package, compile_package_with_sources, CompilePkgOptions};
use slime_vm::{Value, Vm};
use std::{fs, path::PathBuf};

fn app(case: &str, client: &str, library: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("slime_modules_{case}_{}", std::process::id()));
    for (name, source, deps) in [
        ("dep", library, ""),
        ("client", client, "[dependencies]\ndep = \"../dep\""),
    ] {
        let root = base.join(name);
        fs::create_dir_all(root.join("src")).expect("write package fixture");
        fs::write(
            root.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\n{deps}\n"),
        )
        .expect("write package fixture");
        fs::write(root.join("src/lib.slime"), source).expect("write package fixture");
    }
    base.join("client")
}

#[test]
fn repeated_std_imports_preserve_the_original_source_for_diagnostics() {
    let root = app(
        "std_spans",
        "use std.serde.{json_decode_struct}\n",
        "use std.serde.{json_encode_struct}\n",
    );
    let package = compile_package(&root, &CompilePkgOptions::default()).expect("link serde");
    let name = slime_pkg::mangle_sym("std.serde", "json_decode_struct");
    let decoder = package.hir.fns.values().find(|f| f.name == name).expect("decoder");
    let span = decoder.params[0].span;
    let (file, start, end) = package.sources.locate(span).expect("parameter source");
    assert_eq!(file.name(), "std/serde.slime");
    assert_eq!(package.sources.files().filter(|f| f.name() == file.name()).count(), 1);
    assert_eq!(file.slice(span), "src: str");

    let prefix = "pub fn json_decode_struct<T>(";
    let line = include_str!("../../../std/serde.slime")
        .lines()
        .position(|s| s.starts_with(prefix))
        .expect("decoder declaration") + 1;
    assert_eq!((start.line, start.column), (line, prefix.len() + 1));
    assert_eq!((end.line, end.column), (line, prefix.len() + "src: str".len() + 1));
}

#[test]
fn imports_do_not_capture_fields_locals_or_methods() {
    let root = app(
        "shadow",
        r#"
        use dep.{
            heat,
            lamp,
        }
        @copy struct Lamp { heat: u32 }
        impl Lamp { fn heat(self) -> u32 { self.heat } }
        fn local(heat: u32) -> u32 {
            let l = Lamp { heat }
            l.heat() + l.heat
        }
        pub fn f(x: u32) -> u32 { heat(x) + local(x) + lamp(x) }
    "#,
        r#"
        pub fn heat(x: u32) -> u32 { x * 2u32 }
        pub struct Lamp { heat: u32 }
        pub fn lamp(x: u32) -> u32 {
            let l = Lamp { heat: x }
            heat(l.heat)
        }
    "#,
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("link");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("f", vec![Value::U32(3)]),
        Ok(Value::U32(18))
    );
}

#[test]
fn module_files_and_inline_modules_have_separate_scopes() {
    let root = app(
        "nested",
        r#"
        use dep.math.{twice as twice_dep}
        pub mod calc
        mod helpers { pub const N: usize = 2usize
            pub fn twice(x: u32) -> u32 { x + x } }
        pub fn f(x: u32) -> u32 {
            let values: [u32; helpers.N] = [x; helpers.N]
            twice_dep(calc.twice(helpers.twice(values[1u32])))
        }
    "#,
        "pub mod math\n",
    );
    fs::write(
        root.join("../dep/src/math.slime"),
        "pub fn twice(x: u32) -> u32 { x + x }",
    )
    .expect("write package fixture");
    fs::write(
        root.join("src/calc.slime"),
        "mod nested\nuse nested.double\npub fn twice(x: u32) -> u32 { double(x) }",
    )
    .expect("write package fixture");
    fs::create_dir_all(root.join("src/calc")).expect("write package fixture");
    fs::write(
        root.join("src/calc/nested.slime"),
        "pub fn double(x: u32) -> u32 { x * 2u32 }",
    )
    .expect("write package fixture");
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("link");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("f", vec![Value::U32(3)]),
        Ok(Value::U32(24))
    );
    assert!(pkg.interfaces["client"]
        .functions
        .iter()
        .any(|f| f.name == "calc.twice"));
    assert!(pkg.interfaces["dep"]
        .functions
        .iter()
        .any(|f| f.name == "math.twice"));
    fs::write(
        root.join("src/calc/nested.slime"),
        "pub fn double(x: u32) -> u32 { x * 3u32 }",
    )
    .expect("write package fixture");
    fs::write(root.join("slime.lock"), pkg.lockfile.to_toml()).expect("write package fixture");
    let errors = compile_package(
        &root,
        &CompilePkgOptions {
            locked: true,
            ..Default::default()
        },
    )
    .expect_err("invalid package");
    assert!(errors
        .iter()
        .any(|e| e.message.contains("content hash mismatch")));
}

#[test]
fn errors_point_at_original_dependency_file_and_module_declaration() {
    let root = app(
        "locations",
        "use dep.twice\npub fn f() -> u32 { twice(3u32) }",
        "mod inner\npub fn twice(x: u32) -> u32 { inner.double(x) }",
    );
    fs::write(
        root.join("../dep/src/inner.slime"),
        "// café\npub fn double(x: u32) -> u32 {\n    x + missing\n}",
    )
    .expect("write package fixture");
    let mut map = SourceMap::new();
    map.add_file("earlier.slime", "");
    let errors = compile_package_with_sources(&root, &CompilePkgOptions::default(), &mut map)
        .expect_err("invalid package");
    let error = errors
        .iter()
        .find(|e| e.message.contains("missing"))
        .expect("unresolved variable");
    let (file, start, _) = map
        .locate(error.primary_span().expect("diagnostic span"))
        .expect("mapped source");
    assert_eq!(file.name(), "dep/src/inner.slime");
    assert_eq!((start.line, start.column), (3, 9));
    fs::write(
        root.join("../dep/src/lib.slime"),
        "mod nothere\npub fn twice(x: u32) -> u32 { nothere.double(x) }",
    )
    .expect("write package fixture");
    let errors = compile_package_with_sources(&root, &CompilePkgOptions::default(), &mut map)
        .expect_err("invalid package");
    let error = errors
        .iter()
        .find(|e| e.message.contains("nothere"))
        .expect("undeclared module");
    let (file, start, _) = map
        .locate(error.primary_span().expect("diagnostic span"))
        .expect("mapped source");
    assert_eq!(file.name(), "dep/src/lib.slime");
    assert_eq!((start.line, start.column), (1, 1));
}

#[test]
fn a_module_prefix_must_resolve_and_be_visible_to_importers() {
    for (case, import, code) in [
        ("private_module", "use dep.hidden.double", "E0210"),
        ("unknown_module", "use dep.unknown.double", "E0203"),
        ("unknown_glob", "use dep.unknown.*", "E0203"),
        ("ambiguous_module", "mod x {}\nuse dep.double as x", "E0211"),
    ] {
        let root = app(
            case,
            import,
            "mod hidden { pub fn double() -> u32 { 1u32 } }\npub fn double() -> u32 { 2u32 }",
        );
        let errors = compile_package(&root, &CompilePkgOptions::default()).expect_err(case);
        assert!(
            errors
                .iter()
                .any(|e| e.code.is_some_and(|c| c.as_str() == code)),
            "{case}: {errors:?}"
        );
    }
}

#[test]
fn imported_exports_do_not_replace_the_root_abi() {
    let root = app(
        "private_abi",
        "use dep.{value}\npub fn main() -> u32 { value() }",
        "@export(\"dep_export\") pub fn value() -> u32 { 42u32 }",
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("compile importing package");
    assert_eq!(pkg.interop.functions.len(), 1);
    assert_eq!(pkg.interop.functions[0].name, "main");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("main", vec![]).expect("run root main"),
        Value::U32(42)
    );
}

#[test]
fn legacy_brace_warnings_follow_constant_bindings_in_each_module() {
    let root = app(
        "constant_braces",
        r#"use dep.math.{LIMIT as MAX}
const ROOT: i32 = 3
mod isolated { pub fn hidden() -> bool { "{ROOT}" == "{MAX}" } }
pub fn root() -> bool { "{MAX}" == "{ROOT}" && "{LIMIT}" == "" }"#,
        "pub mod math\n",
    );
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"client\"\nedition = \"0.4\"\n[dependencies]\ndep = \"../dep\"\n",
    )
    .expect("legacy root");
    fs::write(
        root.join("../dep/slime.toml"),
        "[package]\nname = \"dep\"\nedition = \"0.4\"\n",
    )
    .expect("legacy dependency");
    fs::write(
        root.join("../dep/src/math.slime"),
        r#"pub const LIMIT: i32 = 5
pub fn nested() -> bool { "{LIMIT}" == "{ROOT}" && "{MAX}" == "" }"#,
    )
    .expect("nested constant");
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("linked constants");
    let mut warnings = Vec::new();
    for d in pkg.check.diagnostics.as_slice() {
        if d.code.is_some_and(|code| code.as_str() == "W0101") {
            let span = d.primary_span().expect("span");
            let (file, _, _) = pkg.sources.locate(span).expect("source");
            warnings.push((file.name(), file.slice(span)));
        }
    }
    warnings.sort_unstable();
    assert_eq!(
        warnings,
        [
            ("client/src/lib.slime", "\"{MAX}\""),
            ("client/src/lib.slime", "\"{ROOT}\""),
            ("dep/src/math.slime", "\"{LIMIT}\""),
        ]
    );
}

#[test]
fn mixed_editions_follow_the_declaring_package_including_nested_modules() {
    for (root_edition, dep_edition, expected, warning_source) in [
        ("0.4", "0.5", 1, "client/src/lib.slime"),
        ("0.5", "0.4", 10, "dep/src/math.slime"),
    ] {
        let root = app(
            &format!("mixed_{root_edition}"),
            r#"use dep.math.{value}
pub fn calculate() -> i32 {
    let x = 7i32
    if "{x}" == "7" { 10i32 + value() } else { value() }
}"#,
            "pub mod math\n",
        );
        fs::write(root.join("slime.toml"), format!(
            "[package]\nname = \"client\"\nedition = \"{root_edition}\"\n[dependencies]\ndep = \"../dep\"\n"
        )).expect("write root manifest");
        fs::write(
            root.join("../dep/slime.toml"),
            format!("[package]\nname = \"dep\"\nedition = \"{dep_edition}\"\n"),
        )
        .expect("write dependency manifest");
        fs::write(
            root.join("../dep/src/math.slime"),
            r#"pub fn value() -> i32 {
    let x = 3i32
    if "{x}" == "3" { 1i32 } else { 0i32 }
}"#,
        )
        .expect("write nested module");
        for target in [slime_pkg::TargetKind::Native, slime_pkg::TargetKind::Web] {
            let opts = CompilePkgOptions {
                target,
                ..Default::default()
            };
            let pkg = compile_package(&root, &opts).expect("mixed editions link");
            assert_eq!(
                Vm::new(&pkg.mir).call_by_name("calculate", vec![]),
                Ok(Value::I32(expected))
            );
            let warnings = pkg
                .check
                .diagnostics
                .as_slice()
                .iter()
                .filter(|d| d.code.is_some_and(|code| code.as_str() == "W0101"))
                .map(|d| {
                    pkg.sources
                        .locate(d.primary_span().expect("warning span"))
                        .expect("warning source")
                        .0
                        .name()
                })
                .collect::<Vec<_>>();
            assert_eq!(warnings, [warning_source]);
        }
    }
}
