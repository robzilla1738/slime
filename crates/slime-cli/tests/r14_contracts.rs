//! R14 independent contract proofs: Net.wait examples, interpolation, vec length,
//! and capability diagnostics.
use slime_diagnostics::builtins::{find_entry, BuiltinKind};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-r14-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, source: &str) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, source).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run slime")
}

fn assert_ok(out: &Output, context: &str) {
    assert!(
        out.status.success(),
        "{context}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn net_wait_contract_example_checks_and_runs_on_all_claimed_targets() {
    let entry = find_entry("Net", "wait", BuiltinKind::Cap).expect("Net.wait contract entry");
    let dir = TempDir::new("netwait-contract");
    let file = dir.write("net_wait.slime", entry.example);
    let file = file.to_str().expect("utf8 path");

    let check = slime_in(&dir.0, &["check", file]);
    assert_ok(&check, "Net.wait contract example must check");

    for backend in ["vm", "jit", "native"] {
        let out = slime_in(
            &dir.0,
            &["run", file, "--no-record", "--backend", backend],
        );
        assert_ok(&out, &format!("Net.wait contract example failed on {backend}"));
    }
}

#[test]
fn net_wait_live_loopback_runs_with_grant_and_denies_without() {
    let dir = TempDir::new("netwait-live");
    let file = dir.write(
        "live.slime",
        r#"
pub fn main() -> i32 uses { Net, Clock } {
    let l = match Net.tcp_listen_addr("127.0.0.1:0") {
        Ok(l) => l,
        Err(_) => { return 10 },
    }
    let ch: Chan<i32> = Chan.bounded(1usize)
    let cs: Vec<TcpStream> = Vec.new()
    let mut score = 0
    match Net.wait(l, cs, ch, Clock.deadline_after_ns(5000000u64)) {
        WaitEvent.TimeUp => { score = score + 1 },
        WaitEvent.Visitor(s) => { let _ = s.close(); score = score + 100 },
        WaitEvent.Ready(_) => { score = score + 200 },
        WaitEvent.Message(_) => { score = score + 300 },
    }
    let _ = ch.try_send_owned(7)
    match Net.wait(l, cs, ch, Clock.deadline_after_ns(1000000000u64)) {
        WaitEvent.Message(v) => { if v == 7 { score = score + 10 } },
        WaitEvent.Visitor(s) => { let _ = s.close(); score = score + 400 },
        WaitEvent.Ready(_) => { score = score + 500 },
        WaitEvent.TimeUp => { score = score + 600 },
    }
    for s in cs { let _ = s.close() }
    ch.close()
    let _ = l.close()
    println(score)
    0
}
"#,
    );
    let file = file.to_str().expect("utf8 path");

    let check = slime_in(&dir.0, &["check", file]);
    assert_ok(&check, "live Net.wait loopback example must check");

    for backend in ["vm", "jit", "native"] {
        let granted = slime_in(
            &dir.0,
            &[
                "run",
                file,
                "--backend",
                backend,
                "--no-record",
                "--grant-net",
                "loopback",
            ],
        );
        assert_ok(&granted, &format!("live Net.wait failed on {backend}"));
        assert_eq!(
            String::from_utf8_lossy(&granted.stdout),
            "11\n0\n",
            "live Net.wait score on {backend}"
        );

        let denied = slime_in(&dir.0, &["run", file, "--backend", backend, "--no-record"]);
        assert_ok(&denied, &format!("unprivileged Net.wait run failed on {backend}"));
        assert_eq!(
            String::from_utf8_lossy(&denied.stdout),
            "10\n",
            "default-deny must stop Net.wait listen on {backend}"
        );
    }
}

#[test]
fn unavailable_capability_never_suggests_adding_an_effect_already_declared() {
    let dir = TempDir::new("unavailable-cap");
    for (cap, source) in [
        ("Chan", "pub fn main() uses { Chan } {}\n"),
        ("Mail", "capability Mail { fn send() }\nfn main() uses { Mail } {}\n"),
    ] {
        let file = dir.write(&format!("{cap}.slime"), source);
        let out = slime_in(&dir.0, &["check", file.to_str().expect("utf8 path")]);
        assert!(!out.status.success(), "{cap}: unexpectedly checked");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("E0315"), "{cap}: missing E0315:\n{stderr}");
        assert!(
            stderr.contains("no runtime provider"),
            "{cap}: expected provider diagnostic:\n{stderr}"
        );
        assert!(
            !stderr.contains(&format!("add `{cap}` to `uses")),
            "{cap}: circular suggestion to add a declared effect:\n{stderr}"
        );
    }
}

#[test]
fn missing_capability_still_suggests_the_declaration() {
    let dir = TempDir::new("missing-cap");
    let file = dir.write(
        "missing.slime",
        "fn main() {\n    let _ = Clock.deadline_after_ns(0u64)\n}\n",
    );
    let out = slime_in(&dir.0, &["check", file.to_str().expect("utf8 path")]);
    assert!(!out.status.success(), "missing capability unexpectedly checked");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E0315"), "missing E0315:\n{stderr}");
    assert!(
        stderr.contains("add `uses { Clock }`"),
        "missing capability must keep its fix suggestion:\n{stderr}"
    );
}

#[test]
fn vec3_length_alias_matches_expected_lengths_on_vm_jit_native() {
    let dir = TempDir::new("vec-length");
    let file = dir.write(
        "vecs.slime",
        r#"
pub fn main() {
    let v = vec3(3.0, 4.0, 0.0)
    println(v.length().round_i32())
    println(v.len().round_i32())
    println(length(v).round_i32())
    println(vec3(-3.0, -4.0, 0.0).length().round_i32())
    println(vec3(1.0, 2.0, 2.0).length().round_i32())
    println(vec4(2.0, 3.0, 6.0, 0.0).length().round_i32())
    println(vec2(5.0, 12.0).length().round_i32())
}
"#,
    );
    let file = file.to_str().expect("utf8 path");
    let check = slime_in(&dir.0, &["check", file]);
    assert_ok(&check, "vec length contract must check");

    // Independent oracle: 3-4-5, 1-2-2, 2-3-6 and 5-12-13 Pythagorean lengths.
    let expected = "5\n5\n5\n5\n3\n7\n13\n";
    for backend in ["vm", "jit", "native"] {
        let out = slime_in(&dir.0, &["run", file, "--no-record", "--backend", backend]);
        assert_ok(&out, &format!("vec length failed on {backend}"));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "vec length output on {backend}"
        );
    }
}

#[test]
fn interpolation_contract_and_fix_idempotence() {
    let dir = TempDir::new("interpolation");

    let escaped = dir.write(
        "escaped.slime",
        "fn greet() -> str { \"hello {{world}}\" }\npub fn main() { println(greet()) }\n",
    );
    let interpolated = dir.write(
        "interpolated.slime",
        "fn greet(world: i32) -> String { \"hello {world}\" }\npub fn main() { println(greet(7)) }\n",
    );
    for (path, expected) in [(&escaped, "hello {world}\n"), (&interpolated, "hello 7\n")] {
        let path = path.to_str().expect("utf8 path");
        assert_ok(&slime_in(&dir.0, &["check", path]), &format!("check {path}"));
        for backend in ["vm", "jit", "native"] {
            let out = slime_in(&dir.0, &["run", path, "--no-record", "--backend", backend]);
            assert_ok(&out, &format!("{path} on {backend}"));
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                expected,
                "{path} output on {backend}"
            );
        }
    }

    let undefined = dir.write("undefined.slime", "fn f() -> String { \"hello {world}\" }\n");
    let out = slime_in(&dir.0, &["check", undefined.to_str().expect("utf8 path")]);
    assert!(!out.status.success(), "undefined interpolation unexpectedly checked");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E0211") && stderr.contains("world"),
        "undefined interpolation diagnostic:\n{stderr}"
    );

    let valid = dir.write(
        "valid.slime",
        "fn greet() -> str { \"hello {{world}}\" }\nfn count(world: i32) -> String { \"hello {world}\" }\npub fn main() { println(greet()); println(count(7)) }\n",
    );
    let original = fs::read(&valid).expect("read valid fixture");
    for round in 1..=2 {
        let out = slime_in(&dir.0, &["fix", valid.to_str().expect("utf8 path")]);
        assert_ok(&out, &format!("slime fix round {round}"));
        assert_eq!(fs::read(&valid).expect("read fixed fixture"), original, "valid code changed on round {round}");
    }

    let v04 = dir.0.join("v04");
    fs::create_dir_all(v04.join("src")).expect("create v04 package");
    fs::write(
        v04.join("slime.toml"),
        "[package]\nname = \"v04\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"v04\"\npath = \"src/main.slime\"\n",
    )
    .expect("write manifest");
    fs::write(
        v04.join("src/main.slime"),
        "pub fn main() {\n    let world = 7\n    println(\"hello {world}\")\n}\n",
    )
    .expect("write v04 main");
    let check = slime_in(&v04, &["check", "."]);
    assert_ok(&check, "edition 0.4 literal braces check");
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("W0101"),
        "edition 0.4 must warn before 0.5 interpolation:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let out = slime_in(&v04, &["run", ".", "--no-record", "--backend", "vm"]);
    assert_ok(&out, "edition 0.4 literal braces");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello {world}\n");
}
