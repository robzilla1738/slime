//! A resident package checker must agree with a fresh check after caller repairs.
use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::io::{self, BufRead, BufReader, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);
const RATES: &str = "rates/src/lib.slime";
const APP: &str = "app/src/lib.slime";
const BACKUP: &str = "app/src/backup.slime";
const ORIGINAL_RATE: &str = "pub fn price(amount: i32) -> i32 { amount * 2 }\n";
const REQUIRED_RATE: &str = "pub fn price(amount: i32, fee: i32) -> i32 { amount * 2 + fee }\n";
const ORIGINAL_APP: &str =
    "mod backup\nuse rates.{price as quote}\npub fn first() -> i32 { quote(amount: 1i32) }\n";
const ORIGINAL_BACKUP: &str = "use rates.*\npub fn second() -> i32 { price(2i32) }\n";

struct CheckProcess {
    child: Child,
    lines: Receiver<io::Result<String>>,
}

impl CheckProcess {
    fn spawn(root: &Path, options: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(root)
            .args(["check", "app", "--json"])
            .args(options)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start check");
        let stdout = child.stdout.take().expect("piped stdout");
        let (sender, lines) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn next(&self, step: &str) -> JsonValue {
        let line = self
            .lines
            .recv_timeout(TIMEOUT)
            .unwrap_or_else(|err| panic!("{step}: no check response: {err}"))
            .expect("read check response");
        parse_json(&line).unwrap_or_else(|err| panic!("{step}: invalid JSON: {err}: {line}"))
    }

    fn assert_exit(&mut self, step: &str, code: i32) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll fresh check") {
                assert_eq!(status.code(), Some(code), "{step}: fresh check exit");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{step}: fresh check did not exit"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for CheckProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn package(root: &Path, name: &str, deps: &str, source: &str) {
    let dir = root.join(name);
    fs::create_dir_all(dir.join("src")).expect("create source directory");
    fs::write(dir.join("slime.toml"), format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[lib]\npath = \"src/lib.slime\"\n{deps}"
    )).expect("write package manifest");
    fs::write(dir.join("src/lib.slime"), source).expect("write initial source");
}

struct WatchChecks {
    monitor: CheckProcess,
    root: PathBuf,
    generation: u32,
}

impl WatchChecks {
    fn start(name: &str, fixture: impl Fn(&Path)) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "slime-watch-repair-{name}-{}-{nonce}",
            std::process::id()
        ));
        let watch = root.join("watch");
        fixture(&watch);
        fixture(&root.join("cold"));
        Self {
            monitor: CheckProcess::spawn(&watch, &["--watch"]),
            root,
            generation: 0,
        }
    }

    fn check(&mut self, step: &str, edit: Option<(&str, &str)>, codes: &[&str]) -> (String, bool) {
        let cold = self.root.join("cold");
        if let Some((path, text)) = edit {
            fs::write(cold.join(path), text).expect("update fresh fixture");
            let live = self.root.join("watch").join(path);
            let staged = live.with_extension("pending");
            fs::write(&staged, text).expect("stage live edit");
            fs::rename(staged, live).expect("save live edit");
        }
        let actual = self.monitor.next(step);
        self.generation += 1;
        assert_eq!(
            actual.get("generation"),
            Some(&JsonValue::Number(f64::from(self.generation))),
            "{step}"
        );
        let mut fresh = CheckProcess::spawn(&cold, &[]);
        let expected = fresh.next(step);
        fresh.assert_exit(step, i32::from(!codes.is_empty()));
        let revision_key = if codes.is_empty() {
            assert_eq!(
                actual.get("event").and_then(JsonValue::as_str),
                Some("check"),
                "{step}: {actual:?}"
            );
            assert_eq!(
                actual.get("diagnostics").and_then(JsonValue::as_array),
                Some(&[][..]),
                "{step}"
            );
            let JsonValue::Object(fields) = expected else {
                panic!("{step}: {expected:?}")
            };
            for (key, value) in fields {
                assert_eq!(actual.get(&key), Some(&value), "{step}: {key}");
            }
            "revision"
        } else {
            assert_eq!(
                actual.get("event").and_then(JsonValue::as_str),
                Some("error"),
                "{step}"
            );
            let diagnostics = actual.get("diagnostics").expect("watch diagnostics");
            assert_eq!(diagnostics, &expected, "{step}: ordered diagnostics");
            let reported_codes: Vec<_> = diagnostics
                .as_array()
                .expect("diagnostic array")
                .iter()
                .map(|diag| {
                    diag.get("code")
                        .and_then(JsonValue::as_str)
                        .expect("diagnostic code")
                })
                .collect();
            assert_eq!(reported_codes, codes, "{step}");
            "observed_revision"
        };
        let revision = actual
            .get(revision_key)
            .and_then(JsonValue::as_str)
            .expect("revision")
            .to_owned();
        let incremental = actual.get("incremental") == Some(&JsonValue::Bool(true));
        (revision, incremental)
    }

    fn finish(self) {
        drop(self.monitor);
        fs::remove_dir_all(self.root).expect("remove test fixture");
    }
}

#[test]
fn caller_repairs_and_undos_match_fresh_checks() {
    let mut checks = WatchChecks::start("packages", |root| {
        package(
            root,
            "app",
            "[dependencies]\nrates = { path = \"../rates\" }\n",
            ORIGINAL_APP,
        );
        package(root, "rates", "", ORIGINAL_RATE);
        fs::write(root.join(BACKUP), ORIGINAL_BACKUP).expect("write backup source");
    });
    let mut check = |step: &str, edit: Option<(&str, &str)>, codes: &[&str]| {
        let (revision, incremental) = checks.check(step, edit, codes);
        if matches!(step, "repair positional caller" | "undo positional caller") {
            assert!(incremental, "{step}");
        }
        revision
    };

    let repaired_app = ORIGINAL_APP.replace("amount: 1i32", "amount: 1i32, fee: 3i32");
    let unrelated = format!("// café\n{repaired_app}");
    let invalid_app = repaired_app.replace("fee: 3i32", "fee: true");
    let repaired_backup = ORIGINAL_BACKUP.replace("price(2i32)", "price(2i32, 4i32)");
    let missing = ["E0309"];
    let both_missing = ["E0309", "E0309"];

    let original = check("start", None, &[]);
    let broken = check(
        "append parameter",
        Some((RATES, REQUIRED_RATE)),
        &both_missing,
    );
    let fixed_one = check(
        "repair positional caller",
        Some((BACKUP, &repaired_backup)),
        &missing,
    );
    assert_ne!(fixed_one, broken);
    assert_eq!(
        check(
            "undo positional caller",
            Some((BACKUP, ORIGINAL_BACKUP)),
            &both_missing
        ),
        broken
    );
    let partial = check("repair named caller", Some((APP, &repaired_app)), &missing);
    let unrelated_edit = check("unrelated comment", Some((APP, &unrelated)), &missing);
    assert_ne!(unrelated_edit, partial);
    assert_eq!(
        check(
            "undo caller repair",
            Some((APP, ORIGINAL_APP)),
            &both_missing
        ),
        broken
    );
    assert_eq!(
        check("undo parameter append", Some((RATES, ORIGINAL_RATE)), &[]),
        original
    );
    assert_eq!(
        check(
            "reapply parameter",
            Some((RATES, REQUIRED_RATE)),
            &both_missing
        ),
        broken
    );
    check(
        "repair with wrong argument type",
        Some((APP, &invalid_app)),
        &["E0309", "E0301"],
    );
    assert_eq!(
        check(
            "correct argument type",
            Some((APP, &repaired_app)),
            &missing
        ),
        partial
    );
    let repaired = check(
        "repair remaining positional caller",
        Some((BACKUP, &repaired_backup)),
        &[],
    );
    check(
        "restore stale signature with repaired callers",
        Some((RATES, ORIGINAL_RATE)),
        &["E0309", "E0309"],
    );
    assert_eq!(
        check(
            "restore matching signature",
            Some((RATES, REQUIRED_RATE)),
            &[]
        ),
        repaired
    );
    assert_eq!(
        check(
            "restore stale positional caller",
            Some((BACKUP, ORIGINAL_BACKUP)),
            &missing
        ),
        partial
    );
    assert_eq!(
        check(
            "restore matching caller",
            Some((BACKUP, &repaired_backup)),
            &[]
        ),
        repaired
    );

    checks.finish();
}

#[test]
fn same_file_positional_repairs_and_undo_remain_incremental() {
    let original = "pub fn before() -> i32 { price(1i32) }
fn price(amount: i32) -> i32 { amount * 2 }
pub fn after() -> i32 { price(2i32) }
pub fn unrelated() -> i32 { 10i32 }
";
    let mut checks = WatchChecks::start("same-file", |root| package(root, "app", "", original));
    checks.check("start same-file watcher", None, &[]);

    let required = original.replace("price(amount: i32)", "price(amount: i32, fee: i32)");
    let repaired_before = required.replace("price(1i32)", "price(1i32, 3i32)");
    let repaired_after = required.replace("price(2i32)", "price(2i32, 4i32)");
    let wrong_type = repaired_after.replace("price(1i32)", "price(1i32, true)");
    let repaired = repaired_after.replace("price(1i32)", "price(1i32, 3i32)");
    let mut incremental = |step: &str, source: &str, codes: &[&str]| {
        let (revision, incremental) = checks.check(step, Some((APP, source)), codes);
        assert!(incremental, "{step}: expected incremental update");
        revision
    };
    let broken = incremental(
        "append parameter in same file",
        &required,
        &["E0309", "E0309"],
    );
    incremental(
        "repair caller before declaration",
        &repaired_before,
        &["E0309"],
    );
    assert_eq!(
        incremental("undo first repair", &required, &["E0309", "E0309"]),
        broken
    );
    let partial = incremental(
        "repair caller after declaration",
        &repaired_after,
        &["E0309"],
    );
    incremental("pass bool to i32 parameter", &wrong_type, &["E0301"]);
    assert_eq!(
        incremental("undo wrong-type repair", &repaired_after, &["E0309"]),
        partial
    );
    let accepted = incremental("redo repair with i32 argument", &repaired, &[]);
    let bad_body = repaired.replace("10i32", "false");
    checks.check("unrelated invalid body", Some((APP, &bad_body)), &["E0301"]);
    let changed_body = repaired.replace("10i32", "11i32");
    let (changed, _) = checks.check("unrelated changed body", Some((APP, &changed_body)), &[]);
    assert_ne!(changed, accepted);
    checks.finish();
}

#[test]
fn named_suffixes_survive_partial_errors_and_signature_first_undo() {
    let source =
        "use rates.{price as quote}\n// café\npub fn total() -> i32 { quote(amount: 3) }\n";
    let mut checks = WatchChecks::start("named", |root| {
        package(
            root,
            "app",
            "[dependencies]\nrates = { path = \"../rates\" }\n",
            source,
        );
        package(root, "rates", "", ORIGINAL_RATE);
    });
    let (original, _) = checks.check("start", None, &[]);
    let extended = ORIGINAL_RATE.replace("amount: i32)", "amount: i32, fee: i32, taxed: bool)");
    let wrong = source.replace("amount: 3)", "amount: 3, taxed: 0)");
    let partial = wrong.replace("taxed: 0", "taxed: true");
    let repaired = partial.replace("taxed: true", "taxed: true, fee: 7");
    let mut update = |step, path, text: &str, codes: &[&str]| {
        let (revision, incremental) = checks.check(step, Some((path, text)), codes);
        assert!(incremental, "{step}");
        revision
    };
    let two = ["E0309", "E0309"];
    update("extend", RATES, &extended, &two);
    update("wrong and missing", APP, &wrong, &["E0301", "E0309"]);
    update("missing fee", APP, &partial, &["E0309"]);
    let valid = update("complete", APP, &repaired, &[]);
    let stale = update("undo signature first", RATES, ORIGINAL_RATE, &two);
    update("remove one extra argument", APP, &partial, &["E0309"]);
    assert_eq!(update("restore both", APP, &repaired, &two), stale);
    assert_eq!(update("restore signature", RATES, &extended, &[]), valid);
    assert_eq!(
        update("undo signature again", RATES, ORIGINAL_RATE, &two),
        stale
    );
    assert_eq!(update("undo caller", APP, source, &[]), original);
    checks.finish();
}

#[test]
fn nested_sibling_repairs_shift_only_enclosing_ends() {
    let call = "price(price(price(1) + price(2)))";
    let source = format!(
        "{ORIGINAL_RATE}// café\npub fn total() -> i32 {{ price(0) + {call} + price(3) }}\n"
    );
    let mut checks = WatchChecks::start("nested", |root| package(root, "app", "", &source));
    let (original, _) = checks.check("start", None, &[]);
    let extended = source.replace(ORIGINAL_RATE, REQUIRED_RATE);
    let partial = extended
        .replace("price(0)", "price(0, 12)")
        .replace("price(1)", "price(1, 345)")
        .replace("price(2)", "price(2, fee: 6)");
    let wrong = partial.replace("))) +", "), true), false) +");
    let repaired = wrong
        .replace("true", "7")
        .replace("false", "8")
        .replace("price(3)", "price(3, 9)");
    let mut update = |step, text: &str, codes: &[&str]| {
        let (revision, incremental) = checks.check(step, Some((APP, text)), codes);
        assert!(incremental, "{step}");
        revision
    };
    let missing = update("extend", &extended, &["E0309"; 6]);
    update("repair siblings", &partial, &["E0309"; 3]);
    update(
        "wrong enclosing types",
        &wrong,
        &["E0301", "E0301", "E0309"],
    );
    update("complete", &repaired, &[]);
    assert_eq!(update("undo repairs", &extended, &["E0309"; 6]), missing);
    assert_eq!(update("undo declaration", &source, &[]), original);
    checks.finish();
}

#[test]
fn staggered_whole_file_repairs_and_undo_publish_one_generation_each() {
    check_staggered_callers("staggered", false, false);
}

#[test]
fn staggered_truncate_and_split_writes_preserve_the_complete_caller_batch() {
    check_staggered_callers("split", true, false);
}

// Linux also tracks IN_CLOSE_WRITE. Keep all eight descriptors open through
// publication so a missing close cannot hide a complete in-place repair.
#[cfg(target_os = "linux")]
#[test]
fn staggered_in_place_writers_do_not_require_close_write() {
    check_staggered_callers("open", false, true);
    check_staggered_callers("open-split", true, true);
}

fn check_staggered_callers(name: &str, split: bool, hold_open: bool) {
    const CALLERS: usize = 8;
    const PREFIX: &str = "use rates.*\n";
    enum Save {
        Whole { staged: PathBuf, live: PathBuf },
        InPlace { file: fs::File, text: String },
    }
    let caller = |i: usize, suffix: &str| {
        format!("{PREFIX}pub fn cost_{i}() -> i32 {{ price(2i32{suffix}) }}\n")
    };
    let mut checks = WatchChecks::start(name, |root| {
        let modules = (0..CALLERS).map(|i| format!("mod item_{i}\n")).collect::<String>();
        package(root, "app", "[dependencies]\nrates = { path = \"../rates\" }\n", &modules);
        package(root, "rates", "", ORIGINAL_RATE);
        for i in 0..CALLERS {
            fs::write(root.join(format!("app/src/item_{i}.slime")), caller(i, ""))
                .expect("original caller");
        }
    });
    checks.check("start", None, &[]);
    let missing = ["E0309"; CALLERS];
    let (broken, incremental) = checks.check("append parameter", Some((RATES, REQUIRED_RATE)), &missing);
    assert!(incremental, "the signature edit must retain the caller overlay");
    for (step, suffix, codes) in [
        ("repair", ", 4i32", &[][..]),
        ("undo", "", &missing[..]),
    ] {
        // Keep unrelated disk I/O out of the timed writer. Opening a file or
        // writing the cold oracle can itself exceed the single-file quiet
        // period under heavy load. No live bytes change during preparation.
        let mut edits = Vec::with_capacity(CALLERS);
        for i in 0..CALLERS {
            let path = format!("app/src/item_{i}.slime");
            let text = caller(i, suffix);
            fs::write(checks.root.join("cold").join(&path), &text).expect("cold caller");
            let live = checks.root.join("watch").join(path);
            let save = if hold_open || (split && (i <= 1 || i == CALLERS / 2)) {
                let file = fs::OpenOptions::new()
                    .write(true)
                    .open(live)
                    .expect("open live caller");
                Save::InPlace { file, text }
            } else {
                let staged = live.with_extension("pending");
                fs::write(&staged, text).expect("stage whole caller");
                Save::Whole { staged, live }
            };
            edits.push(save);
        }
        let mut timings = Vec::with_capacity(CALLERS);
        let start = Instant::now();
        for (i, save) in edits.iter_mut().enumerate() {
            let begin = start.elapsed();
            let partial = split && (i <= 1 || i == CALLERS / 2);
            if let (true, Save::InPlace { file, .. }) = (partial, &mut *save) {
                // Each handle starts at offset zero. Hold the first caller
                // empty and the two later ones partially written.
                file.set_len(0).expect("truncate caller");
                if i != 0 {
                    file.write_all(PREFIX.as_bytes()).expect("start split save");
                }
            }
            let ready = start.elapsed();
            // Stall the split second caller at the first snapshot boundary
            // and both kinds of saves once multiple callers have advanced.
            let gap = match i {
                0 if split => 20,
                0 => 0,
                1 if split => 185,
                _ if i == CALLERS / 2 => 185,
                _ => 22,
            };
            if gap != 0 {
                let pause = Duration::from_millis(gap);
                // Hosted Darwin timers coalesced a 185 ms sleep into 333 ms,
                // beyond the 250 ms batch boundary. Yield until the intended
                // deadline instead. This clock is confined to the test writer.
                #[cfg(target_os = "macos")]
                while start.elapsed() - ready < pause {
                    std::thread::yield_now();
                }
                #[cfg(not(target_os = "macos"))]
                std::thread::sleep(pause);
            }
            let awake = start.elapsed();
            match save {
                Save::Whole { staged, live } => {
                    fs::rename(staged, live).expect("publish whole caller");
                }
                Save::InPlace { file, text } => {
                    let remaining = if hold_open {
                        // Exercise a complete rewrite, including replacing
                        // the prefix that was visible during a split save.
                        file.rewind().expect("rewind caller");
                        file.set_len(0).expect("truncate before rewrite");
                        text.as_str()
                    } else if i == 0 {
                        text.as_str()
                    } else {
                        text.strip_prefix(PREFIX)
                            .expect("caller starts with import")
                    };
                    file.write_all(remaining.as_bytes())
                        .expect("finish split save");
                }
            }
            timings.push((i, begin, ready, awake, start.elapsed()));
        }
        let context =
            format!("{name} {step}, elapsed (caller, begin, ready, awake, published) {timings:?}");
        let (revision, incremental) = checks.check(&context, None, codes);
        assert!(incremental, "{context}");
        if suffix.is_empty() {
            assert_eq!(revision, broken, "{context}");
        }
    }
    checks.finish();
}
