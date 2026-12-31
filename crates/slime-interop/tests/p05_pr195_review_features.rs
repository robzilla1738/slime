//! Blind adversarial review tests for `validate_cargo_features` (PR #195).

use slime_interop::rust_bind::validate_cargo_features;

#[test]
fn rejects_injection_empty_whitespace_and_duplicates() {
    let invalid: &[&[&str]] = &[
        &[""],
        &[" "],
        &[" extra"],
        &["extra "],
        &[" extra "],
        &["\textra"],
        &["extra\t"],
        &["extra\n"],
        &["extra\r"],
        &["a b"],
        &["--offline"],
        &["--all-features"],
        &["-Zfoo"],
        &["-f"],
        &["extra;id"],
        &["extra|cat"],
        &["extra$(id)"],
        &["extra`id`"],
        &["extra\", evil = \"1"],
        &["extra'"],
        &["extra\\x"],
        &["extra\nevil = \"1\""],
        &["extra=1"],
        &["extra]"],
        &["extra,other"],
        &["extra#comment"],
        &[".."],
        &["a/../b"],
        &["a//b"],
        &["a/"],
        &["/a"],
        &["a::b"],
        &["a:"],
        &[":a"],
        &["extra", "extra"],
        &["a", "b", "a"],
    ];
    for case in invalid {
        assert!(
            validate_cargo_features(case).is_err(),
            "expected validate_cargo_features({case:?}) to return Err"
        );
    }
}

#[test]
fn accepts_valid_cargo_features() {
    let valid: &[&[&str]] = &[
        &[],
        &["extra"],
        &["rt", "sync", "time"],
        &["serde/derive"],
        &["std-alloc_1", "v1.0"],
    ];
    for case in valid {
        assert!(
            validate_cargo_features(case).is_ok(),
            "expected validate_cargo_features({case:?}) to succeed"
        );
    }
}

#[test]
fn documents_syntax_accepted_by_validator_but_suspect_for_cargo_cli() {
    let suspect = [
        "dep:foo",
        "a:b",
        "a/:b",
        "a:/b",
        "a/.",
        "a.",
        "a/b/c",
    ];
    let accepted: Vec<&str> = suspect
        .into_iter()
        .filter(|f| validate_cargo_features(&[*f]).is_ok())
        .collect();
    eprintln!("SUSPECT_ACCEPTED_BY_VALIDATOR={accepted:?}");
    assert!(
        accepted.is_empty(),
        "validate_cargo_features accepted non-CLI Cargo feature syntax: {accepted:?}"
    );
}
