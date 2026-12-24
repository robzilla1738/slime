//! Integration tests parsing every golden example in `examples/*.slime` with zero
//! diagnostics and verifying idempotent AST round-trips through `format_module`.

use std::fs;
use std::path::PathBuf;

use slime_diagnostics::{render_diagnostics_human, ColorMode, RenderConfig, SourceMap};
use slime_syntax::{format_module, parse};

fn repo_examples_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
}

#[test]
fn parses_and_round_trips_all_golden_examples() {
    let dir = repo_examples_dir();
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("examples directory should exist")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("slime"))
        .collect();
    entries.sort();
    assert!(
        !entries.is_empty(),
        "expected at least one .slime file in {}",
        dir.display()
    );

    let mut failures = Vec::new();
    for path in &entries {
        let src = fs::read_to_string(path).expect("example file should be readable");
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("?");
        let mut sm = SourceMap::new();
        let fid = sm.add_file(name, &src);

        let parsed1 = parse(fid, &src);
        if !parsed1.diagnostics.is_empty() {
            let rendered = render_diagnostics_human(
                parsed1.diagnostics.as_slice(),
                &sm,
                RenderConfig {
                    color: ColorMode::Never,
                    tab_width: 4,
                },
            );
            failures.push(format!("=== {name} (initial parse errors) ===\n{rendered}"));
            continue;
        }

        let formatted1 = format_module(&parsed1.module);
        let fid2 = sm.add_file(format!("{name}.fmt1"), &formatted1);
        let parsed2 = parse(fid2, &formatted1);
        if !parsed2.diagnostics.is_empty() {
            let rendered = render_diagnostics_human(
                parsed2.diagnostics.as_slice(),
                &sm,
                RenderConfig {
                    color: ColorMode::Never,
                    tab_width: 4,
                },
            );
            failures.push(format!(
                "=== {name} (re-parse after format failed) ===\n{rendered}\n--- formatted ---\n{formatted1}"
            ));
            continue;
        }

        let formatted2 = format_module(&parsed2.module);
        if formatted1 != formatted2 {
            failures.push(format!(
                "=== {name} (formatter not idempotent) ===\n--- fmt1 ---\n{formatted1}\n--- fmt2 ---\n{formatted2}"
            ));
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} example(s) failed parse/round-trip:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}
