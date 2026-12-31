//! L12 integration tests: mixed 0.4/2026/0.5 edition workspaces, compiler-version
//! independence, previewable idempotent migration, char-literal escape scanning,
//! and refusal of ambiguous semantic changes.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l12_{label}_{}_{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

#[test]
fn mixed_v04_legacy2026_and_v05_workspace_links_and_preserves_per_file_semantics() {
    let root = temp_dir("mixed_ws");
    fs::create_dir_all(root.join("dep04/src")).expect("mkdir dep04");
    fs::create_dir_all(root.join("dep26/src")).expect("mkdir dep26");
    fs::create_dir_all(root.join("app05/src")).expect("mkdir app05");

    // Virtual workspace manifest must NOT leak an edition into members.
    fs::write(
        root.join("slime.toml"),
        "[workspace]\nmembers = [\"dep04\", \"dep26\", \"app05\"]\n",
    )
    .expect("write workspace manifest");

    fs::write(
        root.join("dep04/slime.toml"),
        "[package]\nname = \"dep04\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep04 manifest");
    fs::write(
        root.join("dep04/src/lib.slime"),
        "pub fn literal_tag(val: i32) -> str {\n    let _ = val\n    \"{val}\"\n}\n",
    )
    .expect("write dep04 lib");

    fs::write(
        root.join("dep26/slime.toml"),
        "[package]\nname = \"dep26\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep26 manifest");
    fs::write(
        root.join("dep26/src/lib.slime"),
        "pub fn legacy_brace(x: i32) -> str {\n    let _ = x\n    \"{x}-2026\"\n}\n",
    )
    .expect("write dep26 lib");

    fs::write(
        root.join("app05/slime.toml"),
        "[package]\nname = \"app05\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[dependencies]\ndep04 = { path = \"../dep04\" }\ndep26 = { path = \"../dep26\" }\n\n[[bin]]\nname = \"app05\"\npath = \"src/main.slime\"\n",
    )
    .expect("write app05 manifest");
    fs::write(
        root.join("app05/src/main.slime"),
        "use dep04.{literal_tag}\nuse dep26.{legacy_brace}\n\npub fn main() -> i32 uses { Console } {\n    let n = 42i32\n    let a = literal_tag(n)\n    let b = legacy_brace(n)\n    assert a == \"{{val}}\"\n    assert b == \"{{x}}-2026\"\n    let msg = \"{n}:{a}:{b}\"\n    assert msg == \"42:{{val}}:{{x}}-2026\"\n    0\n}\n",
    )
    .expect("write app05 main");

    let check = Command::new(slime_bin())
        .args(["check", root.join("app05").to_str().expect("app05 utf8")])
        .output()
        .expect("check app05");
    assert!(
        check.status.success(),
        "mixed-edition check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );

    let run = Command::new(slime_bin())
        .args([
            "run",
            root.join("app05").to_str().expect("app05 utf8"),
            "--backend",
            "vm",
            "--no-record",
        ])
        .output()
        .expect("run app05");
    assert!(
        run.status.success(),
        "mixed-edition vm run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn compiler_version_requirement_is_independent_of_language_edition() {
    let root = temp_dir("version_indep");
    fs::create_dir_all(root.join("ok/src")).expect("mkdir ok");
    fs::create_dir_all(root.join("future/src")).expect("mkdir future");

    fs::write(
        root.join("ok/slime.toml"),
        "[package]\nname = \"ok_ver\"\nversion = \"2.3.4\"\nedition = \"0.4\"\nslime = \">=0.0.1\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write ok manifest");
    fs::write(
        root.join("ok/src/lib.slime"),
        "pub fn one() -> i32 { 1 }\n",
    )
    .expect("write ok lib");
    let ok = Command::new(slime_bin())
        .args(["check", root.join("ok").to_str().expect("ok utf8")])
        .output()
        .expect("check ok");
    assert!(
        ok.status.success(),
        "expected valid slime requirement to pass: {}{}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );

    fs::write(
        root.join("future/slime.toml"),
        "[package]\nname = \"future_ver\"\nversion = \"0.1.0\"\nedition = \"0.5\"\nslime = \"9.9.9\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write future manifest");
    fs::write(
        root.join("future/src/lib.slime"),
        "pub fn one() -> i32 { 1 }\n",
    )
    .expect("write future lib");
    let bad = Command::new(slime_bin())
        .args(["check", root.join("future").to_str().expect("future utf8")])
        .output()
        .expect("check future");
    assert!(!bad.status.success(), "expected slime = 9.9.9 to fail");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&bad.stdout),
        String::from_utf8_lossy(&bad.stderr)
    );
    assert!(
        combined.contains("9.9.9") && combined.contains(env!("CARGO_PKG_VERSION")),
        "expected version mismatch naming 9.9.9 and current compiler version, got:\n{combined}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_migration_is_previewable_idempotent_handles_unicode_char_escape_and_preserves_behavior() {
    let root = temp_dir("mig_v05");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    let manifest = root.join("slime.toml");
    let src_path = root.join("src/main.slime");

    fs::write(
        &manifest,
        "[package]\nname = \"mig04\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"mig04\"\npath = \"src/main.slime\"\n",
    )
    .expect("write manifest");
    let original = concat!(
        "/* {comment} */\n",
        "pub fn label(foo: i32) -> str {\n",
        "    let _ = foo\n",
        "    let c = '\\u{7b}'\n",
        "    assert c == '{'\n",
        "    let raw = r\"{raw}\"\n",
        "    assert raw == \"{raw}\"\n",
        "    \"after {foo}\"\n",
        "}\n",
        "pub fn say() {\n",
        "    println(label(7))\n",
        "}\n",
        "pub fn main() -> i32 {\n",
        "    assert label(7) == \"after {foo}\"\n",
        "    say()\n",
        "    0\n",
        "}\n",
    );
    fs::write(&src_path, original).expect("write source");

    // Baseline runs cleanly under edition 0.4.
    let before = Command::new(slime_bin())
        .args(["run", root.to_str().expect("root utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run before");
    assert!(
        before.status.success(),
        "0.4 baseline failed: {}{}",
        String::from_utf8_lossy(&before.stdout),
        String::from_utf8_lossy(&before.stderr)
    );

    // Wrong --expect-sha256 must refuse to write.
    let stale = Command::new(slime_bin())
        .args([
            "fix",
            src_path.to_str().expect("src utf8"),
            "--edition",
            "0.5",
            "--expect-sha256",
            "0000000000000000000000000000000000000000000000000000000000000000",
        ])
        .output()
        .expect("stale fix");
    assert!(!stale.status.success(), "expected stale sha256 refusal");
    assert_eq!(fs::read_to_string(&src_path).expect("read src"), original);

    // --plan must preview edits without changing disk bytes.
    let plan = Command::new(slime_bin())
        .args([
            "fix",
            src_path.to_str().expect("src utf8"),
            "--plan",
            "--edition",
            "0.5",
            "--json",
        ])
        .output()
        .expect("plan fix");
    assert!(
        plan.status.success(),
        "plan failed: {}{}",
        String::from_utf8_lossy(&plan.stdout),
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan_out = String::from_utf8_lossy(&plan.stdout);
    assert!(plan_out.contains("\"plan\":true") && plan_out.contains("\"changed\":true"), "{plan_out}");
    assert_eq!(fs::read_to_string(&src_path).expect("read src"), original, "--plan mutated file");

    // Apply migration.
    let applied = Command::new(slime_bin())
        .args(["fix", src_path.to_str().expect("src utf8"), "--edition", "0.5"])
        .output()
        .expect("apply fix");
    assert!(
        applied.status.success(),
        "apply failed: {}{}",
        String::from_utf8_lossy(&applied.stdout),
        String::from_utf8_lossy(&applied.stderr)
    );
    let rewritten = fs::read_to_string(&src_path).expect("read rewritten");
    assert!(rewritten.contains("\"after {{foo}}\""), "got:\n{rewritten}");
    assert!(rewritten.contains("r\"{raw}\""), "raw string must stay unescaped:\n{rewritten}");
    assert!(rewritten.contains("/* {comment} */"), "comment must stay unescaped:\n{rewritten}");
    assert!(
        rewritten.contains("pub fn say() uses { Console }"),
        "missing Console:\n{rewritten}\nstdout: {}\nstderr: {}\nplan: {plan_out}",
        String::from_utf8_lossy(&applied.stdout),
        String::from_utf8_lossy(&applied.stderr),
    );

    // Bump manifest to 0.5 and verify exact runtime behavior matches 0.4 baseline.
    fs::write(
        &manifest,
        "[package]\nname = \"mig04\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"mig04\"\npath = \"src/main.slime\"\n",
    )
    .expect("bump manifest");
    let after = Command::new(slime_bin())
        .args(["run", root.to_str().expect("root utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run after");
    assert!(
        after.status.success(),
        "0.5 run failed: {}{}",
        String::from_utf8_lossy(&after.stdout),
        String::from_utf8_lossy(&after.stderr)
    );
    assert_eq!(after.stdout, before.stdout, "stdout changed across edition migration");

    // Re-running --edition 0.5 must be strictly idempotent (0 edits).
    let second = Command::new(slime_bin())
        .args(["fix", src_path.to_str().expect("src utf8"), "--edition", "0.5", "--json"])
        .output()
        .expect("second fix");
    assert!(second.status.success());
    let second_out = String::from_utf8_lossy(&second.stdout);
    assert!(
        second_out.contains("\"changed\":false") && second_out.contains("\"edition_edits\":0"),
        "expected idempotent no-op, got: {second_out}"
    );
    assert_eq!(fs::read_to_string(&src_path).expect("read second"), rewritten);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ambiguous_edition_downgrade_is_refused_and_double_brace_upgrade_warns() {
    let root = temp_dir("ambig");
    fs::create_dir_all(root.join("v05/src")).expect("mkdir v05");
    fs::create_dir_all(root.join("v05_esc/src")).expect("mkdir v05_esc");
    fs::create_dir_all(root.join("v04_dbl/src")).expect("mkdir v04_dbl");

    fs::write(
        root.join("v05/slime.toml"),
        "[package]\nname = \"v05\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write v05 manifest");
    let interp_file = root.join("v05/src/lib.slime");
    let interp_src = "pub fn fmt_n(n: i32) -> String { \"n={n}\" }\n";
    fs::write(&interp_file, interp_src).expect("write interp");

    let down_interp = Command::new(slime_bin())
        .args(["fix", interp_file.to_str().expect("interp utf8"), "--edition", "0.4"])
        .output()
        .expect("downgrade interp");
    assert!(!down_interp.status.success(), "expected downgrade refusal for interpolation");
    let err1 = String::from_utf8_lossy(&down_interp.stderr);
    assert!(err1.contains("ambiguous edition downgrade"), "unexpected stderr: {err1}");
    assert_eq!(fs::read_to_string(&interp_file).expect("read interp"), interp_src);

    fs::write(
        root.join("v05_esc/slime.toml"),
        "[package]\nname = \"v05_esc\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write v05_esc manifest");
    let esc_file = root.join("v05_esc/src/lib.slime");
    let esc_src = "pub fn lit() -> str { \"{{ok}}\" }\n";
    fs::write(&esc_file, esc_src).expect("write esc");

    let down_esc = Command::new(slime_bin())
        .args(["fix", esc_file.to_str().expect("esc utf8"), "--edition", "0.4"])
        .output()
        .expect("downgrade escaped braces");
    assert!(!down_esc.status.success(), "expected downgrade refusal for escaped braces");
    let err2 = String::from_utf8_lossy(&down_esc.stderr);
    assert!(err2.contains("ambiguous edition downgrade"), "unexpected stderr: {err2}");
    assert_eq!(fs::read_to_string(&esc_file).expect("read esc"), esc_src);

    fs::write(
        root.join("v04_dbl/slime.toml"),
        "[package]\nname = \"v04_dbl\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write v04_dbl manifest");
    let dbl_file = root.join("v04_dbl/src/lib.slime");
    fs::write(&dbl_file, "pub fn dbl() -> str { \"{{two}}\" }\n").expect("write dbl");

    let up_dbl = Command::new(slime_bin())
        .args(["fix", dbl_file.to_str().expect("dbl utf8"), "--edition", "0.5"])
        .output()
        .expect("upgrade double brace");
    assert!(up_dbl.status.success(), "stderr: {}", String::from_utf8_lossy(&up_dbl.stderr));
    let dbl_after = fs::read_to_string(&dbl_file).expect("read dbl after");
    assert!(dbl_after.contains("r\"{{two}}\""), "expected raw string rewrite, got:\n{dbl_after}");
    let dbl_idem = Command::new(slime_bin())
        .args(["fix", dbl_file.to_str().expect("dbl utf8"), "--edition", "0.5", "--json"])
        .output()
        .expect("idempotent double brace");
    assert!(dbl_idem.status.success());
    let dbl_idem_out = String::from_utf8_lossy(&dbl_idem.stdout);
    assert!(
        dbl_idem_out.contains("\"changed\":false") && dbl_idem_out.contains("\"edition_edits\":0"),
        "raw string rewrite must be idempotent:\n{dbl_idem_out}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_migration_escapes_submodule_and_preserves_cross_package_constants() {
    let root = temp_dir("submod_xpkg");
    fs::create_dir_all(root.join("dep/src")).expect("mkdir dep");
    fs::create_dir_all(root.join("app/src")).expect("mkdir app");

    fs::write(
        root.join("dep/slime.toml"),
        "[package]\nname = \"dep_consts\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep manifest");
    fs::write(
        root.join("dep/src/lib.slime"),
        "pub const NONE: u32 = 99u32\npub struct Msg { pub id: u32 }\n",
    )
    .expect("write dep lib");

    fs::write(
        root.join("app/slime.toml"),
        "[package]\nname = \"submod_app\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[dependencies]\ndep_consts = { path = \"../dep\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write app manifest");
    fs::write(
        root.join("app/src/lib.slime"),
        "use dep_consts.{NONE, Msg}\npub mod wire\npub fn make_tag(x: u32) -> u32 {\n    if x == 0u32 { NONE } else { x }\n}\npub fn wrap(id: u32) -> Msg { Msg { id: id } }\n",
    )
    .expect("write app lib");
    fs::write(
        root.join("app/src/wire.slime"),
        "pub fn encode(m: Msg) -> str {\n    let _ = m.id\n    \"{\\\"generation\\\":\"\n}\n",
    )
    .expect("write wire submodule");

    let base = Command::new(slime_bin())
        .args(["check", root.join("app").to_str().expect("app utf8")])
        .output()
        .expect("check base");
    assert!(
        base.status.success(),
        "0.4 base check failed: {}{}",
        String::from_utf8_lossy(&base.stdout),
        String::from_utf8_lossy(&base.stderr)
    );

    let fix = Command::new(slime_bin())
        .args(["fix", root.join("app").to_str().expect("app utf8"), "--edition", "0.5"])
        .output()
        .expect("fix app");
    assert!(
        fix.status.success(),
        "fix app failed: {}{}",
        String::from_utf8_lossy(&fix.stdout),
        String::from_utf8_lossy(&fix.stderr)
    );

    let lib_after = fs::read_to_string(root.join("app/src/lib.slime")).expect("read lib");
    let wire_after = fs::read_to_string(root.join("app/src/wire.slime")).expect("read wire");
    assert!(
        lib_after.contains("if x == 0u32 { NONE }"),
        "imported constant NONE was corrupted:\n{lib_after}"
    );
    assert!(
        wire_after.contains("\"{{\\\"generation\\\":\""),
        "submodule brace was not escaped:\n{wire_after}"
    );

    fs::write(
        root.join("app/slime.toml"),
        "[package]\nname = \"submod_app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[dependencies]\ndep_consts = { path = \"../dep\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("bump app manifest");
    let after = Command::new(slime_bin())
        .args(["check", root.join("app").to_str().expect("app utf8")])
        .output()
        .expect("check v05");
    assert!(
        after.status.success(),
        "0.5 check failed after migration: {}{}",
        String::from_utf8_lossy(&after.stdout),
        String::from_utf8_lossy(&after.stderr)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_migration_handles_deep_else_if_chain_without_stack_overflow() {
    let root = temp_dir("deep_elseif");
    let dep = root.join("dep");
    let app = root.join("app");
    fs::create_dir_all(dep.join("src")).expect("mkdir dep src");
    fs::create_dir_all(app.join("src")).expect("mkdir app src");
    // Include a path dependency so `SlimeDb::load_package` spawns parallel workers.
    fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"deep_dep\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep manifest");
    fs::write(
        dep.join("src/lib.slime"),
        "pub fn marker() -> u8 { 123u8 }\n",
    )
    .expect("write dep lib");
    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"deep_elseif\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ndeep_dep = { path = \"../dep\" }\n\n[[bin]]\nname = \"deep_elseif\"\npath = \"src/main.slime\"\n",
    )
    .expect("write manifest");
    let mut src = String::from("use deep_dep.{marker}\nfn push_ascii(mut s: String, ch: u8) {\n    if ch == 123u8 { s.push_str(\"{\") }\n    else if ch == 125u8 { s.push_str(\"}\") }\n");
    for code in 48u8..120u8 {
        src.push_str(&format!("    else if ch == {code}u8 {{ s.push_str(\"x\") }}\n"));
    }
    src.push_str("}\npub fn main() -> i32 {\n    let mut s = String.new()\n    push_ascii(mut s, marker())\n    push_ascii(mut s, 125u8)\n    assert s.as_str() == \"{}\"\n    0\n}\n");
    fs::write(app.join("src/main.slime"), &src).expect("write main");

    let fix = Command::new(slime_bin())
        .args(["fix", app.to_str().expect("app utf8"), "--edition", "0.5"])
        .output()
        .expect("fix deep elseif");
    assert!(
        fix.status.success(),
        "deep else-if migration failed (rc={:?}):\nstdout: {}\nstderr: {}",
        fix.status.code(),
        String::from_utf8_lossy(&fix.stdout),
        String::from_utf8_lossy(&fix.stderr)
    );
    let rewritten = fs::read_to_string(app.join("src/main.slime")).expect("read rewritten");
    assert!(rewritten.contains("s.push_str(\"{{\")"), "got:\n{rewritten}");
    assert!(rewritten.contains("s.push_str(\"}}\")"), "got:\n{rewritten}");

    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"deep_elseif\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[dependencies]\ndeep_dep = { path = \"../dep\" }\n\n[[bin]]\nname = \"deep_elseif\"\npath = \"src/main.slime\"\n",
    )
    .expect("bump manifest");
    let run = Command::new(slime_bin())
        .args(["run", app.to_str().expect("app utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run migrated deep elseif");
    assert!(
        run.status.success(),
        "migrated deep else-if vm run failed: {}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn loop_label_before_string_escapes_braces_in_04_to_05() {
    let root = temp_dir("loop_label");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    let manifest = root.join("slime.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"lbl_app\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"lbl_app\"\npath = \"src/main.slime\"\n",
    )
    .expect("write manifest");
    fs::write(
        root.join("src/main.slime"),
        "pub fn main() -> i32 {\n    let x = 1\n    let _ = x\n    'outer: loop {\n        let s = \"hi {x}\"\n        assert s == \"hi {x}\"\n        break 'outer\n    }\n    0\n}\n",
    )
    .expect("write main");

    let fix = Command::new(slime_bin())
        .args(["fix", root.to_str().expect("root utf8"), "--edition", "0.5"])
        .output()
        .expect("fix loop label");
    assert!(fix.status.success(), "stderr: {}", String::from_utf8_lossy(&fix.stderr));
    let out = fs::read_to_string(root.join("src/main.slime")).expect("read main");
    assert!(out.contains("let s = \"hi {{x}}\""), "got:\n{out}");
    assert!(out.contains("assert s == \"hi {{x}}\""), "got:\n{out}");

    fs::write(
        &manifest,
        "[package]\nname = \"lbl_app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"lbl_app\"\npath = \"src/main.slime\"\n",
    )
    .expect("bump manifest");
    let run = Command::new(slime_bin())
        .args(["run", root.to_str().expect("root utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run loop label");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pkg_fix_reports_mir_no_alloc_error_when_linked_entry_runs() {
    let root = temp_dir("linked_mir");
    fs::create_dir_all(root.join("dep/src")).expect("mkdir dep");
    fs::create_dir_all(root.join("app/src")).expect("mkdir app");
    fs::write(
        root.join("dep/slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write dep manifest");
    fs::write(root.join("dep/src/lib.slime"), "pub fn val() -> i32 { 7 }\n").expect("write dep lib");
    fs::write(
        root.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write app manifest");
    fs::write(
        root.join("app/src/lib.slime"),
        "use dep.{val}\n@no_alloc pub fn bad() -> Vec<i32> {\n    let mut v: Vec<i32> = Vec.new()\n    v.push(val())\n    v\n}\n",
    )
    .expect("write app lib");

    let fix = Command::new(slime_bin())
        .args(["fix", root.join("app").to_str().expect("app utf8"), "--plan", "--json"])
        .output()
        .expect("fix plan app");
    let stdout = String::from_utf8_lossy(&fix.stdout);
    assert!(
        !fix.status.success() && !stdout.contains("\"errors_before\":0"),
        "linked MIR error was hidden (exit {:?}):\nstdout: {stdout}\nstderr: {}",
        fix.status.code(),
        String::from_utf8_lossy(&fix.stderr)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v04_to_v05_propagates_console_across_submodules() {
    let root = temp_dir("submod_console");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    let manifest = root.join("slime.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"con_pkg\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write manifest");
    fs::write(
        root.join("src/lib.slime"),
        "pub mod helper\npub fn run_all() { helper.say() }\n",
    )
    .expect("write lib");
    fs::write(
        root.join("src/helper.slime"),
        "pub fn say() { println(\"hello\") }\n",
    )
    .expect("write helper");

    let fix = Command::new(slime_bin())
        .args(["fix", root.to_str().expect("root utf8"), "--edition", "0.5"])
        .output()
        .expect("fix con_pkg");
    assert!(
        fix.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&fix.stdout),
        String::from_utf8_lossy(&fix.stderr)
    );
    let lib_after = fs::read_to_string(root.join("src/lib.slime")).expect("read lib");
    let helper_after = fs::read_to_string(root.join("src/helper.slime")).expect("read helper");
    assert!(lib_after.contains("uses { Console }"), "lib missing Console:\n{lib_after}");
    assert!(helper_after.contains("uses { Console }"), "helper missing Console:\n{helper_after}");

    fs::write(
        &manifest,
        "[package]\nname = \"con_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("bump manifest");
    let check = Command::new(slime_bin())
        .args(["check", root.to_str().expect("root utf8")])
        .output()
        .expect("check bumped con_pkg");
    assert!(
        check.status.success(),
        "0.5 check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v04_triple_brace_rewrites_to_raw_and_escaped_double_brace_refuses_atomically() {
    let root = temp_dir("raw_and_refuse");
    fs::create_dir_all(root.join("raw_pkg/src")).expect("mkdir raw_pkg");
    fs::create_dir_all(root.join("esc_pkg/src")).expect("mkdir esc_pkg");

    let raw_manifest = root.join("raw_pkg/slime.toml");
    fs::write(
        &raw_manifest,
        "[package]\nname = \"raw_pkg\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"raw_pkg\"\npath = \"src/main.slime\"\n",
    )
    .expect("write raw manifest");
    fs::write(
        root.join("raw_pkg/src/main.slime"),
        "pub fn main() -> i32 {\n    let x = 1\n    let _ = x\n    println(\"{{{x}\")\n    println(\"}}}}\")\n    0\n}\n",
    )
    .expect("write raw main");

    let before = Command::new(slime_bin())
        .args(["run", root.join("raw_pkg").to_str().expect("raw utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run 0.4 raw");
    assert!(before.status.success(), "stderr: {}", String::from_utf8_lossy(&before.stderr));

    let fix = Command::new(slime_bin())
        .args(["fix", root.join("raw_pkg").to_str().expect("raw utf8"), "--edition", "0.5"])
        .output()
        .expect("fix raw_pkg");
    assert!(fix.status.success(), "stderr: {}", String::from_utf8_lossy(&fix.stderr));
    let out = fs::read_to_string(root.join("raw_pkg/src/main.slime")).expect("read main");
    assert!(out.contains("r\"{{{x}\"") && out.contains("r\"}}}}\""), "got:\n{out}");

    fs::write(
        &raw_manifest,
        "[package]\nname = \"raw_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"raw_pkg\"\npath = \"src/main.slime\"\n",
    )
    .expect("bump raw manifest");
    let after = Command::new(slime_bin())
        .args(["run", root.join("raw_pkg").to_str().expect("raw utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run 0.5 raw");
    assert!(after.status.success(), "stderr: {}", String::from_utf8_lossy(&after.stderr));
    assert_eq!(after.stdout, before.stdout, "0.5 output drifted across raw brace rewrite");

    let idem = Command::new(slime_bin())
        .args(["fix", root.join("raw_pkg").to_str().expect("raw utf8"), "--edition", "0.5", "--json"])
        .output()
        .expect("idempotent raw_pkg");
    assert!(idem.status.success());
    let idem_out = String::from_utf8_lossy(&idem.stdout);
    assert!(idem_out.contains("\"changed\":false") && idem_out.contains("\"edition_edits\":0"), "{idem_out}");

    // Escape + double-brace string in a 0.4 package refuses atomically on single-file
    // invocation (no manifest bump), while package migration doubles non-escape braces,
    // bumps slime.toml, preserves exact output, and stays idempotent.
    fs::write(
        root.join("esc_pkg/slime.toml"),
        "[package]\nname = \"esc_pkg\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write esc manifest");
    let a_orig = "pub fn a() -> str { \"hi {x}\" }\n";
    let b_orig = "pub fn b() -> str { \"line\\n{{two}}\" }\n";
    fs::write(root.join("esc_pkg/src/lib.slime"), "pub mod a\npub mod b\n").expect("write esc lib");
    fs::write(root.join("esc_pkg/src/a.slime"), a_orig).expect("write a");
    fs::write(root.join("esc_pkg/src/b.slime"), b_orig).expect("write b");
    let single_refused = Command::new(slime_bin())
        .args(["fix", root.join("esc_pkg/src/b.slime").to_str().expect("b utf8"), "--edition", "0.5"])
        .output()
        .expect("refuse single esc file");
    assert!(!single_refused.status.success(), "expected refusal for single-file escaped double-brace string");
    let err = String::from_utf8_lossy(&single_refused.stderr);
    assert!(err.contains("ambiguous edition upgrade"), "unexpected stderr: {err}");
    assert_eq!(fs::read_to_string(root.join("esc_pkg/src/a.slime")).expect("read a"), a_orig);
    assert_eq!(fs::read_to_string(root.join("esc_pkg/src/b.slime")).expect("read b"), b_orig);

    let pkg_migrated = Command::new(slime_bin())
        .args(["fix", root.join("esc_pkg").to_str().expect("esc utf8"), "--edition", "0.5"])
        .output()
        .expect("migrate esc_pkg");
    assert!(pkg_migrated.status.success(), "stderr: {}", String::from_utf8_lossy(&pkg_migrated.stderr));
    assert_eq!(
        fs::read_to_string(root.join("esc_pkg/src/a.slime")).expect("read a after"),
        "pub fn a() -> str { \"hi {{x}}\" }\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("esc_pkg/src/b.slime")).expect("read b after"),
        "pub fn b() -> str { \"line\\n{{{{two}}}}\" }\n"
    );
    assert!(fs::read_to_string(root.join("esc_pkg/slime.toml")).expect("read m").contains("edition = \"0.5\""));
    let esc_idem = Command::new(slime_bin())
        .args(["fix", root.join("esc_pkg").to_str().expect("esc utf8"), "--edition", "0.5", "--json"])
        .output()
        .expect("idem esc_pkg");
    assert!(esc_idem.status.success());
    let esc_idem_out = String::from_utf8_lossy(&esc_idem.stdout);
    assert!(!esc_idem_out.contains("\"changed\":true") && !esc_idem_out.contains("\"edition_edits\":1"), "{esc_idem_out}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v05_to_v04_pkg_downgrade_is_atomic_and_ignores_unicode_escape() {
    let root = temp_dir("atomic_down");
    fs::create_dir_all(root.join("pkg/src")).expect("mkdir pkg");
    fs::create_dir_all(root.join("uesc/src")).expect("mkdir uesc");
    fs::write(
        root.join("pkg/slime.toml"),
        "[package]\nname = \"atomic_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write pkg manifest");
    let a_orig = "pub fn a() -> i32 {\n    let x = 1\n    x = 2\n    x\n}\n";
    let b_orig = "pub fn b(n: i32) -> String { \"n={n}\" }\n";
    fs::write(root.join("pkg/src/lib.slime"), "pub mod a\npub mod b\n").expect("write lib");
    fs::write(root.join("pkg/src/a.slime"), a_orig).expect("write a");
    fs::write(root.join("pkg/src/b.slime"), b_orig).expect("write b");

    let down_pkg = Command::new(slime_bin())
        .args(["fix", root.join("pkg").to_str().expect("pkg utf8"), "--edition", "0.4"])
        .output()
        .expect("downgrade pkg");
    assert!(!down_pkg.status.success(), "expected pkg downgrade refusal");
    assert_eq!(
        fs::read_to_string(root.join("pkg/src/a.slime")).expect("read a"),
        a_orig,
        "a.slime was mutated before b.slime was refused"
    );
    assert_eq!(
        fs::read_to_string(root.join("pkg/src/b.slime")).expect("read b"),
        b_orig
    );

    fs::write(
        root.join("uesc/slime.toml"),
        "[package]\nname = \"uesc_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write uesc manifest");
    let uesc_file = root.join("uesc/src/lib.slime");
    fs::write(&uesc_file, "pub fn brace() -> str { \"\\u{7b}\" }\n").expect("write uesc");
    let down_uesc = Command::new(slime_bin())
        .args(["fix", uesc_file.to_str().expect("uesc utf8"), "--edition", "0.4", "--plan"])
        .output()
        .expect("downgrade uesc");
    let stderr = String::from_utf8_lossy(&down_uesc.stderr);
    assert!(
        !stderr.contains("string interpolation"),
        "unicode escape `\\u{{7b}}` falsely reported as interpolation:\n{stderr}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_package_fix_bumps_manifest_preserves_comments_and_covers_tests_dir() {
    let root = temp_dir("bump_and_tests");
    for (name, manifest_in, expected_marker) in [
        (
            "commented",
            "# top comment\r\n[package]\r\nname = \"c04\"\r\nversion = \"0.1.0\"\r\nedition = \"0.4\" # keep me\r\n\r\n[[bin]]\r\nname = \"c04\"\r\npath = \"src/main.slime\"\r\n",
            "edition = \"0.5\" # keep me\r\n",
        ),
        (
            "legacy26",
            "[package]\nname = \"l26\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[[bin]]\nname = \"l26\"\npath = \"src/main.slime\"\n",
            "edition = \"0.5\"\n",
        ),
        (
            "omitted",
            "[package]\nname = \"om04\"\nversion = \"0.1.0\"\n\n[[bin]]\nname = \"om04\"\npath = \"src/main.slime\"\n",
            "edition = \"0.5\"\n",
        ),
    ] {
        let pkg = root.join(name);
        fs::create_dir_all(pkg.join("src")).expect("mkdir src");
        fs::create_dir_all(pkg.join("tests/nested_fixture/src")).expect("mkdir nested");
        fs::write(pkg.join("slime.toml"), manifest_in).expect("write manifest");
        fs::write(
            pkg.join("src/main.slime"),
            "pub fn main() -> i32 {\n    let s = \"{lit}\"\n    assert s == \"{lit}\"\n    0\n}\n",
        )
        .expect("write main");
        fs::write(
            pkg.join("tests/check_extra.slime"),
            "test \"brace\" {\n    let t = \"{t}\"\n    assert t == \"{t}\"\n}\n",
        )
        .expect("write standalone test");
        let nested_manifest = "[package]\nname = \"nested_fixture\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n";
        let nested_lib = "pub fn keep04() -> str { \"{stay}\" }\n";
        fs::write(pkg.join("tests/nested_fixture/slime.toml"), nested_manifest).expect("write nested manifest");
        fs::write(pkg.join("tests/nested_fixture/src/lib.slime"), nested_lib).expect("write nested lib");

        // --plan must preview manifest bump without writing disk.
        let plan = Command::new(slime_bin())
            .args(["fix", pkg.to_str().expect("pkg utf8"), "--plan", "--edition", "0.5", "--json"])
            .output()
            .expect("plan fix");
        assert!(plan.status.success(), "{name} plan stderr: {}", String::from_utf8_lossy(&plan.stderr));
        let plan_json = String::from_utf8_lossy(&plan.stdout);
        assert!(plan_json.contains("slime.toml"), "{name} plan omitted slime.toml:\n{plan_json}");
        assert_eq!(fs::read_to_string(pkg.join("slime.toml")).expect("read m"), manifest_in);

        // Apply must bump slime.toml, migrate src/ and tests/*.slime, and skip nested fixture package.
        let apply = Command::new(slime_bin())
            .args(["fix", pkg.to_str().expect("pkg utf8"), "--edition", "0.5"])
            .output()
            .expect("apply fix");
        assert!(
            apply.status.success(),
            "{name} apply failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&apply.stdout),
            String::from_utf8_lossy(&apply.stderr)
        );
        let m_after = fs::read_to_string(pkg.join("slime.toml")).expect("read manifest after");
        assert!(m_after.contains(expected_marker), "{name} manifest:\n{m_after:?}");
        if name == "commented" {
            assert!(m_after.starts_with("# top comment\r\n"), "lost comment/CRLF:\n{m_after:?}");
        }
        assert!(
            fs::read_to_string(pkg.join("src/main.slime")).expect("read main").contains("\"{{lit}}\""),
            "{name} main not migrated"
        );
        assert!(
            fs::read_to_string(pkg.join("tests/check_extra.slime")).expect("read test").contains("\"{{t}}\""),
            "{name} tests/*.slime not migrated"
        );
        assert_eq!(
            fs::read_to_string(pkg.join("tests/nested_fixture/slime.toml")).expect("read nested m"),
            nested_manifest,
            "nested fixture package manifest must not be touched"
        );
        assert_eq!(
            fs::read_to_string(pkg.join("tests/nested_fixture/src/lib.slime")).expect("read nested lib"),
            nested_lib,
            "nested fixture package source must not be touched"
        );

        let check = Command::new(slime_bin())
            .args(["check", pkg.to_str().expect("pkg utf8")])
            .output()
            .expect("check migrated");
        assert!(check.status.success(), "{name} check: {}", String::from_utf8_lossy(&check.stderr));

        // Second run must be strictly idempotent.
        let rerun = Command::new(slime_bin())
            .args(["fix", pkg.to_str().expect("pkg utf8"), "--edition", "0.5", "--json"])
            .output()
            .expect("rerun fix");
        assert!(rerun.status.success());
        let rerun_json = String::from_utf8_lossy(&rerun.stdout);
        assert!(
            !rerun_json.contains("\"changed\":true") && !rerun_json.contains("\"edition_edits\":1"),
            "{name} non-idempotent:\n{rerun_json}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_rewrites_inline_mod_and_when_pub_fn_console_uses() {
    let root = temp_dir("mod_when_console");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"mw_console\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write manifest");
    fs::write(
        root.join("src/lib.slime"),
        concat!(
            "mod inner {\n",
            "    pub fn say_inner() {\n",
            "        println(\"inner\")\n",
            "    }\n",
            "}\n",
            "@when(target.os == \"linux\")\n",
            "pub fn say_linux() {\n",
            "    println(\"linux\")\n",
            "}\n",
            "@when(target.os == \"windows\")\n",
            "mod win_mod {\n",
            "    pub fn say_win() {\n",
            "        println(\"win\")\n",
            "    }\n",
            "}\n",
        ),
    )
    .expect("write lib");

    let fix = Command::new(slime_bin())
        .args(["fix", root.to_str().expect("root utf8"), "--edition", "0.5"])
        .output()
        .expect("fix mw_console");
    assert!(
        fix.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&fix.stdout),
        String::from_utf8_lossy(&fix.stderr)
    );
    let after = fs::read_to_string(root.join("src/lib.slime")).expect("read after");
    assert!(after.contains("pub fn say_inner() uses { Console }"), "got:\n{after}");
    assert!(after.contains("pub fn say_linux() uses { Console }"), "got:\n{after}");
    assert!(after.contains("pub fn say_win() uses { Console }"), "got:\n{after}");
    assert!(fs::read_to_string(root.join("slime.toml")).expect("read m").contains("edition = \"0.5\""));

    let check = Command::new(slime_bin())
        .args(["check", root.to_str().expect("root utf8")])
        .output()
        .expect("check mw_console");
    assert!(check.status.success(), "stderr: {}", String::from_utf8_lossy(&check.stderr));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_pkg_with_sibling_error_refuses_partial_brace_writes() {
    let root = temp_dir("atomic_sibling_err");
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    let manifest_in = "[package]\nname = \"sib_err\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n";
    let good_in = "pub fn msg() -> str { \"line\\n{{hi}}\" }\n";
    fs::write(root.join("slime.toml"), manifest_in).expect("write manifest");
    fs::write(root.join("src/lib.slime"), "pub mod good\npub mod broken\n").expect("write lib");
    fs::write(root.join("src/good.slime"), good_in).expect("write good");
    fs::write(root.join("src/broken.slime"), "pub fn oops( { }\n").expect("write broken");

    let run1 = Command::new(slime_bin())
        .args(["fix", root.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("run1");
    assert!(!run1.status.success(), "expected refusal on sibling error");
    assert_eq!(fs::read_to_string(root.join("src/good.slime")).expect("read good"), good_in);
    assert_eq!(fs::read_to_string(root.join("slime.toml")).expect("read m"), manifest_in);

    // Fix the sibling error and rerun: good.slime must be doubled exactly once and manifest bumped.
    fs::write(root.join("src/broken.slime"), "pub fn fixed() -> i32 { 1 }\n").expect("fix broken");
    let run2 = Command::new(slime_bin())
        .args(["fix", root.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("run2");
    assert!(run2.status.success(), "stderr: {}", String::from_utf8_lossy(&run2.stderr));
    assert_eq!(
        fs::read_to_string(root.join("src/good.slime")).expect("read good2"),
        "pub fn msg() -> str { \"line\\n{{{{hi}}}}\" }\n"
    );
    assert!(fs::read_to_string(root.join("slime.toml")).expect("read m2").contains("edition = \"0.5\""));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn edition_05_pkg_migrates_escaped_double_braces_and_runs_unicode_escapes() {
    let root = temp_dir("esc_dbl_and_unicode");
    fs::create_dir_all(root.join("esc_pkg/src")).expect("mkdir esc_pkg");
    fs::create_dir_all(root.join("uni_pkg/src")).expect("mkdir uni_pkg");

    fs::write(
        root.join("esc_pkg/slime.toml"),
        "[package]\nname = \"esc_dbl\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"esc_dbl\"\npath = \"src/main.slime\"\n",
    )
    .expect("write esc manifest");
    fs::write(
        root.join("esc_pkg/src/main.slime"),
        "pub fn main() -> i32 {\n    println(\"line\\n{{two}}\")\n    println(\"{\\\"a\\\":\\\"{{x}}\\\"}\")\n    println(\"\\u{7b}{v}\")\n    0\n}\n",
    )
    .expect("write esc main");

    let before = Command::new(slime_bin())
        .args(["run", root.join("esc_pkg").to_str().expect("utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run 0.4 esc");
    assert!(before.status.success(), "stderr: {}", String::from_utf8_lossy(&before.stderr));

    // Single-file --edition 0.5 without bumping slime.toml must still refuse atomically.
    let single_file = root.join("esc_pkg/src/main.slime");
    let orig_main = fs::read_to_string(&single_file).expect("read orig");
    let single_refuse = Command::new(slime_bin())
        .args(["fix", single_file.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("single refuse");
    assert!(!single_refuse.status.success(), "single-file call without manifest bump must refuse");
    assert_eq!(fs::read_to_string(&single_file).expect("read after refuse"), orig_main);

    // Package --edition 0.5 rewrites safely, bumps slime.toml, matches 0.4 output, and is idempotent.
    let pkg_fix = Command::new(slime_bin())
        .args(["fix", root.join("esc_pkg").to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("pkg fix");
    assert!(
        pkg_fix.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&pkg_fix.stdout),
        String::from_utf8_lossy(&pkg_fix.stderr)
    );
    let rewritten = fs::read_to_string(&single_file).expect("read rewritten");
    assert!(rewritten.contains("\"line\\n{{{{two}}}}\""), "got:\n{rewritten}");
    assert!(rewritten.contains("\"{{\\\"a\\\":\\\"{{{{x}}}}\\\"}}\""), "got:\n{rewritten}");
    assert!(rewritten.contains("\"\\u{7b}{{v}}\""), "got:\n{rewritten}");
    assert!(fs::read_to_string(root.join("esc_pkg/slime.toml")).expect("read m").contains("edition = \"0.5\""));

    let after = Command::new(slime_bin())
        .args(["run", root.join("esc_pkg").to_str().expect("utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run 0.5 esc");
    assert!(after.status.success(), "stderr: {}", String::from_utf8_lossy(&after.stderr));
    assert_eq!(after.stdout, before.stdout, "stdout drifted across escaped double-brace migration");

    let idem = Command::new(slime_bin())
        .args(["fix", root.join("esc_pkg").to_str().expect("utf8"), "--edition", "0.5", "--json"])
        .output()
        .expect("idem esc");
    assert!(idem.status.success());
    let idem_json = String::from_utf8_lossy(&idem.stdout);
    assert!(
        !idem_json.contains("\"changed\":true") && !idem_json.contains("\"edition_edits\":1"),
        "expected idempotent rerun, got:\n{idem_json}"
    );

    // End-to-end Edition 0.5 `\u{7b}` / `\u{7d}` / `\x7b` / `\x7d` runtime verification + negative control.
    fs::write(
        root.join("uni_pkg/slime.toml"),
        "[package]\nname = \"uni05\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"uni05\"\npath = \"src/main.slime\"\n",
    )
    .expect("write uni manifest");
    fs::write(
        root.join("uni_pkg/src/main.slime"),
        concat!(
            "fn id(s: str) -> str { s }\n",
            "pub fn main() -> i32 {\n",
            "    let x = 7i32\n",
            "    assert \"\\u{7b}\" == \"{{\"\n",
            "    assert \"\\u{7d}\" == \"}}\"\n",
            "    assert \"\\x7b\" == \"{{\"\n",
            "    assert \"\\x7d\" == \"}}\"\n",
            "    assert \"\\u{7b}x\\u{7d}\" == \"{{x}}\"\n",
            "    assert \"\\u{7b}{x}\\u{7d}\" == \"{{7}}\"\n",
            "    assert \"{id(\"\\u{7b}\")}\" == \"{{\"\n",
            "    let matched = match \"\\u{7b}\" { \"\\u{7b}\" => 1i32, _ => 0i32 }\n",
            "    assert matched == 1i32\n",
            "    assert \"{x}\" == \"7\"\n",
            "    0\n",
            "}\n",
        ),
    )
    .expect("write uni main");
    let uni_run = Command::new(slime_bin())
        .args(["run", root.join("uni_pkg").to_str().expect("utf8"), "--backend", "vm", "--no-record"])
        .output()
        .expect("run uni_pkg");
    assert!(
        uni_run.status.success(),
        "uni05 failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&uni_run.stdout),
        String::from_utf8_lossy(&uni_run.stderr)
    );
    let _ = fs::remove_dir_all(&root);
}
