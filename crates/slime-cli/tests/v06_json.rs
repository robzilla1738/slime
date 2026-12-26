//! Exercise the installed std.serde front door. Node checks both actual JSON
//! syntax and the exact binary64 value, independently of Slime's decoder.
use std::process::Command;

const SOURCE: &str = "tests/fixtures/v06_serde.slime";

fn run(command: &mut Command) -> Vec<u8> {
    let output = command.output().expect("run fixture command");
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    output.stdout
}

#[test]
fn nested_json_roundtrips_with_independent_number_validation() {
    let mut reference = None;
    for backend in ["vm", "jit", "native"] {
        let json = run(Command::new(env!("CARGO_BIN_EXE_slime")).args([
            "run",
            SOURCE,
            "--no-record",
            "--backend",
            backend,
        ]));
        if let Some(expected) = &reference {
            assert_eq!(&json, expected, "{backend} changed the encoding");
        } else {
            run(Command::new("node")
                .args([
                    "-e",
                    r#"
const assert = require('node:assert/strict');
const actual = process.argv[1].trim().split(/\r?\n/).map(line => JSON.parse(line));
const values = [-0, 1.25, -1.125, 0.1, 1e-7, 1e20, Number.MIN_VALUE, 2 ** -1022, Number.MAX_VALUE];
assert.deepEqual(actual, values.map(price => ({qty: 2, price})));
"#,
                ])
                .arg(std::str::from_utf8(&json).expect("UTF-8 JSON")));
            reference = Some(json);
        }
    }
}

#[test]
fn nested_json_in_freestanding_wasm() {
    let dir = std::env::temp_dir().join(format!("slime-json-web-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("create web test directory");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .args([
            "build",
            SOURCE,
            "--lib",
            "--target",
            "web",
            "--release",
            "--out",
        ])
        .arg(&dir));
    run(Command::new("node").current_dir(&dir).args([
        "-e",
        r#"
const moduleBytes = require('node:fs').readFileSync('v06_serde.wasm');
const wasm = new WebAssembly.Instance(new WebAssembly.Module(moduleBytes), {});
require('node:assert/strict').equal(wasm.exports.verify_json(), 0);
"#,
    ]));
    std::fs::remove_dir_all(dir).expect("clean temporary artifacts");
}

#[test]
fn reflection_checks_enum_identity_and_optional_loan_lifetime() {
    let dir = std::env::temp_dir().join(format!("slime-json-negative-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("create diagnostic test directory");
    for (code, source) in [
        (
            "E0301",
            "enum A { One, Two }\nenum B { Red, Green }\npub fn main() { comptime for v in A.variants { assert v.matches(B.Red) } }",
        ),
        (
            "E0318",
            r#"use std.serde.{json_decode_struct}
            struct Line { qty: u32 }
            struct Order { lines: Vec<Line> }
            pub fn main() {
                let mut order = Order { lines: Vec.new() }
                let _ = json_decode_struct("{}", mut order)
            }"#,
        ),
        (
            "E0404",
            r#"pub fn main() {
                let mut saved = Some(String.from("old"))
                if let Some(item) = saved.as_view() {
                    saved = None
                    println(item.as_str())
                }
            }"#,
        ),
    ] {
        let path = dir.join(format!("{code}.slime"));
        std::fs::write(&path, source).expect("write invalid program");
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("check")
            .arg(path)
            .output()
            .expect("check invalid program");
        assert!(!output.status.success(), "accepted invalid program {source}");
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(code), "{diagnostic}");
    }
    std::fs::remove_dir_all(dir).expect("clean temporary artifacts");
}
