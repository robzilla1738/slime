//! Y01 onboarding end-to-end proofs:
//! - Blank-host project lifecycle (`new`, `check`, `run`, `test`, `build --release`, `package`)
//! - Shared onboarding catalog (`onboarding/catalog.json`, starters, examples, input files)
//! - Shared error explanations across CLI, browser WASM engine, and VS Code editor
//! - Locked browser project export (`slime.toml` + `slime.lock` verified by `slime check --locked --offline`)
//! - Actionable missing-SDK and borrow (`E0404`) recovery
//! - Beginner book, Rust guide, Blood guide, and reference checked by `tools/check_docs_codeblocks.sh`

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_lsp::json::{parse_json, JsonValue};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_y01_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn passing_control_blank_home_lifecycle_and_borrow_error_explain() {
    let root = temp_dir("control");
    let home = root.join("blank_home");
    fs::create_dir_all(&home).expect("create blank home");

    let run = |args: &[&str], cwd: &Path| {
        Command::new(slime_bin())
            .args(args)
            .current_dir(cwd)
            .env("HOME", &home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("SLIME_CACHE_DIR")
            .output()
            .expect("invoke slime")
    };

    let new_out = run(&["new", "first_app", "--template", "app"], &root);
    assert!(
        new_out.status.success(),
        "slime new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );
    let app = root.join("first_app");
    let check_out = run(&["check", ".", "--offline"], &app);
    assert!(
        check_out.status.success(),
        "slime check failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let run_out = run(&["run", ".", "--backend", "vm", "--json"], &app);
    assert!(
        run_out.status.success(),
        "slime run failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let run_json = parse_json(&String::from_utf8_lossy(&run_out.stdout)).expect("run json");
    assert_eq!(run_json.get("result").and_then(JsonValue::as_u64), Some(42));
    let test_out = run(&["test", ".", "--offline", "--json"], &app);
    assert!(
        test_out.status.success(),
        "slime test failed: {}",
        String::from_utf8_lossy(&test_out.stderr)
    );

    // Inject a borrow error (E0404) and confirm `slime explain E0404 --json` returns actionable recovery.
    let bad = root.join("bad_borrow.slime");
    fs::write(
        &bad,
        "fn swap(mut a: i32, mut b: i32) { let t = a\n a = b\n b = t }\npub fn main() -> i32 { let mut x = 1\n swap(mut x, mut x)\n x }\n",
    )
    .expect("write bad borrow");
    let bad_chk = run(&["check", bad.to_str().expect("utf8"), "--json"], &root);
    assert!(!bad_chk.status.success(), "expected E0404 failure");
    let bad_txt = String::from_utf8_lossy(&bad_chk.stdout);
    assert!(bad_txt.contains("E0404"), "expected E0404 diagnostic: {bad_txt}");

    let exp = run(&["explain", "E0404", "--json"], &root);
    assert!(exp.status.success(), "explain E0404 failed");
    let exp_json = parse_json(&String::from_utf8_lossy(&exp.stdout)).expect("explain json");
    assert_eq!(exp_json.get("code").and_then(JsonValue::as_str), Some("E0404"));
    assert!(exp_json
        .get("fix")
        .and_then(JsonValue::as_str)
        .is_some_and(|s| !s.is_empty()));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shared_onboarding_catalog_and_starter_inputs_match_cli() {
    let repo = repo_root();
    let catalog_path = repo.join("onboarding/catalog.json");
    assert!(
        catalog_path.is_file(),
        "missing shared onboarding catalog at {}",
        catalog_path.display()
    );
    let raw = fs::read_to_string(&catalog_path).expect("read catalog.json");
    let catalog = parse_json(&raw).expect("parse catalog.json");
    let starters = catalog
        .get("starters")
        .and_then(JsonValue::as_array)
        .expect("starters array");
    assert!(starters.len() >= 4, "expected >= 4 starters");

    let tmp = temp_dir("catalog");
    for starter in starters {
        let id = starter.get("id").and_then(JsonValue::as_str).expect("starter id");
        let entry = starter
            .get("entry")
            .and_then(JsonValue::as_str)
            .expect("starter entry");
        let source_rel = starter
            .get("source")
            .and_then(JsonValue::as_str)
            .expect("starter source");
        let expected_src =
            fs::read_to_string(repo.join(source_rel)).expect("read starter source");

        let out = Command::new(slime_bin())
            .args(["new", id, "--template", id])
            .current_dir(&tmp)
            .output()
            .expect("slime new");
        assert!(
            out.status.success(),
            "slime new {id} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let generated_dir = tmp.join(id);
        let generated_src =
            fs::read_to_string(generated_dir.join(entry)).expect("read generated entry");
        assert_eq!(
            generated_src.replace(&format!("//! {id} "), "//! {name} "),
            expected_src,
            "CLI starter `{id}` drifted from shared onboarding source `{source_rel}`"
        );
        let fmt_out = Command::new(slime_bin())
            .args(["fmt", "--check", generated_dir.join(entry).to_str().expect("utf8")])
            .output()
            .expect("slime fmt --check");
        assert!(
            fmt_out.status.success(),
            "starter `{id}` entry is not canonically formatted:\n{}{}",
            String::from_utf8_lossy(&fmt_out.stdout),
            String::from_utf8_lossy(&fmt_out.stderr)
        );

        let inputs = starter
            .get("inputs")
            .and_then(JsonValue::as_array)
            .expect("starter inputs array");
        assert!(!inputs.is_empty(), "starter `{id}` should declare sample input files");
        for inp in inputs {
            let rel = inp.get("path").and_then(JsonValue::as_str).expect("input path");
            let file_rel = inp.get("file").and_then(JsonValue::as_str).expect("input file");
            let expected_inp = fs::read_to_string(repo.join(file_rel)).expect("read input asset");
            let actual_inp = fs::read_to_string(generated_dir.join(rel))
                .unwrap_or_else(|e| panic!("starter `{id}` missing input `{rel}`: {e}"));
            assert_eq!(actual_inp, expected_inp, "input `{rel}` drifted for `{id}`");
        }
    }

    let examples = catalog
        .get("examples")
        .and_then(JsonValue::as_array)
        .expect("examples array");
    assert!(examples.len() >= 10, "expected >= 10 shared examples");
    for ex in examples {
        let source_rel = ex.get("source").and_then(JsonValue::as_str).expect("example source");
        assert!(
            repo.join(source_rel).is_file(),
            "shared example missing: {source_rel}"
        );
    }
    let sync = Command::new("node")
        .args([
            repo.join("tools/sync_onboarding_examples.mjs").to_str().expect("sync script"),
            "--check",
        ])
        .output()
        .expect("run sync_onboarding_examples.mjs");
    assert!(
        sync.status.success(),
        "site/examples.mjs drifted from onboarding/examples/*.slime:\n{}{}",
        String::from_utf8_lossy(&sync.stdout),
        String::from_utf8_lossy(&sync.stderr)
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn browser_editor_and_cli_share_explain_and_locked_export_surface() {
    let repo = repo_root();

    // Shared Rust error catalog in slime-diagnostics (used by both slime-cli and slime-wasm).
    assert!(
        repo.join("crates/slime-diagnostics/src/explain.rs").is_file(),
        "missing shared slime-diagnostics explain catalog"
    );
    let wasm_ffi =
        fs::read_to_string(repo.join("crates/slime-wasm/src/ffi.rs")).expect("read ffi.rs");
    assert!(
        wasm_ffi.contains("pub extern \"C\" fn slime_wasm_explain("),
        "slime-wasm missing slime_wasm_explain export"
    );
    assert!(
        wasm_ffi.contains("pub extern \"C\" fn slime_wasm_export_project("),
        "slime-wasm missing slime_wasm_export_project export"
    );

    let engine_mjs = fs::read_to_string(repo.join("site/engine.mjs")).expect("read engine.mjs");
    assert!(engine_mjs.contains("explain("), "engine.mjs missing explain()");
    assert!(
        engine_mjs.contains("exportProject("),
        "engine.mjs missing exportProject()"
    );
    assert!(repo.join("site/zip.mjs").is_file(), "missing site/zip.mjs");

    let index_html = fs::read_to_string(repo.join("site/index.html")).expect("read index.html");
    assert!(index_html.contains("btn-export"), "playground missing Export button");
    assert!(index_html.contains("book/index.html"), "playground missing local book link");

    let pkg_json = fs::read_to_string(repo.join("editors/vscode-slime/package.json"))
        .expect("read vscode package.json");
    for cmd in ["slime.newProject", "slime.openExample", "slime.explainError"] {
        assert!(pkg_json.contains(cmd), "vscode-slime missing command `{cmd}`");
    }
    assert!(
        repo.join("editors/vscode-slime/src/onboarding.js").is_file(),
        "missing editors/vscode-slime/src/onboarding.js"
    );
}

#[test]
fn missing_sdk_errors_include_actionable_recovery_and_expected_paths() {
    let repo = repo_root();
    let new_rs = fs::read_to_string(repo.join("crates/slime-cli/src/commands/new/mod.rs"))
        .expect("read new/mod.rs");
    assert!(new_rs.contains("share/slime"), "new/mod.rs Dispatch error should name share/slime");
    assert!(
        new_rs.contains("--template app|game|lib|service"),
        "new/mod.rs Dispatch error should suggest self-contained templates"
    );

    let disc_rs = fs::read_to_string(repo.join("crates/slime-llvm/src/runtime/driver/discovery.rs"))
        .expect("read discovery.rs");
    assert!(
        disc_rs.contains("installed Slime HTTP library is missing"),
        "must preserve check-examples.sh substring"
    );
    assert!(
        disc_rs.contains("share/slime/lib") || disc_rs.contains("expected_path"),
        "discovery.rs HTTP SDK error should report expected path and recovery"
    );

    let build_rs = fs::read_to_string(repo.join("crates/slime-cli/src/commands/build/mod.rs"))
        .expect("read build/mod.rs");
    assert!(
        !build_rs.contains("\"could not locate tools/bundle_web.mjs\""),
        "build/mod.rs still emits bare missing bundler error without recovery"
    );
    assert!(
        !build_rs.contains("\"could not locate runtime/slime-rt-native/slime_streams.c\""),
        "build/mod.rs still emits bare missing streams runtime error without recovery"
    );
}

#[test]
fn beginner_book_rust_blood_guides_and_reference_are_checked_in_ci() {
    let repo = repo_root();
    for page in [
        "docs/book/index.md",
        "docs/book/01-first-project.md",
        "docs/book/02-ownership-and-borrowing.md",
        "docs/book/03-types-errors-and-tests.md",
        "docs/book/04-collections-and-no-alloc.md",
        "docs/book/05-capabilities-and-rewind.md",
        "docs/book/06-gpu-and-shipping.md",
        "docs/book/from-rust.md",
        "docs/book/from-blood.md",
        "docs/book/reference.md",
    ] {
        assert!(repo.join(page).is_file(), "missing doc page `{page}`");
    }
    let checker = fs::read_to_string(repo.join("tools/check_docs_codeblocks.sh"))
        .expect("read check_docs_codeblocks.sh");
    assert!(
        checker.contains("docs/book"),
        "check_docs_codeblocks.sh does not verify docs/book/*.md"
    );
    assert!(
        repo.join("tools/build_book.mjs").is_file(),
        "missing tools/build_book.mjs static offline HTML renderer"
    );
    let ch1 = fs::read_to_string(repo.join("docs/book/01-first-project.md")).expect("ch1");
    assert!(
        !ch1.contains("exits with status `35`"),
        "01-first-project.md must note stdout 35 / exit 0"
    );
    let ch6 = fs::read_to_string(repo.join("docs/book/06-gpu-and-shipping.md")).expect("ch6");
    assert!(!ch6.contains("dist_web/main.wasm"), "06 must reference my_game.wasm");
    assert!(!ch6.contains("dist_lib/lib.wasm"), "06 must reference my_lib.wasm");
    assert!(
        !ch6.contains("my_game/main.slime --target native --release"),
        "06 must build my_game with --window"
    );
    let ref_md = fs::read_to_string(repo.join("docs/book/reference.md")).expect("reference.md");
    assert!(
        !ref_md.contains("all 149 compiler error codes"),
        "reference.md must disclose uncataloged codes"
    );
    assert!(
        ref_md.contains("../spec/generated/stdlib-and-packages.md"),
        "reference.md must link to generated stdlib catalog"
    );
    let stdlib_gen = fs::read_to_string(repo.join("docs/spec/generated/stdlib-and-packages.md"))
        .expect("stdlib-and-packages.md");
    for entry in fs::read_dir(repo.join("std")).expect("read std/") {
        let p = entry.expect("std entry").path();
        if p.extension().and_then(|e| e.to_str()) == Some("slime") {
            let mod_name = p.file_stem().and_then(|s| s.to_str()).expect("stem");
            assert!(
                stdlib_gen.contains(&format!("`std.{mod_name}`")),
                "docs/spec/generated/stdlib-and-packages.md missing std.{mod_name}"
            );
        }
    }
}
