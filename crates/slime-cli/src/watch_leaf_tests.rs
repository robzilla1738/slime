use super::*;

#[test]
fn cached_leaf_syntax_tracks_comment_bursts_and_rejects_unrelated_edits() {
    let id = FileId(4);
    let edition = slime_pkg::Edition::V05;
    let old = "use rates.*\nfn first() -> i32 { 3 }\nfn second() -> i32 { 7 }\n";
    let first = format!("// λ\n{old}");
    let latest = format!("// winter 水\n{old}");
    let parse = |text| slime_syntax::parse_with_edition(id, text, edition).module;
    let cached = || {
        let mut cache = LeafSyntax {
            module: parse(old),
            digest: blake3::hash(old.as_bytes()),
            before_comments: None,
        };
        cache.defer_comment(FileId(2), "other");
        assert!(cache.before_comments.is_none());
        cache.defer_comment(id, old);
        cache.defer_comment(id, &first);
        assert_eq!(cache.before_comments.as_deref(), Some(old));
        cache
    };
    for current in [old, &first, &latest] {
        let resumed = cached().resume(id, edition, current).expect("resume AST");
        assert_eq!(resumed, parse(current));
    }
    assert!(cached().resume(FileId(5), edition, old).is_none());
    assert!(cached().resume(id, slime_pkg::Edition::V04, old).is_none());
    let changed = latest.replace('3', "4");
    assert!(cached().resume(id, edition, &changed).is_none());
    assert!(cached()
        .resume(id, edition, &format!("/// docs\n{old}"))
        .is_none());
    let mut stale = cached();
    stale.digest = blake3::hash(b"wrong");
    assert!(stale.resume(id, edition, &first).is_none());
}

#[test]
fn comment_then_leaf_matches_rebuilt_mir_and_locations() {
    use std::fs;
    let root = std::env::temp_dir().join(format!(
        "slime-watch-comment-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(root.join("src")).expect("fixture");
    fs::write(root.join("slime.toml"), "[package]\nname = \"leaf\"\n").expect("manifest");
    let path = root.join("src/lib.slime");
    let render = |prefix: &str, price: i32| {
        format!("{prefix}pub fn price() -> i32 {{ {price} }}\npub fn tail() -> i32 {{ price() }}\n")
    };
    fs::write(&path, render("", 1)).expect("initial");
    let mut sources = slime_diagnostics::SourceMap::new();
    let mut index = slime_check::DirectCalls::default();
    let options = slime_pkg::CompilePkgOptions {
        offline: true,
        ..Default::default()
    };
    let pkg = slime_pkg::compile_package_tracking_calls(&root, &options, &mut sources, &mut index)
        .expect("initial compile");
    let mut checked = Checked {
        inputs: Inputs::package(&pkg, false).expect("inputs"),
        sources,
        calls: signature::CallSites::new(index, &pkg),
        report: CheckReport::Package(crate::commands::PackageCheck::new(&pkg)),
        package: Some(pkg.mir),
        overlay: None,
        watch_db: None,
        watch_fallback: None,
    };
    for (prefix, price) in [
        ("", 2),
        ("// λ\n", 2),
        ("// 東京\n", 2),
        ("// 東京\n", 300),
        ("", 300),
        ("// 東京\n", 300),
        ("// 東京\n", 4),
        ("", 4),
        ("", 1),
    ] {
        let stage = root.join("stage");
        fs::write(&stage, render(prefix, price)).expect("stage");
        fs::rename(stage, &path).expect("atomic save");
        let next = checked.inputs.snapshot();
        assert!(matches!(checked.patch(next, None), PatchOutcome::Applied));
        assert!(checked.inputs.syntax.is_some());
        let fresh = slime_pkg::compile_package(&root, &options).expect("clean rebuild");
        assert_eq!(
            checked.package.as_ref().expect("patched").functions,
            fresh.mir.functions
        );
        assert_eq!(checked.inputs.files, checked.inputs.snapshot());
    }
}

#[test]
fn plain_check_discards_superseded_diagnostics_before_printing() {
    use std::{fs, process::Command};
    // Run the resident loop with captured streams and EOF after one
    // publication. The first edit lands deterministically during rendering.
    const CHILD: &str = "SLIME_WATCH_RENDER_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                std::thread::current().name().expect("test name"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("capture plain check");
        let out = String::from_utf8_lossy(&output.stdout);
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{out}\n{err}");
        assert_eq!(out.matches("revision 1 (").count(), 1, "{out}");
        assert_eq!(out.matches("ok: demo (0 errors)").count(), 1, "{out}");
        assert!(!err.contains("stale diagnostic"), "{err}");
        assert!(err.contains("current diagnostic"), "{err}");
        return;
    }

    let root = std::env::temp_dir().join(format!("slime-watch-render-{}", std::process::id()));
    fs::create_dir(&root).expect("fixture");
    let file = root.join("demo.slime");
    fs::write(&file, "stale diagnostic").expect("initial");
    let compile = || {
        let text = fs::read_to_string(&file).expect("source");
        let mut inputs = Inputs::default();
        inputs
            .files
            .insert(file.clone(), Some(blake3::hash(text.as_bytes())));
        Ok(Checked {
            inputs,
            sources: slime_diagnostics::SourceMap::new(),
            package: None,
            report: CheckReport::File(text),
            calls: Default::default(),
            overlay: None,
            watch_db: None,
            watch_fallback: None,
        })
    };
    run(
        "demo",
        false,
        Mode::Stdin,
        compile,
        |checked, _, summary| {
            *summary = checked.render(false);
            if summary == "stale diagnostic" {
                fs::write(&file, "current diagnostic").expect("supersede pending check");
            }
            Ok(0)
        },
    )
    .expect("published current check");
}

#[test]
fn test_program_retries_partial_leaf_and_marks_unrecovered_transient_only() {
    use std::fs;
    let root = std::env::temp_dir().join(format!(
        "slime-watch-partial-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(root.join("src")).expect("fixture");
    let root = root.canonicalize().expect("canonical fixture");
    fs::write(root.join("slime.toml"), "[package]\nname = \"leaf\"\n").expect("manifest");
    let path = root.join("src/lib.slime");
    fs::write(&path, "pub fn price() -> i32 { 1 }").expect("initial source");
    let mut program = crate::commands::compile_tests_for_watch(root.to_str().expect("fixture path"))
        .expect("compile test program");
    let mut watcher = Notifications::new(&program.inputs);
    let id = program.inputs.patchable[&path].0;

    // A partial non-empty snapshot completed before retry must stay incremental.
    fs::write(&path, "pub fn price() -> i32 { ").expect("partial");
    let partial = program.inputs.snapshot();
    fs::write(&path, "pub fn price() -> i32 { 2 }").expect("complete");
    assert!(matches!(
        program.patch(partial, Some(&mut watcher)),
        PatchOutcome::Applied
    ));
    assert_eq!(
        program.sources.get(id).expect("source").source(),
        "pub fn price() -> i32 { 2 }"
    );

    // Unrecovered empty and partial snapshots return Transient without mutation.
    fs::write(&path, "").expect("empty");
    let empty = program.inputs.snapshot();
    assert!(matches!(
        program.patch(empty.clone(), Some(&mut watcher)),
        PatchOutcome::Transient(ref snapshot) if snapshot == &empty
    ));
    assert_eq!(
        program.sources.get(id).expect("source").source(),
        "pub fn price() -> i32 { 2 }"
    );

    fs::write(&path, "pub fn price() -> i32 { ").expect("partial again");
    let partial = program.inputs.snapshot();
    assert!(matches!(
        program.patch(partial.clone(), Some(&mut watcher)),
        PatchOutcome::Transient(ref snapshot) if snapshot == &partial
    ));
    assert_eq!(
        program.sources.get(id).expect("source").source(),
        "pub fn price() -> i32 { 2 }"
    );

    // A complete non-leaf edit (signature change) is Failed, not Transient.
    fs::write(&path, "pub fn price(fee: i32) -> i32 { fee }").expect("signature change");
    let sig = program.inputs.snapshot();
    assert!(matches!(
        program.patch(sig, Some(&mut watcher)),
        PatchOutcome::Failed
    ));

    // Reverting an empty snapshot back to the previous bytes succeeds in place.
    fs::write(&path, "pub fn price() -> i32 { 2 }").expect("revert");
    assert!(matches!(
        program.patch(empty, Some(&mut watcher)),
        PatchOutcome::Applied
    ));
    fs::remove_dir_all(root).expect("clean fixture");
}

#[test]
fn resident_survives_transient_write_during_failed_compile_and_reports_persistent_empty() {
    use std::{cell::Cell, fs, process::Command};
    const CHILD: &str = "SLIME_WATCH_TRANSIENT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                std::thread::current().name().expect("test name"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("capture transient watch");
        let out = String::from_utf8_lossy(&output.stdout);
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{out}\n{err}");
        let events: Vec<_> = out.lines().filter(|line| line.starts_with('{')).collect();
        assert_eq!(events.len(), 4, "{out}");
        assert!(
            events[0].contains(r#""event":"tests","generation":1"#)
                && events[0].contains(r#""incremental":false"#)
                && events[0].contains(r#""origin":0"#),
            "{}",
            events[0]
        );
        assert!(
            events[1].contains(r#""event":"tests","generation":2"#)
                && events[1].contains(r#""incremental":true"#)
                && events[1].contains(r#""wakeup":"retry""#)
                && events[1].contains(r#""origin":0"#),
            "{}",
            events[1]
        );
        assert!(
            events[2].contains(r#""event":"tests","generation":3"#)
                && events[2].contains(r#""incremental":false"#)
                && events[2].contains(r#""origin":1"#),
            "{}",
            events[2]
        );
        assert!(
            events[3].contains(r#""event":"error","generation":4"#)
                && events[3].contains(r#""message":"empty module""#),
            "{}",
            events[3]
        );
        return;
    }

    struct FakeRevision {
        inputs: Inputs,
        path: PathBuf,
        origin: u8,
        value: String,
    }

    impl Revision for FakeRevision {
        fn inputs(&self) -> &Inputs {
            &self.inputs
        }
        fn into_inputs(self) -> Inputs {
            self.inputs
        }
        fn patch(&mut self, files: Snapshot, _watcher: Option<&mut Notifications>) -> PatchOutcome {
            let text = std::fs::read_to_string(&self.path).expect("read");
            if text.is_empty() {
                return PatchOutcome::Transient(files);
            }
            if text == "sig" {
                return PatchOutcome::Failed;
            }
            self.value = text;
            self.inputs.files = files;
            PatchOutcome::Applied
        }
        fn publish(&mut self, _file: &str) {
            match (self.origin, self.value.as_str()) {
                (0, "v1") | (1, "sig") => std::fs::write(&self.path, "").expect("truncate"),
                (0, "v2") => std::fs::write(&self.path, "sig").expect("non-transient edit"),
                _ => {}
            }
        }
    }

    let root = std::env::temp_dir().join(format!(
        "slime-watch-transient-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir(&root).expect("fixture");
    let file = root.join("demo.slime");
    fs::write(&file, "v1").expect("initial");

    let build = |origin: u8| {
        let value = fs::read_to_string(&file).expect("source");
        let mut inputs = Inputs::default();
        inputs
            .files
            .insert(file.clone(), Some(blake3::hash(value.as_bytes())));
        inputs.patchable.insert(file.clone(), (FileId(0), slime_pkg::Edition::V05));
        FakeRevision {
            inputs,
            path: file.clone(),
            origin,
            value,
        }
    };

    let compiles = Cell::new(0u8);
    let result = run(
        "demo",
        true,
        Mode::Tests,
        || {
            let n = compiles.get();
            compiles.set(n + 1);
            match n {
                0 => Ok(build(0)),
                1 => {
                    // Finish the stalled write during the failing cold compile.
                    fs::write(&file, "v2").expect("finish write");
                    Err("empty module".to_owned())
                }
                2 => Ok(build(1)),
                3 => Err("empty module".to_owned()),
                _ => Ok(build(2)),
            }
        },
        |rev, _, summary| {
            if rev.origin == 2 {
                return Err("done".to_owned());
            }
            *summary = format!(r#"{{"origin":{}}}"#, rev.origin);
            Ok(0)
        },
    );
    fs::remove_dir_all(root).expect("clean fixture");
    assert_eq!(result, Err("done".to_owned()));
}
