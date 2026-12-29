//! Package names must respect lexical bindings, file spans and module privacy.
use slime_diagnostics::SourceMap;
use slime_pkg::{compile_package, compile_package_with_sources, AbiExports, CompilePkgOptions};
use slime_vm::{Value, Vm};
use std::{fs, path::PathBuf};

/// Source labels keep the literal `/` after the package name and use the host
/// separator inside the package-relative source path.
fn source_name(path: &str) -> String {
    let (package, relative) = path.split_once('/').expect("package/source path");
    let sep = std::path::MAIN_SEPARATOR.to_string();
    format!("{package}/{}", relative.replace('/', sep.as_str()))
}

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
    let expected_source = source_name("dep/src/inner.slime");
    assert_eq!(file.name(), expected_source.as_str());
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
    let expected_source = source_name("dep/src/lib.slime");
    assert_eq!(file.name(), expected_source.as_str());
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
    let pkg = compile_package(
        &root,
        &CompilePkgOptions {
            abi_exports: AbiExports::PublicFallback,
            ..Default::default()
        },
    )
    .expect("compile importing package");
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
    let client_lib = source_name("client/src/lib.slime");
    let dep_math = source_name("dep/src/math.slime");
    assert_eq!(
        warnings,
        [
            (client_lib.as_str(), "\"{MAX}\""),
            (client_lib.as_str(), "\"{ROOT}\""),
            (dep_math.as_str(), "\"{LIMIT}\""),
        ]
    );
}

#[test]
fn mixed_editions_follow_the_declaring_package_including_nested_modules() {
    for (root_edition, dep_edition, expected, warning_source) in [
        ("0.4", "0.5", 1, source_name("client/src/lib.slime")),
        ("0.5", "0.4", 10, source_name("dep/src/math.slime")),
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
            assert_eq!(warnings, [warning_source.as_str()]);
        }
    }
}

fn facade(case: &str, library: &str) -> PathBuf {
    let root = app(
        case,
        r#"
        use dep.{Cmd, Point, weight}
        fn score(cmd: Cmd) -> u32 {
            match cmd {
                Cmd.Ping => 1u32,
                Cmd.Pong(x) => x,
                Cmd.Move { delta, .. } => delta,
            }
        }
        pub fn run() -> u32 {
            let p = Point { x: 3u32 }
            let q: Point = Point.origin()
            score(Cmd.Ping) + score(Cmd.Pong(p.value())) + score(Cmd.Move { delta: q.x }) + weight()
        }
        "#,
        library,
    );
    let core = root.join("../core_pkg");
    fs::create_dir_all(core.join("src")).expect("core source directory");
    fs::write(core.join("slime.toml"), "[package]\nname = \"core_pkg\"\n").expect("core manifest");
    fs::write(
        core.join("src/lib.slime"),
        r#"
        @copy
        pub enum Cmd { Ping, Pong(u32), Move { delta: u32 } }
        pub struct Point { pub x: u32 }
        impl Point {
            pub fn origin() -> Point { Point { x: 5u32 } }
            pub fn value(self) -> u32 { self.x }
        }
        pub fn amount() -> u32 { 7u32 }
        "#,
    )
    .expect("core source");
    fs::write(
        root.join("../dep/slime.toml"),
        "[package]\nname = \"dep\"\n[dependencies]\ncore_pkg = \"../core_pkg\"\n",
    )
    .expect("facade manifest");
    root
}

#[test]
fn facade_type_aliases_resolve_constructors_methods_and_patterns() {
    let root = facade(
        "aliases",
        r#"
        use core_pkg.{Cmd as CoreCmd, Point as CorePoint}
        pub type Cmd = Forward
        pub type Point = CorePoint
        type Forward = CoreCmd
        pub fn weight() -> u32 { 7u32 }
        "#,
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("link aliases");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("run", vec![]),
        Ok(Value::U32(16))
    );
}

#[test]
fn facade_reexports_retain_definition_identity_and_public_names() {
    let root = facade(
        "reexports",
        "pub use core_pkg.{Cmd, Point, amount as weight}",
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("link pub use");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("run", vec![]),
        Ok(Value::U32(16))
    );
    let iface = &pkg.interfaces["dep"];
    assert!(iface.functions.iter().any(|f| f.name == "weight"));
    assert!(iface.functions.iter().any(|f| f.name == "Point.origin"));
    assert!(!iface.functions.iter().any(|f| f.name == "amount"));
    assert!(pkg.interfaces["core_pkg"]
        .functions
        .iter()
        .any(|f| f.name == "amount"));
}

#[test]
fn sibling_imports_resolve_forward_files_and_nested_reexports() {
    let root = app(
        "siblings",
        "mod b\nmod a\nmod c { pub use crate.a.{double as twice} }\npub fn f() -> u32 { b.run() }",
        "",
    );
    fs::write(
        root.join("src/a.slime"),
        "pub fn double(n: u32) -> u32 { n + n }",
    )
    .expect("sibling a");
    fs::write(
        root.join("src/b.slime"),
        "use crate.c.*\nuse super.a.{double as two}\npub fn run() -> u32 { twice(two(3u32)) }",
    )
    .expect("sibling b");
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("link siblings");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("f", vec![]),
        Ok(Value::U32(12))
    );
}

#[test]
fn sibling_and_reexport_errors_have_actionable_diagnostics() {
    for (case, source, message) in [
        (
            "private_sibling",
            "mod a { fn hidden() {} }\nmod b { use super.a.hidden }",
            "private",
        ),
        (
            "missing_sibling",
            "mod missing\nmod b { use crate.missing.* }",
            "cannot find module",
        ),
        (
            "private_nested",
            "mod a { mod secret { pub fn f() {} } }\nmod b { use crate.a.secret.f }",
            "private module",
        ),
        ("private_reexport", "pub use dep.hidden", "private"),
        ("bad_parent", "mod a { use super.super.b.* }", "root"),
        (
            "module_cycle",
            "mod a { use super.b.*\npub fn x() {} }\nmod b { use crate.a.*\npub fn y() {} }",
            "cycle",
        ),
        ("alias_cycle", "type A = B\ntype B = A", "cycle"),
        (
            "nested_alias_cycle",
            "type A = Option<B>\ntype B = A",
            "cycle",
        ),
    ] {
        let root = app(case, source, "fn hidden() {}");
        let errors = compile_package(&root, &CompilePkgOptions::default()).expect_err(case);
        assert!(
            errors.iter().any(|e| e.message.contains(message)),
            "{case}: {errors:?}"
        );
    }
}

#[test]
fn generic_aliases_forward_parameters_without_erasing_specializations() {
    let root = app(
        "generic_aliases",
        r#"
        use dep.Item
        type Alias<T> = Forward<T>
        type Forward<T> = Item<T>
        type Id = Alias<u32>
        pub fn read() -> u32 {
            let p: Id = Alias { value: 3u32 }
            p.value
        }
        "#,
        "pub struct Item<T> { pub value: T }",
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("generic rename");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("read", vec![]),
        Ok(Value::U32(3))
    );
}

#[test]
fn long_forward_alias_chains_resolve_without_recursing() {
    let mut source = "pub fn read() -> u32 { A0 { x: 7u32 }.x }\n".to_owned();
    for i in 0..2048 {
        source.push_str(&format!("type A{i} = A{}\n", i + 1));
    }
    source.push_str("struct A2048 { x: u32 }");
    let root = app("long_alias_chain", &source, "");
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("long alias chain");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("read", vec![]),
        Ok(Value::U32(7))
    );
}

#[test]
fn package_diagnostics_preserve_source_types_and_operator_errors() {
    for (kind, op, ret) in [
        ("equality", "==", "bool"),
        ("product", "*", "Point"),
        ("ordering", "<", "bool"),
    ] {
        let root = app(kind,
            "use dep.model.Point",
            &format!("pub mod model {{ pub struct Point {{ pub x: f32 }}\npub fn compare(a: Point, b: Point) -> {ret} {{ a {op} b }} }}"),
        );
        let mut sources = SourceMap::new();
        let errors =
            compile_package_with_sources(&root, &CompilePkgOptions::default(), &mut sources)
                .expect_err("unsupported struct operator");
        let d = errors
            .iter()
            .find(|d| d.code.is_some_and(|c| c.as_str() == "E0302"))
            .expect("source operator diagnostic");
        assert!(
            d.message.contains(&format!("`{op}`")) && d.message.contains("`Point`"),
            "{d:?}"
        );
        let output = slime_diagnostics::render_diagnostic_json(d, &sources);
        assert!(
            !output.contains("__module_") && !output.contains("StructId"),
            "{output}"
        );
        let (file, start, _) = sources
            .locate(d.primary_span().expect("operator span"))
            .expect("original module");
        let expected_source = source_name("dep/src/lib.slime");
        assert_eq!(file.name(), expected_source.as_str());
        assert_eq!(start.line, 2);
    }
}

#[test]
fn nested_generic_names_display_the_original_types() {
    let root = app(
        "names",
        "use dep.model.Row\nuse dep.Record\nfn f(x: Vec<Row>) -> Vec<Record> { x }",
        "pub mod model { pub struct Row { pub id: u32 } }\npub struct Record { pub n: u32 }",
    );
    let errors =
        compile_package(&root, &CompilePkgOptions::default()).expect_err("different types");
    let mismatch = errors
        .iter()
        .find(|e| e.message.contains("Vec<Row>"))
        .expect("source row name");
    assert!(mismatch.message.contains("Vec<Record>"));
    assert!(!format!("{mismatch:?}").contains("__pkg_"));
}

#[test]
fn ownership_diagnostics_keep_the_original_borrow_location() {
    let root = app("borrow_labels", "mod properties", "");
    fs::write(
        root.join("src/properties.slime"),
        r#"fn first(a: [u32], n: u32) -> u32 { a[0usize] + n }
fn grow(mut v: Vec<u32>) -> u32 { v.push(9u32); 0u32 }
fn draw_properties() -> u32 {
    let mut v: Vec<u32> = Vec.new()
    v.push(7u32)
    first(v, grow(mut v))
}
"#,
    )
    .expect("properties source");
    let mut sources = SourceMap::new();
    let errors = compile_package_with_sources(&root, &CompilePkgOptions::default(), &mut sources)
        .expect_err("borrow overlaps mutation");
    let diagnostic = errors
        .iter()
        .find(|e| e.code.is_some_and(|c| c.as_str() == "E_ALIAS_CONFLICT"))
        .expect("loan conflict");
    let label = diagnostic
        .labels
        .iter()
        .find(|l| l.message.contains("borrow created"))
        .expect("borrow label");
    let (file, start, _) = sources.locate(label.span).expect("borrow source");
    let expected_source = source_name("client/src/properties.slime");
    assert_eq!(file.name(), expected_source.as_str());
    assert_eq!(start.line, 6);
    let message =
        slime_diagnostics::render_diagnostic_human(diagnostic, &sources, Default::default());
    assert!(
        message.contains("in function `draw_properties`"),
        "{message}"
    );
    assert!(
        !message.contains("file#") && !message.contains("__module_"),
        "{message}"
    );
}

#[test]
fn alias_static_methods_shadow_only_their_own_qualified_calls() {
    let root = app(
        "alias_static_override",
        r#"
        use dep.{Point as Original, Cmd as OriginalCmd}
        mod facade {
            use dep.{Point as Core, Cmd as CoreCmd}
            pub type Point = Core
            pub type Cmd = CoreCmd
            impl Point {
                pub fn make(n: u32) -> Point { Core.make(n + 10u32) }
                pub fn twice() -> Point { Self.make(2u32) }
            }
            impl Cmd { pub fn make() -> Cmd { CoreCmd.make(3u32) } }
        }
        use facade.{Point as P, Cmd}
        type Local = P
        pub fn run() -> u32 {
            let x: Original = P.make(1u32)
            let y: P = Original.make(2u32)
            let z = Local.make(3u32)
            let first = match Cmd.make() { Cmd.A(n) => n }
            let second = match OriginalCmd.make(4u32) { Cmd.A(n) => n }
            x.read() + y.read() + z.read() + facade.Point.twice().read() +
                P.fallback().read() + first + second
        }
        "#,
        r#"
        pub struct Point { pub x: u32 }
        impl Point {
            pub fn make(n: u32) -> Point { Point { x: n } }
            pub fn fallback() -> Point { Point.make(5u32) }
            pub fn read(self) -> u32 { self.x }
        }
        @copy pub enum Cmd { A(u32) }
        impl Cmd { pub fn make(n: u32) -> Cmd { Cmd.A(n) } }
        "#,
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("alias statics");
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("run", vec![]),
        Ok(Value::U32(11 + 2 + 13 + 12 + 5 + 3 + 4))
    );
}

#[test]
fn alias_duplicates_still_conflict_within_the_declaring_namespace() {
    for (case, impls) in [
        (
            "duplicate_alias_static",
            "impl P { fn make() {} }\nimpl P { fn make() {} }",
        ),
        ("alias_mixed", "impl P { fn make() {}\nfn make(self) {} }"),
        (
            "alias_receiver",
            "impl Point { fn read(self) {} }\nimpl P { fn read(self) {} }",
        ),
        (
            "original_duplicate",
            "impl Point { fn make() {}\nfn make() {} }",
        ),
    ] {
        let root = app(
            case,
            &format!("struct Point {{ x: u32 }}\ntype P = Point\n{impls}"),
            "",
        );
        let errors = compile_package(&root, &CompilePkgOptions::default()).expect_err("duplicate");
        assert!(
            errors
                .iter()
                .any(|d| d.code.is_some_and(|code| code.as_str() == "E0316")),
            "{case}: {errors:?}"
        );
    }
}
