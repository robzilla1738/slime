//! A custom host can reserve buffers even when its kernel has no heap use.
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn explicit_web_exports_share_an_opt_in_allocator() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-host-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).expect("fixture directory");
    let source = dir.join("kernel.slime");
    fs::write(
        &source,
        "@export\npub fn step(n: u32) -> u32 { helper(n) }\nfn helper(n: u32) -> u32 { n }\n",
    )
    .expect("kernel");
    for enabled in [false, true] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_slime"));
        build
            .arg("build")
            .arg(&source)
            .args(["--target", "web", "--lib", "--release", "--out"])
            .arg(&dir);
        if enabled {
            build.arg("--host-allocator");
        }
        let built = build.output().expect("build");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let result = Command::new("node")
            .arg("-e")
            .arg(
                r#"
const assert = require('node:assert/strict');
const moduleBytes = require('node:fs').readFileSync(process.argv[1]);
const x = new WebAssembly.Instance(new WebAssembly.Module(moduleBytes), {}).exports;
assert.equal(x.step(23), 23);
assert.equal(x.helper, undefined);
if (process.argv[2] === "true") {
  const start = x.__slime_bump_alloc(33, 64) >>> 0;
  assert(start > 0 && start % 64 === 0);
  new Uint8Array(x.memory.buffer)[start] = 41;
  const before = x.memory.buffer.byteLength;
  const next = x.__slime_bump_alloc(before, 16) >>> 0;
  assert(next >= start + 33 && next % 16 === 0);
  assert(x.memory.buffer.byteLength >= next + before);
  assert.equal(new Uint8Array(x.memory.buffer)[start], 41);
} else {
  assert.equal(x.__slime_bump_alloc, undefined);
}
"#,
            )
            .arg(dir.join("kernel.wasm"))
            .arg(enabled.to_string())
            .output()
            .expect("node");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let invalid = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("build")
        .arg(&source)
        .args(["--target", "native", "--host-allocator"])
        .output()
        .expect("reject native");
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("--host-allocator requires --target web")
    );
}
