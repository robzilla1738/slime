//! H12 structural guard: every owned source file stays at or below 1,500 lines,
//! parser and name resolution keep one folder per language form under `forms/`,
//! and the keyword token table has exactly one definition.

use std::fs;
use std::path::{Path, PathBuf};

const OWNED_CRATES: [&str; 2] = ["slime-syntax", "slime-hir"];
const FORMS: [&str; 5] = ["item", "type", "pattern", "statement", "expression"];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn line_count(path: &Path) -> usize {
    fs::read(path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

#[test]
fn no_owned_file_exceeds_1500_lines() {
    let root = workspace_root();
    let mut oversized = Vec::new();
    for krate in OWNED_CRATES {
        let dir = root.join("crates").join(krate);
        let mut files = Vec::new();
        files_under(&dir, &mut files);
        for path in files {
            let lines = line_count(&path);
            if lines > 1500 {
                oversized.push(format!(
                    "{}: {lines} lines",
                    path.strip_prefix(&root).unwrap_or(&path).display()
                ));
            }
        }
    }
    assert!(
        oversized.is_empty(),
        "files over 1,500 lines:\n{}",
        oversized.join("\n")
    );
}

#[test]
fn parser_and_name_resolution_have_one_folder_per_language_form() {
    let root = workspace_root();
    for krate in OWNED_CRATES {
        let forms = root.join("crates").join(krate).join("src").join("forms");
        for form in FORMS {
            let dir = forms.join(form);
            assert!(
                dir.is_dir(),
                "missing language form folder {}",
                dir.strip_prefix(&root).unwrap_or(&dir).display()
            );
            let has_rust = fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
                .filter_map(|e| e.ok())
                .any(|e| e.path().extension().and_then(|s| s.to_str()) == Some("rs"));
            assert!(has_rust, "{} has no Rust module", dir.display());
        }
    }
}

#[test]
fn keyword_token_table_has_one_definition() {
    let root = workspace_root();
    let src = root.join("crates").join("slime-syntax").join("src");
    let mut files = Vec::new();
    files_under(&src, &mut files);
    let mut definitions = Vec::new();
    for path in files {
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("read source");
        if text.contains("pub fn keyword(") {
            definitions.push(path.strip_prefix(&root).unwrap_or(&path).to_path_buf());
        }
    }
    assert_eq!(
        definitions,
        vec![PathBuf::from("crates/slime-syntax/src/token.rs")],
        "keyword token table must live only in token.rs"
    );
}
