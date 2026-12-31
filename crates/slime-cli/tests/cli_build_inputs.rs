//! Exercise Cargo freshness and the real compiler provenance script without linking Slime.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Checkout(PathBuf);

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("mkdir");
    fs::write(path, bytes).expect("write fixture");
}

fn copy_assets(source: &Path, dest: &Path) {
    for entry in fs::read_dir(source).expect("assets") {
        let entry = entry.expect("asset");
        let path = dest.join(entry.file_name());
        if entry.path().is_dir() {
            copy_assets(&entry.path(), &path);
        } else {
            write(&path, fs::read(entry.path()).expect("read asset"));
        }
    }
}

impl Checkout {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("compiler-inputs-{}-{nonce}", std::process::id()));
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for dir in [
            "onboarding/starters",
            "skills/slime",
            "runtime/slime-rt-web",
        ] {
            copy_assets(&repo.join(dir), &root.join(dir));
        }
        write(
            &root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/slime-cli\"]\nresolver = \"2\"\n",
        );
        let cli = root.join("crates/slime-cli");
        write(
            &cli.join("Cargo.toml"),
            r#"
[package]
name = "slime"
version = "0.0.1"
edition = "2021"
[build-dependencies]
flate2 = { version = "1", default-features = false, features = ["rust_backend"] }
"#,
        );
        write(&cli.join("build.rs"), include_str!("../build.rs"));
        write(&cli.join("src/commands/check/mod.rs"), "");
        write(&cli.join("tests/example.rs"), "");
        write(
            &cli.join("src/main.rs"),
            r#"fn main() { println!("{}", env!("SLIME_COMPILER_CONTENT_SHA256")); }"#,
        );
        for dir in ["slime-net", "slime-wasm"] {
            write(&root.join("crates").join(dir).join("src/lib.rs"), "");
            write(&root.join("crates").join(dir).join("Cargo.toml"), "");
        }
        write(&root.join("std/json.slime"), "source");
        Self(root)
    }

    #[track_caller]
    fn build(&self, fresh: bool) -> String {
        let target = self.0.join("target");
        let build = Command::new(env!("CARGO"))
            .args(["check", "--offline", "--message-format=json"])
            .current_dir(&self.0)
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .expect("Cargo fixture");
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let output = String::from_utf8(build.stdout).expect("cargo messages");
        let binary = output
            .lines()
            .find(|line| line.contains(r#""kind":["bin"]"#))
            .expect("binary artifact");
        assert!(binary.contains(&format!(r#""fresh":{fresh}"#)), "{binary}");
        let (_, receipt) = output
            .split_once(r#""SLIME_COMPILER_CONTENT_SHA256",""#)
            .expect("compiler digest in build-script-executed");
        let (digest, _) = receipt.split_once('"').expect("digest string");
        assert_eq!(digest.len(), 64);
        digest.to_owned()
    }
}

#[test]
fn cargo_rebuilds_for_source_membership_but_not_standalone_targets() {
    let fixture = Checkout::new();
    let baseline = fixture.build(false);
    assert_eq!(baseline, fixture.build(true));
    for artifact in [
        "target/standalone/slime-net-ffi/release/libslime_net_ffi.a",
        "target/standalone/slime-wasm/debug/slime.wasm",
    ] {
        write(&fixture.0.join(artifact), "output");
    }
    assert_eq!(baseline, fixture.build(true));
    let script = fixture.0.join("crates/slime-net/build.rs");
    write(&script, "fn main() {}\n");
    assert_ne!(baseline, fixture.build(false));
    fs::remove_file(script).expect("remove fixture build script");
    assert_eq!(baseline, fixture.build(false));
    let source = fixture.0.join("crates/slime-net/src/new/module.rs");
    write(&source, "fn fresh() {}\n");
    let added = fixture.build(false);
    assert_ne!(added, baseline);
    write(&source, "fn changed() {}\n");
    let changed = fixture.build(false);
    assert_ne!(changed, added);
    fs::remove_file(source).expect("remove fixture source");
    assert_eq!(baseline, fixture.build(false));
    let clean = Checkout::new();
    write(
        &clean.0.join("runtime/contracts/__pycache__/helper.pyc"),
        "cache",
    );
    assert_eq!(baseline, clean.build(false));
}
