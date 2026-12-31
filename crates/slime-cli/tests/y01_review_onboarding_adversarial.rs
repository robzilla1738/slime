//! Independent blind adversarial onboarding tests for Y01.
//!
//! Covers blank-host project lifecycle, standalone deployed binaries,
//! missing-SDK and borrow-error recovery, `slime new` edge cases,
//! `service` extra files, `slime explain` round-trips, and `slime guide`
//! command fidelity.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const SLIME: &str = env!("CARGO_BIN_EXE_slime");
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
    home: PathBuf,
    config: PathBuf,
    cache: PathBuf,
    data: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "slime-y01-review-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let home = root.join("home");
        let config = root.join("xdg_config");
        let cache = root.join("xdg_cache");
        let data = root.join("xdg_data");
        for dir in [&root, &home, &config, &cache, &data] {
            fs::create_dir_all(dir).expect("create isolated temp dir");
        }
        Self {
            path: root,
            home,
            config,
            cache,
            data,
        }
    }

    fn cmd(&self, program: impl AsRef<Path>) -> Command {
        let mut cmd = Command::new(program.as_ref());
        cmd.current_dir(&self.path)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("XDG_DATA_HOME", &self.data)
            .env("NO_COLOR", "1")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env_remove("SLIME_HOME")
            .env_remove("SLIME_SDK")
            .env_remove("SLIME_RESOURCE_ROOT")
            .env_remove("SLIME_DIR");
        cmd
    }

    fn slime(&self, args: &[&str]) -> Output {
        self.cmd(SLIME)
            .args(args)
            .output()
            .expect("execute slime CLI")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn out_text(out: &Output) -> String {
    format!(
        "status={}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = json.find(&needle)? + needle.len();
    let mut out = String::new();
    let mut chars = json[start..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn json_string_array_items(json: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\":\"");
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(pos) = rest.find(&needle) {
        let start = pos + needle.len();
        if let Some(val) = json_string_field(&rest[pos..], key) {
            out.push(val);
        }
        rest = &rest[start..];
    }
    out
}

#[test]
fn blank_host_all_single_package_templates_lifecycle() {
    let templates = [
        ("app", true, true, "42"),
        ("game", false, false, ""),
        ("lib", false, false, ""),
        ("service", true, true, "0"),
    ];
    for (tpl, has_main, run_all_backends, expected_val) in templates {
        let env = TempDir::new(&format!("tpl-{tpl}"));
        let name = format!("demo_{tpl}");
        let created = env.slime(&["new", &name, "--template", tpl]);
        assert!(created.status.success(), "{tpl}: {}", out_text(&created));

        let proj = env.path.join(&name);
        assert!(proj.join("slime.toml").is_file(), "{tpl}: missing slime.toml");
        assert!(proj.join(".gitignore").is_file(), "{tpl}: missing .gitignore");

        let checked = env.slime(&["check", &name, "--offline"]);
        assert!(checked.status.success(), "{tpl} check: {}", out_text(&checked));

        let formatted = env.slime(&["fmt", &name, "--check"]);
        assert!(
            formatted.status.success(),
            "{tpl} fmt --check: {}",
            out_text(&formatted)
        );

        let tested_vm = env.slime(&["test", &name, "--backend", "vm", "--offline"]);
        assert!(
            tested_vm.status.success(),
            "{tpl} test vm: {}",
            out_text(&tested_vm)
        );

        if has_main && run_all_backends {
            let mut results = Vec::new();
            for backend in ["vm", "jit", "native"] {
                let ran = env.slime(&["run", &name, "--backend", backend, "--no-record", "--json"]);
                assert!(
                    ran.status.success(),
                    "{tpl} run {backend}: {}",
                    out_text(&ran)
                );
                let stdout = String::from_utf8_lossy(&ran.stdout).into_owned();
                assert!(
                    stdout.contains(expected_val),
                    "{tpl} run {backend} missing {expected_val}: {stdout}"
                );
                results.push(stdout);
            }
            let _ = results;
        }
    }
}

#[test]
fn blank_host_create_change_debug_test_and_standalone_package() {
    let env = TempDir::new("lifecycle");
    let created = env.slime(&["new", "calc", "--template", "app"]);
    assert!(created.status.success(), "{}", out_text(&created));

    // Edit project so behavior genuinely changes, confirm existing test catches mismatch.
    let main_path = env.path.join("calc/main.slime");
    let orig = fs::read_to_string(&main_path).expect("read main.slime");
    let mutated = orig.replace("(a + b) * k", "(a + b) * k + 1");
    assert_ne!(orig, mutated, "template app source changed unexpectedly");
    fs::write(&main_path, &mutated).expect("write mutated main.slime");
    let failed_test = env.slime(&["test", "calc", "--backend", "vm"]);
    assert!(
        !failed_test.status.success(),
        "mutated behavior must fail original test: {}",
        out_text(&failed_test)
    );

    // Fix test expectation to match the changed behavior.
    let updated = mutated.replace("== 42", "== 43");
    fs::write(&main_path, &updated).expect("write updated main.slime");
    let ok_test = env.slime(&["test", "calc", "--backend", "vm"]);
    assert!(ok_test.status.success(), "{}", out_text(&ok_test));

    // Debug trace via --save-run and inspect via slime open.
    let trace_path = env.path.join("calc.slimerun");
    let trace_arg = trace_path.to_str().expect("utf8 trace path");
    let traced = env.slime(&["run", "calc", "--backend", "vm", "--save-run", trace_arg]);
    assert!(traced.status.success(), "{}", out_text(&traced));
    assert!(trace_path.is_file(), "expected saved .slimerun trace");
    let opened = env.slime(&["open", trace_arg, "--json"]);
    assert!(opened.status.success(), "{}", out_text(&opened));

    // Build native binary and verify standalone execution with empty env & minimal PATH.
    let out_dir = env.path.join("dist");
    let out_arg = out_dir.to_str().expect("utf8 dist path");
    let built = env.slime(&["build", "calc", "--release", "--target", "native", "--out", out_arg]);
    assert!(built.status.success(), "{}", out_text(&built));
    let ext = std::env::consts::EXE_SUFFIX;
    let bin = if out_dir.join(format!("calc{ext}")).is_file() {
        out_dir.join(format!("calc{ext}"))
    } else {
        out_dir.join(format!("main{ext}"))
    };
    assert!(bin.is_file(), "expected native binary in {}", out_dir.display());

    let deploy = TempDir::new("deploy");
    let deployed = deploy.path.join(format!("calc-standalone{ext}"));
    fs::copy(&bin, &deployed).expect("copy standalone binary");
    let mut cmd = Command::new(&deployed);
    cmd.current_dir(&deploy.path).env_clear();
    if cfg!(windows) {
        if let Some(sysroot) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", sysroot);
        }
    } else {
        cmd.env("PATH", "/usr/bin:/bin").env("HOME", &deploy.home);
    }
    let ran_standalone = cmd.output().expect("run deployed binary without slime installed");
    assert_eq!(
        ran_standalone.status.code(),
        Some(0),
        "standalone binary must exit 0 without slime or runtime env: {}",
        out_text(&ran_standalone)
    );
    assert_eq!(
        String::from_utf8_lossy(&ran_standalone.stdout).trim(),
        "43",
        "standalone binary must print 43: {}",
        out_text(&ran_standalone)
    );
    assert!(
        ran_standalone.stderr.is_empty(),
        "unexpected stderr from standalone binary: {}",
        out_text(&ran_standalone)
    );

    // Package the native binary using a format that accepts its executable type.
    let pkg_fmt = if cfg!(target_os = "macos") {
        "app"
    } else if cfg!(windows) {
        "nsis"
    } else {
        "appdir"
    };
    let pkg_dir = env.path.join("pkg");
    let pkg_arg = pkg_dir.to_str().expect("utf8 pkg path");
    let packaged = env.slime(&[
        "package",
        "calc",
        "--format",
        pkg_fmt,
        "--no-window",
        "--binary",
        bin.to_str().expect("utf8 bin path"),
        "--out",
        pkg_arg,
        "--json",
    ]);
    assert!(packaged.status.success(), "{}", out_text(&packaged));
    assert!(
        String::from_utf8_lossy(&packaged.stdout).contains("\"artifacts\""),
        "expected artifacts JSON: {}",
        out_text(&packaged)
    );
    if cfg!(windows) {
        assert!(String::from_utf8_lossy(&packaged.stdout).contains("-setup.exe"));
    }
}

#[test]
fn new_command_rejects_bad_inputs_and_never_clobbers() {
    let env = TempDir::new("new-edge");
    for bad_args in [
        &["new"][..],
        &["new", ""][..],
        &["new", ".."][..],
        &["new", "a/b"][..],
        &["new", r"a\b"][..],
        &["new", "proj", "--template", "nonexistent_tpl"][..],
        &["new", "proj", "extra"][..],
    ] {
        let out = env.slime(bad_args);
        assert!(
            !out.status.success(),
            "expected failure for {bad_args:?}: {}",
            out_text(&out)
        );
    }

    let existing = env.path.join("keep");
    fs::create_dir_all(&existing).expect("create existing dir");
    let sentinel = existing.join("sentinel.txt");
    fs::write(&sentinel, "do-not-touch").expect("write sentinel");
    let out = env.slime(&["new", "keep", "--template", "app"]);
    assert!(!out.status.success(), "must refuse existing dir: {}", out_text(&out));
    assert_eq!(
        fs::read_to_string(&sentinel).expect("read sentinel"),
        "do-not-touch"
    );
    assert!(!existing.join("slime.toml").exists());
}

#[test]
fn service_template_includes_consistent_policy_and_contract() {
    let env = TempDir::new("service-files");
    let created = env.slime(&["new", "orders", "--template", "service"]);
    assert!(created.status.success(), "{}", out_text(&created));
    let record = fs::read_to_string(env.path.join("orders/record.toml")).expect("record.toml");
    let contract =
        fs::read_to_string(env.path.join("orders/order.contract")).expect("order.contract");
    assert!(record.contains("mode = \"off\""), "recording must default off: {record}");
    assert!(record.contains("authorization"), "missing deny_fields secret redaction: {record}");
    assert!(contract.contains("contract_version = 1"), "{contract}");
    assert!(contract.contains("\"inventory.101.stock\" = 5"), "{contract}");
    assert!(contract.contains("\"ledger.main.cents\" = 7500"), "{contract}");
}

#[cfg(unix)]
#[test]
fn missing_sdk_and_missing_linker_give_actionable_errors_without_partial_dir() {
    let env = TempDir::new("missing-sdk");
    // Copy slime binary into an isolated SDK prefix with empty share/slime.
    let bin_dir = env.path.join("sdk/bin");
    let empty_sdk = env.path.join("sdk/share/slime");
    fs::create_dir_all(&bin_dir).expect("create isolated bin dir");
    fs::create_dir_all(&empty_sdk).expect("create empty share/slime dir");
    let isolated_slime = bin_dir.join("slime");
    fs::copy(SLIME, &isolated_slime).expect("copy slime binary");

    let dispatch_out = env
        .cmd(&isolated_slime)
        .args(["new", "disp", "--template", "dispatch"])
        .env("SLIME_RESOURCE_ROOT", &empty_sdk)
        .env("SLIME_SDK", &empty_sdk)
        .output()
        .expect("run isolated slime new dispatch");
    assert!(
        !dispatch_out.status.success(),
        "dispatch without SDK must fail: {}",
        out_text(&dispatch_out)
    );
    assert!(
        !env.path.join("disp").exists(),
        "must not leave partial disp/ directory when SDK is missing"
    );
    let msg = format!(
        "{}{}",
        String::from_utf8_lossy(&dispatch_out.stdout),
        String::from_utf8_lossy(&dispatch_out.stderr)
    )
    .to_lowercase();
    assert!(
        msg.contains("sdk") || msg.contains("resource"),
        "missing SDK diagnostic must mention SDK/resources: {msg}"
    );
    assert!(
        msg.contains("reinstall")
            || msg.contains("re-extract")
            || msg.contains("install")
            || msg.contains("slime_"),
        "missing SDK diagnostic must be actionable: {msg}"
    );

    // Native build with empty PATH (no C compiler/linker).
    let created = env.slime(&["new", "hello", "--template", "app"]);
    assert!(created.status.success(), "{}", out_text(&created));
    let no_cc_bin = env.path.join("empty_path");
    fs::create_dir_all(&no_cc_bin).expect("create empty PATH dir");
    let build_out = env
        .cmd(SLIME)
        .args(["build", "hello", "--target", "native", "--out", "out"])
        .env("PATH", &no_cc_bin)
        .output()
        .expect("run native build with empty PATH");
    assert!(
        !build_out.status.success(),
        "native build without linker must fail: {}",
        out_text(&build_out)
    );
    let bmsg = format!(
        "{}{}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    )
    .to_lowercase();
    assert!(
        bmsg.contains("clang") || bmsg.contains("cc") || bmsg.contains("linker") || bmsg.contains("compiler"),
        "missing linker diagnostic must name the missing tool: {bmsg}"
    );
}

#[test]
fn borrow_errors_are_actionable_and_explain_examples_compile_as_advertised() {
    let env = TempDir::new("borrow-explain");
    let bad_e0404 = env.path.join("e0404.slime");
    fs::write(
        &bad_e0404,
        "fn swap(mut a: i32, mut b: i32) { let t = a; a = b; b = t }\npub fn main() -> i32 { let mut x = 1; swap(mut x, mut x); x }\n",
    )
    .expect("write e0404 fixture");
    let chk = env.slime(&["check", bad_e0404.to_str().expect("utf8"), "--json"]);
    assert!(!chk.status.success(), "{}", out_text(&chk));
    let json = String::from_utf8_lossy(&chk.stdout);
    assert!(json.contains("\"code\":\"E0404\""), "expected E0404: {json}");
    assert!(json.contains("\"helps\":[\""), "expected actionable help in {json}");

    // Overlapping columns<T> mutable projections must also reject E0404.
    let bad_cols = env.path.join("cols_e0404.slime");
    fs::write(
        &bad_cols,
        "@copy\nstruct P { a: f32, b: f32, c: f32 }\nfn pair(mut x: columns<P, a, b>, mut y: columns<P, b, c>) {}\npub fn f() { let mut cols = columns.<P>.new(); pair(mut cols.project(a, b), mut cols.project(b, c)) }\n",
    )
    .expect("write cols fixture");
    let chk_cols = env.slime(&["check", bad_cols.to_str().expect("utf8"), "--json"]);
    assert!(!chk_cols.status.success(), "{}", out_text(&chk_cols));
    assert!(
        String::from_utf8_lossy(&chk_cols.stdout).contains("\"code\":\"E0404\""),
        "expected E0404 on overlapping columns: {}",
        out_text(&chk_cols)
    );

    // Every borrow/linearity explain entry's failing & fixed examples must match reality.
    for code in ["E0404", "E0406", "E0407", "E_LINEAR_UNCONSUMED"] {
        let ex = env.slime(&["explain", code, "--json"]);
        assert!(ex.status.success(), "explain {code}: {}", out_text(&ex));
        let ej = String::from_utf8_lossy(&ex.stdout);
        let failing = json_string_field(&ej, "failing").expect("failing snippet");
        let fixed = json_string_field(&ej, "fixed").expect("fixed snippet");
        let fp = env.path.join(format!("{code}_fail.slime"));
        let gp = env.path.join(format!("{code}_fix.slime"));
        fs::write(&fp, failing).expect("write failing snippet");
        fs::write(&gp, fixed).expect("write fixed snippet");

        let fchk = env.slime(&["check", fp.to_str().expect("utf8"), "--json"]);
        assert!(
            !fchk.status.success() && String::from_utf8_lossy(&fchk.stdout).contains(code),
            "explain {code} failing snippet did not fail with {code}: {}",
            out_text(&fchk)
        );
        let gchk = env.slime(&["check", gp.to_str().expect("utf8"), "--json"]);
        assert!(
            gchk.status.success(),
            "explain {code} fixed snippet failed check: {}",
            out_text(&gchk)
        );
    }
}

#[test]
fn guide_sections_and_referenced_cli_commands_stay_valid() {
    let env = TempDir::new("guide");
    let list_out = env.slime(&["guide", "--list", "--json"]);
    assert!(list_out.status.success(), "{}", out_text(&list_out));
    let list_json = String::from_utf8_lossy(&list_out.stdout);
    let slugs = json_string_array_items(&list_json, "slug");
    assert!(slugs.len() >= 8, "expected >= 8 guide sections, got {slugs:?}");
    for slug in &slugs {
        let sec = env.slime(&["guide", "--section", slug, "--json"]);
        assert!(sec.status.success(), "guide --section {slug}: {}", out_text(&sec));
        assert!(
            String::from_utf8_lossy(&sec.stdout).contains("\"content\":\""),
            "missing content for {slug}"
        );
    }

    let bad = env.slime(&["guide", "--section", "definitely_not_a_section_xyz"]);
    assert!(!bad.status.success(), "unknown section must fail");

    let help_out = env.slime(&["--help"]);
    assert!(help_out.status.success(), "{}", out_text(&help_out));
    let help = String::from_utf8_lossy(&help_out.stdout);
    for sub in [
        "new", "check", "fix", "fmt", "test", "run", "build", "package", "open", "query",
        "explain", "guide", "context", "map", "lsp", "mcp", "audit", "gpu",
    ] {
        assert!(
            help.contains(&format!("  {sub} ")) || help.contains(&format!("  {sub}\n")),
            "expected command `{sub}` in slime --help:\n{help}"
        );
    }
}
