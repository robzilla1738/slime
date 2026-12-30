//! Keep input key inference local to the declared capability operations.
use slime_check::{check_module_with_edition, Edition};
use slime_diagnostics::SourceMap;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse_with_edition;

fn errors(source: &str, edition: Edition) -> Vec<String> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("input.slime", source);
    let parsed = parse_with_edition(file, source, edition);
    assert!(!parsed.diagnostics.has_errors(), "{source}");
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{source}");
    check_module_with_edition(&hir, edition)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.expect("diagnostic code").to_string())
        .collect()
}

#[test]
fn input_key_names_are_checked_in_library_code() {
    for edition in [Edition::V04, Edition::V05] {
        for method in ["pressed", "held", "released"] {
            for key in ["Space", "KeyW", "Left", "Enter", "Escape"] {
                let source = format!("fn read() -> bool uses {{ Input }} {{ Input.{method}(.{key}) }}");
                assert_eq!(errors(&source, edition), Vec::<String>::new(), "{source}");
                let app = format!("{source}\nfn main() -> bool uses {{ Input }} {{ read() }}");
                assert_eq!(errors(&app, edition), Vec::<String>::new(), "{app}");
                let missing = format!("{source}\nfn main() -> bool {{ read() }}");
                let codes = errors(&missing, edition);
                assert!(!codes.is_empty() && codes.iter().all(|c| c == "E0315"), "{missing}: {codes:?}");
            }
        }
    }
}

#[test]
fn no_implicit_keys_outside_the_input_contract() {
    for source in [
        "fn read() -> bool uses { Input } { Input.pressed(.Spcae) }",
        "fn read() -> bool uses { Input } { Input.released(.Space(0)) }",
        "fn read() { let _ = .Space }",
        "fn read() -> u16 { .Space }",
    ] {
        assert!(errors(source, Edition::V05).iter().any(|c| c == "E0305"), "{source}");
    }
}
