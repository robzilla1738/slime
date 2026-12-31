//! Blind adversarial review tests for PR #515 (`E_BOUND_*` entries in `ERROR_CATALOG`).

use slime_diagnostics::{
    find_error_explanation, render_error_explanation_json, ERROR_CATALOG,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn collect_ebound_codes_from_bounds_src(dir: &Path, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).expect("read bounds dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_ebound_codes_from_bounds_src(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            let text = fs::read_to_string(&path).expect("read rust source");
            let mut rest = text.as_str();
            while let Some(pos) = rest.find("\"E_BOUND_") {
                let after = &rest[pos + 1..];
                if let Some(end) = after.find('"') {
                    let code = &after[..end];
                    if code
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    {
                        out.insert(code.to_owned());
                    }
                    rest = &after[end + 1..];
                } else {
                    break;
                }
            }
        }
    }
}

#[test]
fn every_ebound_code_is_registered_unique_ordered_and_complete() {
    let bounds_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .join("slime-mir")
        .join("src")
        .join("bounds");
    let mut emitted = BTreeSet::new();
    collect_ebound_codes_from_bounds_src(&bounds_dir, &mut emitted);
    assert_eq!(
        emitted.len(),
        16,
        "expected 16 E_BOUND_* codes in slime-mir/src/bounds/, got {emitted:?}"
    );

    let mut seen = BTreeSet::new();
    let mut ebound_in_order = Vec::new();
    for entry in ERROR_CATALOG {
        assert!(
            seen.insert(entry.code),
            "duplicate diagnostic code in ERROR_CATALOG: {}",
            entry.code
        );
        if entry.code.starts_with("E_BOUND_") {
            ebound_in_order.push(entry.code);
        }
    }

    let mut sorted = ebound_in_order.clone();
    sorted.sort_unstable();
    assert_eq!(
        ebound_in_order, sorted,
        "E_BOUND_* entries in ERROR_CATALOG must be in ascending alphabetical order"
    );

    for code in &emitted {
        let entry = find_error_explanation(code)
            .unwrap_or_else(|| panic!("find_error_explanation missing {code}"));
        assert_eq!(entry.code, code.as_str());
        assert!(!entry.phase.trim().is_empty(), "{code}: empty phase");
        assert!(!entry.summary.trim().is_empty(), "{code}: empty summary");
        assert!(!entry.fix.trim().is_empty(), "{code}: empty fix");
        assert!(!entry.failing.trim().is_empty(), "{code}: empty failing");
        assert!(!entry.fixed.trim().is_empty(), "{code}: empty fixed");
        let json = render_error_explanation_json(entry);
        assert!(json.contains(code.as_str()), "{code}: JSON missing code: {json}");
        assert!(json.contains("\"summary\""), "{code}: JSON missing summary: {json}");
        assert!(json.contains("\"fix\""), "{code}: JSON missing fix: {json}");
    }

    // Negative control: unknown E_BOUND code must not resolve.
    assert!(find_error_explanation("E_BOUND_DOES_NOT_EXIST").is_none());
}
