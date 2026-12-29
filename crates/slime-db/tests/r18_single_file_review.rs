//! Compare full diagnostic records in CLI order. No checked input is run.
use slime_db::SlimeDb;
use slime_diagnostics::Diagnostic;
use slime_pkg::{Edition, TargetKind};

fn compare(path: &str, source: &str, target: TargetKind, edition: Edition) -> Vec<Diagnostic> {
    let mut editor = SlimeDb::new();
    let id = editor
        .set_file_with_edition(path, source, target, edition)
        .file;
    let mut expected = editor.diagnostics(id);
    slime_hir::check_unresolved_imports(editor.hir(id).expect("editor HIR"), &mut expected);
    let actual = SlimeDb::check_once(path, source, target, edition);
    assert_eq!(actual, expected, "{path}, {target:?}, edition {edition}");
    actual
}

#[test]
fn single_files_retain_diagnostics_across_editions_and_targets() {
    // Use repository paths and require each fixture to exist at compile time.
    macro_rules! sources {
        ($($path:literal),+ $(,)?) => {
            [$(($path, include_str!(concat!("../../../", $path)))),+]
        };
    }
    let cases = sources!(
        "apps/dispatch/server/dispatch.slime",
        "apps/slime_shop/server/main.slime",
        "apps/slime_editor/highlight.slime",
        "apps/lens/web/chart.slime",
        "crates/slime-cli/tests/fixtures/range_gpu.slime",
        "crates/slime-cli/tests/fixtures/v06_serde.slime",
        "examples/07_cpu_gpu.slime",
        "examples/01_hello_math.slime",
        "packages/priority_queue/tests/invalid/src/lib.slime",
        "packages/dispatch_score/src/lib.slime",
        "packages/uri_path/src/lib.slime",
        "std/assets.slime",
        "std/http.slime",
        "std/json.slime",
        "std/utf8.slime",
        "std/option.slime",
        "std/vec.slime",
    );
    for edition in [Edition::V04, Edition::V05] {
        for (path, source) in cases {
            compare(path, source, TargetKind::Native, edition);
            if source.contains("@gpu(") || source.contains("@cpu_gpu") {
                compare(path, source, TargetKind::Web, edition);
                let fragment = source.rsplit_once('}').expect("shader body").0;
                let diagnostics = compare(path, fragment, TargetKind::Native, edition);
                assert!(diagnostics.iter().any(Diagnostic::is_error), "{path}");
            }
        }
    }
}

#[test]
fn imports_suggestions_edition_warnings_and_asset_errors_are_observable() {
    for edition in [Edition::V04, Edition::V05] {
        let check = |source: &str| compare("review.slime", source, TargetKind::Native, edition);
        let imports =
            check("use absent.{left, right}\nuse other.*\npub fn value() -> u32 { 4u32 }");
        assert_eq!(imports.len(), 2, "{imports:?}");
        for diagnostic in imports {
            assert_eq!(diagnostic.code.expect("import code").as_str(), "E0211");
        }
        let typo = check("use absent.{f}\nfn count() -> i32 { let total = 1i32; totl }");
        assert!(typo.iter().any(|d| !d.suggestions.is_empty()), "{typo:?}");
        let last_code = typo.last().and_then(|d| d.code);
        assert_eq!(last_code.expect("last diagnostic code").as_str(), "E0211");
        let interpolation = check(r#"fn title() { let n = 1; let _ = "item {n}" }"#);
        let legacy_warning = interpolation
            .iter()
            .any(|d| d.code.is_some_and(|c| c.as_str() == "W0101"));
        assert_eq!(legacy_warning, edition == Edition::V04);
        assert!(check(r#"pub fn byte() -> u8 { embed("Cargo.toml")[0usize] }"#).is_empty());
        let missing = check(r#"pub fn byte() -> u8 { embed("absent.r18")[0usize] }"#);
        assert!(missing
            .iter()
            .any(|d| d.code.is_some_and(|c| c.as_str() == "E0333")));
    }
}
