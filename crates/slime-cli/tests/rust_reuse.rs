//! A downstream Cargo project must see one consistent Rust API and native
//! archive across repeated builds, even when only the archive changes.
#![cfg(unix)]

use slime_lsp::json::{parse_json, JsonValue};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const RECEIPT: &str = "records.slime-native.json";
const MEMBERS: [&str; 6] = [
    "Cargo.toml",
    "build.rs",
    "src/lib.rs",
    "records.h",
    "librecords.o",
    "librecords.a",
];

type Digests = BTreeMap<&'static str, String>;

fn run(command: &mut Command) -> String {
    let output = command.output().expect("launch tool");
    assert!(output.status.success(), "{command:?}: {output:?}");
    String::from_utf8(output.stdout).expect("UTF-8 output")
}

fn snapshot(out: &Path) -> Digests {
    let body = fs::read_to_string(out.join(RECEIPT)).expect("published receipt");
    let receipt = parse_json(&body).expect("valid receipt JSON");
    assert_eq!(
        receipt.get("schema_version").and_then(JsonValue::as_u64),
        Some(1)
    );
    let entries = receipt
        .get("artifacts")
        .and_then(JsonValue::as_array)
        .expect("receipt members");
    assert_eq!(entries.len(), MEMBERS.len());
    let mut digests = BTreeMap::from([(RECEIPT, slime_pkg::sha256_hex(body.as_bytes()))]);
    for name in MEMBERS {
        let member = entries
            .iter()
            .find(|entry| entry.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("receipt missing {name}: {body}"));
        let data = fs::read(out.join(name)).expect("read published member");
        assert!(!data.is_empty(), "empty {name}");
        let digest = slime_pkg::sha256_hex(&data);
        assert_eq!(
            member.get("bytes").and_then(JsonValue::as_usize),
            Some(data.len()),
            "{name}"
        );
        assert_eq!(
            member.get("sha256").and_then(JsonValue::as_str),
            Some(digest.as_str()),
            "{name}"
        );
        digests.insert(name, digest);
    }
    digests
}

fn compiler(root: &Path, out: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slime"));
    command
        .current_dir(root)
        .env("SLIME_CACHE_DIR", root.join("cache"))
        .args([
            "build",
            "records.slime",
            "--target",
            "rust",
            "--lib",
            "--offline",
            "--json",
            "--out",
        ])
        .arg(out);
    command
}

fn build(root: &Path, out: &Path, reuse: Option<&str>) -> Digests {
    let mut command = compiler(root, out);
    if reuse.is_some() {
        command.arg("--reuse");
    }
    let report = parse_json(&run(&mut command)).expect("build JSON");
    assert_eq!(report.get("ok"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        report.get("native_reuse").and_then(JsonValue::as_str),
        reuse
    );
    assert_eq!(
        report.get("native_reuse_basis").and_then(JsonValue::as_str),
        (reuse == Some("hit")).then_some("mir")
    );
    let files = snapshot(out);
    assert_eq!(
        report.get("c_header_sha256").and_then(JsonValue::as_str),
        Some(files["records.h"].as_str())
    );
    let mut paths: Vec<_> = report
        .get("artifacts")
        .and_then(JsonValue::as_array)
        .expect("reported files")
        .iter()
        .map(|v| PathBuf::from(v.as_str().expect("artifact path")))
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        files.keys().map(|name| out.join(name)).collect::<Vec<_>>()
    );
    files
}

#[test]
fn cargo_relinks_behavior_changes_and_recompiles_changed_layouts() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("slime-rust-{}-{nonce}", std::process::id()));
    let source = root.join("records.slime");
    let live = root.join("live");
    let caller = root.join("caller");
    fs::create_dir_all(caller.join("src")).expect("create Cargo project");
    fs::write(
        caller.join("Cargo.toml"),
        r#"
[package]
name = "caller"
version = "0.1.0"
edition = "2021"
[features]
tagged = []
[dependencies]
records = { path = "../live" }
"#,
    )
    .expect("write caller manifest");
    fs::write(
        caller.join("src/main.rs"),
        r#"#![forbid(unsafe_code)]
use records::{quote, Parcel};
use std::mem::{align_of, offset_of, size_of};

fn main() {
    let mut parcel = Parcel {
        x: 7, y: 13,
        #[cfg(feature = "tagged")]
        tag: 19,
    };
    #[cfg(feature = "tagged")]
    assert_eq!(offset_of!(Parcel, tag), 0);
    println!("{} {} {} {} {}", size_of::<Parcel>(), align_of::<Parcel>(),
        offset_of!(Parcel, x), offset_of!(Parcel, y), quote(&mut parcel));
}
"#,
    )
    .expect("write safe caller");
    let observe = |tagged| {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .current_dir(&caller)
            .args(["run", "--offline", "--quiet", "--target-dir", "target"]);
        if tagged {
            cargo.args(["--features", "tagged"]);
        }
        run(&mut cargo)
    };

    // Keep old handles open so the OS cannot recycle their inodes.
    let interfaces = ["Cargo.toml", "build.rs", "src/lib.rs", "records.h"];
    let identity = |file: &fs::File| {
        let meta = file.metadata().expect("interface metadata");
        (meta.ino(), meta.modified().expect("last write"))
    };
    let mut previous: Option<(&str, Digests)> = None;
    for (index, (fields, adjustment, expected)) in [
        ("pub x: i32, pub y: i32", "0", "8 4 0 4 713"),
        ("pub x: i32, pub y: i32", "5", "8 4 0 4 718"),
        ("pub y: i32, pub x: i32", "5", "8 4 4 0 718"),
        (
            "pub tag: i32, pub x: i32, pub y: i32",
            "p.tag * 10000",
            "12 4 4 8 190713",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("@copy\npub struct Parcel {{ {fields} }}\n@export\npub fn quote(mut p: Parcel) -> i32 {{ p.x * 100 + p.y + {adjustment} }}\n");
        fs::write(&source, &text).expect("write valid revision");
        let clean = build(&root, &root.join(format!("fresh-{index}")), None);
        if let Some((old_fields, old)) = &previous {
            assert_ne!(old["librecords.a"], clean["librecords.a"]);
            for name in ["records.h", "src/lib.rs"] {
                assert_eq!(
                    old[name] == clean[name],
                    *old_fields == fields,
                    "{name} revision {index}"
                );
            }
        }
        let tagged = fields.contains("tag");
        for decision in ["miss", "hit"] {
            let retained = interfaces
                .iter()
                .filter(|&&name| {
                    decision == "hit"
                        || previous
                            .as_ref()
                            .is_some_and(|(_, old)| old[name] == clean[name])
                })
                .map(|name| {
                    let path = live.join(name);
                    let file = fs::File::open(&path).expect("retained interface");
                    (path, identity(&file), file)
                })
                .collect::<Vec<_>>();
            assert_eq!(build(&root, &live, Some(decision)), clean);
            for (path, before, _handle) in retained {
                let current = fs::File::open(&path).expect("published interface");
                assert_eq!(before, identity(&current), "replaced unchanged {path:?}");
            }
            assert_eq!(observe(tagged).trim(), expected);
        }
        previous = Some((fields, clean));
    }

    let (_, published) = previous.expect("valid revision");
    // A full rebuild must leave unchanged Cargo inputs in place. The old
    // receipt alone must not hide damage to an installed member.
    let installed = MEMBERS
        .into_iter()
        .chain([RECEIPT])
        .map(|name| {
            let path = live.join(name);
            let file = fs::File::open(&path).expect("published artifact");
            (path, identity(&file), file)
        })
        .collect::<Vec<_>>();
    assert_eq!(build(&root, &live, None), published);
    for (path, before, _handle) in installed {
        let current = fs::File::open(&path).expect("rebuilt artifact");
        assert_eq!(before, identity(&current), "touched identical {path:?}");
    }
    for name in ["librecords.a", "src/lib.rs", RECEIPT] {
        let path = live.join(name);
        let mut bytes = fs::read(&path).expect("read current file");
        *bytes.last_mut().expect("nonempty published artifact") ^= 1;
        fs::write(&path, bytes).expect("simulate damage without changing length");
        assert_eq!(build(&root, &live, None), published);
    }
    assert_eq!(observe(true).trim(), "12 4 4 8 190713");
    let valid = fs::read(&source).expect("last valid source");
    fs::write(&source, "@export\npub fn broken() -> i32 { true }\n")
        .expect("write invalid revision");
    let failed = compiler(&root, &live)
        .arg("--reuse")
        .output()
        .expect("reject invalid source");
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("E0301"),
        "{failed:?}"
    );
    assert_eq!(snapshot(&live), published);
    assert!(!live.join(".slime-native/pending").exists());
    assert_eq!(observe(true).trim(), "12 4 4 8 190713");
    fs::write(source, valid).expect("restore valid source");
    assert_eq!(build(&root, &live, Some("hit")), published);
}
