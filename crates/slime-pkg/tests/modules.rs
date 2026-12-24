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
