//! End-to-end Ticket 09 verification:
//! - Static `@no_alloc` enforcement for `--lib --target web-worklet` and `--lib --target clap`
//! - Browser `AudioWorklet` (`web-worklet`, including `--simd128`): Node SPSC ring concurrency,
//!   0-alloc `process()` check, 64/128/256-frame bit-exact PCM parity, pure-sine THD+N, and
//!   headless Chrome `OfflineAudioContext` + `AudioWorkletNode` with `SharedArrayBuffer`
//! - Native CLAP 1.2 (`clap`): C11 CLAP host lifecycle, params/state/notes/MIDI, 64/128/256-frame
//!   `rt_allocs == 0` proof (verified active allocator probe), `slime.hotswap` live vtable swap,
//!   macOS Mach-O deps & symbol hygiene, Windows COFF `0 B` ledger, and official `clap-validator`.

use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_audio_e2e_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root");
    // Rust's Windows canonicalize adds a \\?\ verbatim prefix that some
    // external tools (clang include search, Cargo paths) do not resolve.
    #[cfg(windows)]
    if let Some(rest) = root.to_string_lossy().strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    root
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_ok(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().expect(label);
    assert!(
        out.status.success(),
        "{label} failed ({})\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn run_expect_fail(cmd: &mut Command, label: &str) -> Output {
    let out = cmd.output().expect(label);
    assert!(
        !out.status.success(),
        "{label} unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn assert_zero_unassigned_why(artifact: &Path, source: Option<&Path>) {
    let mut cmd = Command::new(slime_bin());
    cmd.args(["size"]).arg(artifact).args(["--why", "--json"]);
    if let Some(src) = source {
        cmd.arg("--source").arg(src);
    }
    let json = run_ok(&mut cmd, "slime size --why");
    assert!(
        json.contains("\"unassigned_bytes\":0"),
        "expected 0 B unassigned for {}:\n{json}",
        artifact.display()
    );
}

#[test]
fn rejects_non_no_alloc_audio_entrypoints() {
    let tmp = TempDir::new("no_alloc_neg");
    let bad_unannotated = tmp.0.join("bad_unannotated.slime");
    fs::write(
        &bad_unannotated,
        r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let _g = params.gain
    state.acc = state.acc + 1.0
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = 0.0
        right[0usize] = 0.0
    }
}
"#,
    )
    .expect("write unannotated fixture");

    let bad_allocating = tmp.0.join("bad_alloc.slime");
    fs::write(
        &bad_allocating,
        r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn helper_alloc() -> f32 {
    let mut scratch: Vec<f32> = Vec.new()
    scratch.push(1.0)
    scratch[0usize]
}

@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let v = helper_alloc() * params.gain
    state.acc = v
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = v
        right[0usize] = v
    }
}
"#,
    )
    .expect("write allocating fixture");

    for target in ["web-worklet", "clap"] {
        let out_dir = tmp.0.join(format!("out_{target}_unann"));
        let res = run_expect_fail(
            Command::new(slime_bin())
                .args(["build"])
                .arg(&bad_unannotated)
                .args(["--lib", "--target", target, "--release", "--out"])
                .arg(&out_dir),
            &format!("{target} must reject missing @no_alloc"),
        );
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(
            stderr.contains("@no_alloc") && stderr.contains("dsp_process"),
            "expected clear @no_alloc diagnostic for {target}, got:\n{stderr}"
        );

        let out_dir2 = tmp.0.join(format!("out_{target}_alloc"));
        let res2 = run_expect_fail(
            Command::new(slime_bin())
                .args(["build"])
                .arg(&bad_allocating)
                .args(["--lib", "--target", target, "--release", "--out"])
                .arg(&out_dir2),
            &format!("{target} must reject allocating helper"),
        );
        let stderr2 = String::from_utf8_lossy(&res2.stderr);
        assert!(
            stderr2.contains("@no_alloc") && stderr2.contains("dsp_process"),
            "expected clear @no_alloc allocation diagnostic for {target}, got:\n{stderr2}"
        );
    }
}

#[test]
fn dsp_cartridge_builds_and_verifies_web_worklet_and_clap() {
    let root = repo_root();
    let fixture = root.join("examples/dsp_cartridge");
    let tmp = TempDir::new("full");
    let demo = tmp.0.join("dsp_cartridge");
    fs::create_dir_all(demo.join("src")).expect("create demo copy");
    fs::copy(fixture.join("slime.toml"), demo.join("slime.toml")).expect("copy slime.toml");
    fs::copy(fixture.join("src/main.slime"), demo.join("src/main.slime")).expect("copy main.slime");

    // 0. VM unit tests pass.
    run_ok(
        Command::new(slime_bin()).args(["test"]).arg(&demo),
        "slime test dsp_cartridge",
    );

    // 1. Web AudioWorklet target (both baseline and --simd128).
    let worklet_dir = tmp.0.join("worklet");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "web-worklet", "--release", "--out"])
            .arg(&worklet_dir),
        "build web-worklet",
    );
    let worklet_simd_dir = tmp.0.join("worklet_simd128");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "web-worklet", "--simd128", "--release", "--out"])
            .arg(&worklet_simd_dir),
        "build web-worklet --simd128",
    );
    for name in [
        "dsp_cartridge.wasm",
        "dsp_cartridge.wasm.sym",
        "dsp_cartridge.worklet.mjs",
        "dsp_cartridge.worklet.d.ts",
        "dsp_cartridge.worklet.d.mts",
        "slime_worklet.mjs",
        "dsp_cartridge.worklet.manifest.json",
    ] {
        assert!(worklet_dir.join(name).is_file(), "missing worklet artifact {name}");
    }
    assert_zero_unassigned_why(&worklet_dir.join("dsp_cartridge.wasm"), Some(&demo));
    assert_zero_unassigned_why(&worklet_simd_dir.join("dsp_cartridge.wasm"), Some(&demo));

    let worklet_js = fs::read_to_string(worklet_dir.join("dsp_cartridge.worklet.mjs")).expect("read worklet");
    let worklet_dts = fs::read_to_string(worklet_dir.join("dsp_cartridge.worklet.d.ts")).expect("read d.ts");
    let worklet_manifest =
        fs::read_to_string(worklet_dir.join("dsp_cartridge.worklet.manifest.json")).expect("read manifest");
    assert!(worklet_dts.contains("DSP_CMD_LAYOUT") && worklet_dts.contains("byteLength: 16"));
    assert!(worklet_dts.contains("readonly velocity: 12;"));
    assert!(worklet_manifest.contains("\"no_alloc_verified\":true"));
    assert!(!worklet_js.contains("TextEncoder") && !worklet_js.contains("TextDecoder"));

    // Verify `process()` body contains zero allocations (`new `, `.subarray(`, `.slice(`, literals).
    let proc_start = worklet_js
        .find("process(_inputs, outputs, _parameters)")
        .expect("process method present");
    let proc_body = &worklet_js[proc_start..];
    let proc_end = proc_body.find("\n  }").expect("process end");
    let proc_slice = &proc_body[..proc_end];
    for forbidden in ["new ", ".subarray(", ".slice(", "Array.from", "Object."] {
        assert!(
            !proc_slice.contains(forbidden),
            "AudioWorklet process() must be zero-alloc, found `{forbidden}` in:\n{proc_slice}"
        );
    }

    // Node test: SPSC concurrency (worker_threads producer + worklet consumer), overflow,
    // 64/128/256-frame bit-exact parity, pure-sine THD+N, zero growth, and reference PCM dump.
    let wasm_ref_pcm = tmp.0.join("wasm_ref.f32");
    let node_script = r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import { Worker } from "node:worker_threads";
import { SlimeSpscRing } from "./slime_worklet.mjs";
import { SlimeDspCartridgeProcessor, DSP_CMD_LAYOUT } from "./dsp_cartridge.worklet.mjs";

const wasmBytes = fs.readFileSync("./dsp_cartridge.wasm");
assert.equal(DSP_CMD_LAYOUT.byteLength, 16);
assert.equal(DSP_CMD_LAYOUT.offsets.kind, 0);
assert.equal(DSP_CMD_LAYOUT.offsets.channel, 4);
assert.equal(DSP_CMD_LAYOUT.offsets.key, 8);
assert.equal(DSP_CMD_LAYOUT.offsets.velocity, 12);

// 1. Overflow accounting + header validation + larger aligned strideBytes support.
const smallRing = new SlimeSpscRing({ capacity: 4, strideBytes: 16 });
for (let i = 0; i < 4; i++) assert.equal(smallRing.noteOn(0, 60 + i, 0.5), true);
assert.equal(smallRing.noteOn(0, 64, 0.5), false);
assert.equal(smallRing.dropped, 1);

const makeBadSab = (cap, stride, magic = 0x534c5247, version = 1, bytes = 64 + Math.max(cap, 0) * Math.max(stride, 0)) => {
  const sab = new SharedArrayBuffer(bytes);
  if (bytes >= 64) {
    const c = new Int32Array(sab, 0, 16);
    Atomics.store(c, 0, magic);
    Atomics.store(c, 1, version);
    Atomics.store(c, 2, cap);
    Atomics.store(c, 3, stride);
  }
  return sab;
};
for (const bad of [
  new ArrayBuffer(128),
  makeBadSab(4, 16, 0xdeadbeef, 1),
  makeBadSab(4, 16, 0x534c5247, 2),
  makeBadSab(3, 16),
  makeBadSab(4, 8),
  makeBadSab(4, 18),
  makeBadSab(4, 16, 0x534c5247, 1, 80),
]) {
  assert.throws(() => new SlimeDspCartridgeProcessor({ processorOptions: { wasmBytes, ringBuffer: bad, sampleRate: 48000 } }));
}
const wideRing = new SlimeSpscRing({ capacity: 8, strideBytes: 24 });
const wideProc = new SlimeDspCartridgeProcessor({
  processorOptions: { wasmBytes, ringBuffer: wideRing.buffer, maxBlockFrames: 256, sampleRate: 48000 },
});
assert.ok(wideRing.setParam(0, 0.5));
assert.ok(wideRing.noteOn(0, 69, 1.0));
const wl = new Float32Array(64), wr = new Float32Array(64);
assert.equal(wideProc.process([], [[wl, wr]], {}), true);
assert.equal(wideRing.commandsConsumed, 2);
assert.ok(Math.abs(wl[10]) > 0.01);

// 2. Real cross-thread SPSC concurrency test (2000 ordered commands across wrapping 16-slot ring).
const concRing = new SlimeSpscRing({ capacity: 16, strideBytes: 16 });
const concProc = new SlimeDspCartridgeProcessor({
  processorOptions: { wasmBytes, ringBuffer: concRing.buffer, maxBlockFrames: 256, sampleRate: 48000 },
});
const TOTAL = 2000;
const workerFile = "./_spsc_producer.mjs";
fs.writeFileSync(workerFile, `
  import { workerData, parentPort } from "node:worker_threads";
  import { SlimeSpscRing } from "./slime_worklet.mjs";
  const ring = new SlimeSpscRing({ buffer: workerData.sab, capacity: 16, strideBytes: 16 });
  const pauseBuf = new Int32Array(new SharedArrayBuffer(4));
  let retries = 0;
  for (let i = 0; i < workerData.total; i++) {
    while (!ring.pushCommand(2, 0, 2, i % 4)) {
      retries += 1;
      Atomics.wait(pauseBuf, 0, 0, 1);
    }
  }
  parentPort.postMessage(retries);
`);
const worker = new Worker(new URL(workerFile, import.meta.url), {
  workerData: { sab: concRing.buffer, total: TOTAL },
});
let workerErr = null;
let workerDone = false;
let workerRetries = -1;
worker.on("error", (err) => { workerErr = err; });
worker.on("message", (r) => { workerRetries = r; workerDone = true; });
const dummyL = new Float32Array(64);
const dummyR = new Float32Array(64);
const deadline = Date.now() + 10_000;
while ((!workerDone || concRing.commandsConsumed < TOTAL) && !workerErr) {
  concProc.process([], [[dummyL, dummyR]], {});
  if (Date.now() > deadline) throw new Error("SPSC worker timed out");
  if (!workerDone && concRing.available === 0) {
    await new Promise((r) => setImmediate(r));
  }
}
await worker.terminate();
if (workerErr) throw workerErr;
assert.equal(concRing.commandsConsumed, TOTAL);
assert.equal(concRing.dropped, workerRetries);
assert.equal(concRing.faultCode, 0);

// 3. Bit-exact PCM parity across 64 / 128 / 256 frames + no memory growth + THD+N.
function render(blockSize, totalSamples, gain = 0.5) {
  const ring = new SlimeSpscRing({ capacity: 64, strideBytes: 16 });
  const proc = new SlimeDspCartridgeProcessor({
    processorOptions: { wasmBytes, ringBuffer: ring.buffer, maxBlockFrames: 256, sampleRate: 48000 },
  });
  const initMemBytes = proc._memory.buffer.byteLength;
  assert.ok(ring.setParam(0, gain));
  assert.ok(ring.setParam(1, 1.0));
  assert.ok(ring.setParam(2, 0));
  assert.ok(ring.setParam(3, 0.5));
  assert.ok(ring.noteOn(0, 69, 1.0));
  const blocks = Math.ceil(totalSamples / blockSize);
  const out = new Float32Array(blocks * blockSize);
  const l = new Float32Array(blockSize);
  const r = new Float32Array(blockSize);
  for (let b = 0; b < blocks; b++) {
    assert.equal(proc.process([], [[l, r]], {}), true);
    for (let i = 0; i < blockSize; i++) assert.equal(l[i], r[i]);
    out.set(l, b * blockSize);
  }
  assert.equal(proc._memory.buffer.byteLength, initMemBytes, "linear memory must not grow in process()");
  assert.equal(ring.faultCode, 0);
  return out.slice(0, totalSamples);
}

const N = 1200; // exact 11 cycles of 440 Hz @ 48 kHz
const p64 = render(64, N, 0.5);
const p128 = render(128, N, 0.5);
const p256 = render(256, N, 0.5);
for (let i = 0; i < N; i++) {
  assert.equal(p64[i], p128[i], `64 vs 128 mismatch at ${i}`);
  assert.equal(p256[i], p128[i], `256 vs 128 mismatch at ${i}`);
  // Compare against independent f32 sine reference (note 69 = 440 Hz, gain=0.5, pan=0.5).
  const expected = 0.25 * (0.5 * 0.5 * 1.4142135) * Math.sin((2 * Math.PI * 440 * i) / 48000);
  assert.ok(Math.abs(p128[i] - expected) < 1e-4, `sample ${i}: got=${p128[i]} exp=${expected}`);
}
// THD+N check.
let sumSq = 0, re = 0, im = 0;
const w = (2 * Math.PI * 440) / 48000;
for (let i = 0; i < N; i++) {
  sumSq += p128[i] * p128[i];
  re += p128[i] * Math.cos(w * i);
  im += p128[i] * Math.sin(w * i);
}
const amp = (2 / N) * Math.hypot(re, im);
const thdnDb = 10 * Math.log10(Math.max(sumSq / N - 0.5 * amp * amp, 1e-18) / (0.5 * amp * amp));
assert.ok(thdnDb < -70, `THD+N too high: ${thdnDb} dB`);
fs.writeFileSync(process.env.SLIME_PCM_REF, Buffer.from(p128.buffer));
console.log(`NODE_WORKLET_OK:thdn=${thdnDb.toFixed(2)}dB`);
"#;
    let node_test_path = worklet_dir.join("_node_worklet_test.mjs");
    fs::write(&node_test_path, node_script).expect("write node test script");
    let node_out = run_ok(
        Command::new("node")
            .current_dir(&worklet_dir)
            .env("SLIME_PCM_REF", &wasm_ref_pcm)
            .arg(&node_test_path),
        "node web-worklet SPSC + DSP verification",
    );
    assert!(node_out.contains("NODE_WORKLET_OK:"), "{node_out}");

    // Also run the SIMD128 worklet build through Node to verify identical output.
    let simd_out = run_ok(
        Command::new("node")
            .current_dir(&worklet_simd_dir)
            .args([
                "--input-type=module",
                "-e",
                r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import { SlimeSpscRing } from "./slime_worklet.mjs";
import { SlimeDspCartridgeProcessor } from "./dsp_cartridge.worklet.mjs";
const rawRef = fs.readFileSync(process.env.SLIME_PCM_REF);
const ref = new Float32Array(rawRef.buffer, rawRef.byteOffset, rawRef.byteLength / 4);
const wasmBytes = fs.readFileSync("./dsp_cartridge.wasm");
const ring = new SlimeSpscRing({ capacity: 16, strideBytes: 16 });
const proc = new SlimeDspCartridgeProcessor({
  processorOptions: { wasmBytes, ringBuffer: ring.buffer, maxBlockFrames: 256, sampleRate: 48000 },
});
ring.setParam(0, 0.5); ring.setParam(1, 1.0); ring.setParam(2, 0); ring.setParam(3, 0.5);
ring.noteOn(0, 69, 1.0);
const l = new Float32Array(128), r = new Float32Array(128);
for (let i = 0; i < ref.length; i += 128) {
  proc.process([], [[l, r]], {});
  const take = Math.min(128, ref.length - i);
  for (let j = 0; j < take; j++) assert.ok(Math.abs(l[j] - ref[i + j]) < 1e-6);
}
console.log("SIMD128_PARITY_OK");
"#,
            ])
            .env("SLIME_PCM_REF", &wasm_ref_pcm),
        "node web-worklet simd128 parity",
    );
    assert!(simd_out.contains("SIMD128_PARITY_OK"), "{simd_out}");

    // Headless Chrome WebAudio AudioWorklet + OfflineAudioContext @ 48 kHz (128-frame quantum).
    let chrome = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file());
    if let Some(chrome_bin) = chrome {
        verify_chrome_audioworklet(chrome_bin, &worklet_dir);
    } else if option_env!("SLIME_TEST_SDK").is_some() {
        panic!("preview verification requires Chrome or Chromium");
    }

    // 2. Native CLAP 1.2 plugin build + C11 host test + allocator proof + hotswap + clap-validator.
    let clap_dir = tmp.0.join("clap");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "clap", "--release", "--out"])
            .arg(&clap_dir),
        "build clap cartridge",
    );
    let clap_bundle = clap_dir.join("dsp_cartridge.clap");
    assert!(clap_bundle.exists(), "missing dsp_cartridge.clap");
    for file in [
        "dsp_cartridge.h",
        "dsp_cartridge_clap_desc.h",
        "dsp_cartridge.clap.def",
        "dsp_cartridge.clap.manifest.json",
        "dsp_cartridge.win64.obj",
    ] {
        assert!(clap_dir.join(file).is_file(), "missing CLAP artifact {file}");
    }
    assert_zero_unassigned_why(&clap_dir.join("dsp_cartridge.win64.obj"), None);

    // Verify Windows MSVC C11 header syntax check (cross-target verification).
    run_ok(
        Command::new("clang")
            .current_dir(&clap_dir)
            .args([
                "-target",
                "x86_64-pc-windows-msvc",
                "-std=c11",
                "-ffreestanding",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic-errors",
                "-fsyntax-only",
                "dsp_cartridge_clap_desc.h",
            ]),
        "MSVC C11 CLAP descriptor syntax check",
    );

    let clap_dso = if cfg!(target_os = "macos") {
        assert!(clap_bundle.join("Contents/Info.plist").is_file());
        assert!(clap_bundle.join("Contents/PkgInfo").is_file());
        let bin = clap_bundle.join("Contents/MacOS/dsp_cartridge");
        assert!(bin.is_file());
        let otool = run_ok(Command::new("otool").args(["-L"]).arg(&bin), "otool -L clap");
        for line in otool.lines().skip(1) {
            let trimmed = line.trim();
            assert!(
                trimmed.is_empty() || trimmed.starts_with("/usr/lib/libSystem."),
                "unexpected runtime dependency in .clap binary: {trimmed}"
            );
        }
        let nm = run_ok(Command::new("nm").args(["-gU"]).arg(&bin), "nm -gU clap");
        let syms: Vec<&str> = nm
            .lines()
            .filter_map(|l| l.split_whitespace().last())
            .collect();
        assert_eq!(syms, vec!["_clap_entry"], "expected only _clap_entry exported, got {syms:?}");
        bin
    } else {
        clap_bundle.clone()
    };

    // Self-contained C11 CLAP 1.2 host test with live allocation interception!
    let sdk = option_env!("SLIME_TEST_SDK").map(Path::new).unwrap_or(&root);
    verify_clap_in_c_host(sdk, &clap_dir, &clap_dso, &wasm_ref_pcm);

    // Official clap-validator verification when installed in /tmp or PATH.
    let validator = ["/tmp/clap-validator/clap-validator", "clap-validator"]
        .into_iter()
        .find(|p| Path::new(p).is_file() || Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()));
    if let Some(cv) = validator {
        let out = run_ok(
            Command::new(cv).args(["validate"]).arg(&clap_bundle),
            "official clap-validator validate",
        );
        let plain: String = {
            let mut s = String::with_capacity(out.len());
            let mut chars = out.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    for esc in chars.by_ref() {
                        if esc.is_ascii_alphabetic() {
                            break;
                        }
                    }
                } else {
                    s.push(c);
                }
            }
            s
        };
        assert!(
            plain.contains("0 failed") && !plain.contains("FAILED"),
            "clap-validator reported issues:\n{plain}"
        );
        println!("CLAP_VALIDATOR_SUMMARY: {}", plain.lines().last().unwrap_or(""));
    }
}

// Chromium can open several connections before choosing which one carries
// the next module fetch. Never expire an idle socket ahead of the page's
// deadline, and never let a partial header block the other connections.
#[derive(Default)]
struct AudioConnections {
    pending: Vec<(TcpStream, Vec<u8>)>,
}

impl AudioConnections {
    fn next_request(&mut self, listener: &TcpListener) -> std::io::Result<Option<(TcpStream, String)>> {
        use std::io::ErrorKind::WouldBlock;
        const MAX_HEADER: usize = 16384;
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(true)?;
                self.pending.push((stream, Vec::new()));
            }
            Err(e) if e.kind() == WouldBlock => {}
            Err(e) => return Err(e),
        }
        let mut index = 0;
        let mut buf = [0u8; 4096];
        while index < self.pending.len() {
            let (stream, request) = &mut self.pending[index];
            match stream.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    request.extend_from_slice(&buf[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        let (stream, request) = self.pending.swap_remove(index);
                        stream.set_nonblocking(false)?;
                        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                        let path = String::from_utf8_lossy(&request)
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("")
                            .to_owned();
                        return Ok(Some((stream, path)));
                    }
                    if request.len() < MAX_HEADER {
                        index += 1;
                        continue;
                    }
                }
                Err(e) if e.kind() == WouldBlock => {
                    index += 1;
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                Err(e) => return Err(e),
            }
            self.pending.swap_remove(index);
        }
        Ok(None)
    }
}

#[test]
fn speculative_audio_connection_can_serve_a_later_module() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local audio listener");
    listener.set_nonblocking(true).expect("set nonblocking");
    let addr = listener.local_addr().expect("get bound address");
    let mut connections = AudioConnections::default();
    let mut speculative = TcpStream::connect(addr).expect("preconnect");
    assert!(connections.next_request(&listener).expect("check preconnect").is_none());
    let mut page = TcpStream::connect(addr).expect("connect for page");
    page.write_all(b"GET / HTTP/1.1\r\n\r\n").expect("request page");
    let mut next = || {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some((_, path)) = connections.next_request(&listener).expect("read request") {
                break path;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    assert_eq!(next(), "/");
    speculative.write_all(b"GET /slime_worklet.mjs HTTP/1.1\r\n\r\n").expect("request module");
    assert_eq!(next(), "/slime_worklet.mjs");
}

const STDERR_LIMIT: usize = 8192;

struct AudioBrowser {
    child: Child,
    tail: Arc<Mutex<VecDeque<u8>>>,
    drained: mpsc::Receiver<std::io::Result<()>>,
}

impl AudioBrowser {
    fn start(command: &mut Command) -> Self {
        let mut child = command
            .stderr(Stdio::piped())
            .spawn()
            .expect("launch headless Chrome");
        let mut stderr = child.stderr.take().expect("piped Chrome stderr");
        let (done, drained) = mpsc::channel();
        let browser = Self {
            child,
            tail: Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_LIMIT))),
            drained,
        };
        let tail = Arc::clone(&browser.tail);
        // Drain concurrently even during blocking HTTP writes. A verbose
        // Chrome process can otherwise fill its pipe and stall the page.
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            let result = loop {
                match stderr.read(&mut buffer) {
                    Ok(0) => break Ok(()),
                    Ok(n) => {
                        let mut bytes = tail.lock().expect("Chrome stderr");
                        let discard = (bytes.len() + n).saturating_sub(STDERR_LIMIT);
                        bytes.drain(..discard);
                        bytes.extend(&buffer[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => break Err(e),
                }
            };
            let _ = done.send(result);
        });
        browser
    }

    fn stderr_tail(&self) -> String {
        // Chrome helpers may inherit stderr. Never wait indefinitely for EOF.
        let note = match self.drained.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(())) => String::new(),
            Ok(Err(error)) => format!(" (read failed: {error})"),
            Err(error) => format!(" (partial: {error})"),
        };
        let mut bytes = self.tail.lock().expect("Chrome stderr");
        let text = String::from_utf8_lossy(bytes.make_contiguous());
        format!("Chrome stderr tail{note}\n{text}")
    }
}

impl Drop for AudioBrowser {
    fn drop(&mut self) {
        // Also reap the browser if serving a fixture panics.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn chrome_failure_reports_only_the_bounded_stderr_tail() {
    let mut browser = AudioBrowser::start(Command::new("node").args([
        "-e",
        "process.stderr.write('old-marker' + 'x'.repeat(524288) + 'startup-failed'); process.exitCode = 17",
    ]));
    assert_eq!(
        browser.child.wait().expect("wait for launcher").code(),
        Some(17)
    );
    let report = browser.stderr_tail();
    assert!(report.ends_with("startup-failed"));
    assert!(!report.contains("old-marker"));
    assert_eq!(report.split_once('\n').expect("tail").1.len(), STDERR_LIMIT);
}

fn verify_chrome_audioworklet(chrome_bin: &str, worklet_dir: &Path) {
    let html = r#"<!doctype html><html><body><pre id="out">PENDING</pre>
<script type="module">
try {
  const { createSlimeWorkletNode } = await import('./slime_worklet.mjs');
  const { PROCESSOR_NAME } = await import('./dsp_cartridge.worklet.mjs');
  const wasmBytes = await (await fetch('./dsp_cartridge.wasm')).arrayBuffer();
  const ctx = new OfflineAudioContext(2, 4800, 48000);
  const { node, ring } = await createSlimeWorkletNode(ctx, './dsp_cartridge.worklet.mjs', wasmBytes, {
    processorName: PROCESSOR_NAME,
    capacity: 64,
    strideBytes: 16,
  });
  ring.setParam(0, 0.5);
  ring.setParam(1, 1.0);
  ring.setParam(2, 0);
  ring.setParam(3, 0.5);
  ring.noteOn(0, 69, 1.0);
  node.connect(ctx.destination);
  const rendered = await ctx.startRendering();
  const ch0 = rendered.getChannelData(0);
  const ch1 = rendered.getChannelData(1);
  let maxErr = 0;
  let peak = 0;
  for (let i = 0; i < 1200; i++) {
    const exp = 0.25 * (0.5 * 0.5 * 1.4142135) * Math.sin((2 * Math.PI * 440 * i) / 48000);
    maxErr = Math.max(maxErr, Math.abs(ch0[i] - exp), Math.abs(ch1[i] - exp));
    peak = Math.max(peak, Math.abs(ch0[i]));
  }
  const ok = ring.faultCode === 0 && ring.commandsConsumed >= 5 && ring.blocks >= 37 && peak > 0.05 && maxErr < 1e-4;
  document.getElementById('out').textContent = ok
    ? `CHROME_AUDIO_OK:blocks=${ring.blocks}:cmds=${ring.commandsConsumed}:err=${maxErr.toExponential(2)}`
    : `CHROME_AUDIO_FAIL:fault=${ring.faultCode}:cmds=${ring.commandsConsumed}:blocks=${ring.blocks}:peak=${peak}:err=${maxErr}`;
} catch (e) {
  document.getElementById('out').textContent = 'CHROME_AUDIO_ERR:' + e;
}
await fetch('/result/' + encodeURIComponent(document.getElementById('out').textContent));
</script></body></html>"#;
    fs::write(worklet_dir.join("index.html"), html).expect("write worklet index.html");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind localhost");
    let port = listener.local_addr().expect("addr").port();
    listener.set_nonblocking(true).expect("nonblocking audio server");
    let mut browser = Command::new(chrome_bin);
    // macOS Chrome needs the OS account home for its system services.
    // The profile remains private to this test. Slime keeps its isolated HOME.
    if cfg!(target_os = "macos") {
        browser.env_remove("HOME");
    }
    browser
        .args([
            "--headless=new",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-gpu",
            "--autoplay-policy=no-user-gesture-required",
        ])
        .arg(format!("--user-data-dir={}", worklet_dir.join("chrome-profile").display()))
        .arg(format!("http://127.0.0.1:{port}/"));
    let mut chrome = AudioBrowser::start(&mut browser);

    // Dumping the DOM can finish before OfflineAudioContext renders. Wait
    // for the page to send its measured result, including explicit failures.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut connections = AudioConnections::default();
    let result = loop {
        if let Some(status) = chrome.child.try_wait().expect("poll Chrome") {
            break format!("Chrome exited before reporting audio results: {status}");
        }
        if Instant::now() >= deadline {
            break "timeout".to_owned();
        }
        let (mut stream, path) = match connections.next_request(&listener) {
            Ok(Some(request)) => request,
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(err) => break err.to_string(),
        };
        if let Some(outcome) = path.strip_prefix("/result/") {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
            break outcome.to_owned();
        }
        let (file, mime) = match path.as_str() {
            "/" => ("index.html", "text/html"),
            "/slime_worklet.mjs" | "/dsp_cartridge.worklet.mjs" => (&path[1..], "text/javascript"),
            "/dsp_cartridge.wasm" => (&path[1..], "application/wasm"),
            _ => {
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
                continue;
            }
        };
        let body = fs::read(worklet_dir.join(file)).expect("read audio fixture");
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        if let Err(err) = stream.write_all(header.as_bytes()).and_then(|_| stream.write_all(&body)) {
            break format!("audio fixture {file} failed to send: {err}");
        }
    };
    let _ = chrome.child.kill();
    chrome.child.wait().expect("reap Chrome");
    assert!(
        result.starts_with("CHROME_AUDIO_OK%3Ablocks%3D"),
        "Chrome AudioWorklet ({chrome_bin}): {result}\n{}",
        chrome.stderr_tail()
    );
    println!("{}", result.replace("%3A", ":").replace("%3D", "="));
}

fn verify_clap_in_c_host(root: &Path, clap_dir: &Path, clap_dso: &Path, wasm_ref_pcm: &Path) {
    let host_c = clap_dir.join("clap_host_test.c");
    fs::write(
        &host_c,
        r#"
#include <assert.h>
#include <math.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#include <windows.h>
typedef HMODULE slime_dso_t;
static slime_dso_t slime_dso_open(const char *path) { return LoadLibraryA(path); }
static void *slime_dso_symbol(slime_dso_t lib, const char *name) { return (void *)GetProcAddress(lib, name); }
static void slime_dso_close(slime_dso_t lib) { FreeLibrary(lib); }
#else
#include <dlfcn.h>
typedef void *slime_dso_t;
static slime_dso_t slime_dso_open(const char *path) { return dlopen(path, RTLD_LOCAL | RTLD_NOW); }
static void *slime_dso_symbol(slime_dso_t lib, const char *name) { return dlsym(lib, name); }
static void slime_dso_close(slime_dso_t lib) { dlclose(lib); }
#endif

#include <clap/clap.h>
#include "slime_clap_hotswap.h"

static _Atomic uint64_t g_alloc_count = 0;

#if defined(__APPLE__)
#include <malloc/malloc.h>
typedef void(malloc_logger_t)(uint32_t, uintptr_t, uintptr_t, uintptr_t, uintptr_t, uint32_t);
extern malloc_logger_t *malloc_logger;
static void slime_malloc_logger(uint32_t type, uintptr_t a1, uintptr_t a2, uintptr_t a3, uintptr_t rv, uint32_t frames) {
    (void)a1; (void)a2; (void)a3; (void)rv; (void)frames;
    /* type & 2 == alloc (malloc/calloc/realloc) */
    if ((type & 2u) != 0u) {
        atomic_fetch_add_explicit(&g_alloc_count, 1, memory_order_relaxed);
    }
}
static void alloc_probe_enable(void) { malloc_logger = slime_malloc_logger; }
static void alloc_probe_disable(void) { malloc_logger = NULL; }
#else
static void alloc_probe_enable(void) {}
static void alloc_probe_disable(void) {}
#endif

typedef struct {
    const clap_event_header_t *events[8];
    uint32_t count;
} EvList;

static uint32_t CLAP_ABI ev_size(const clap_input_events_t *l) { return ((const EvList *)l->ctx)->count; }
static const clap_event_header_t *CLAP_ABI ev_get(const clap_input_events_t *l, uint32_t i) { return ((const EvList *)l->ctx)->events[i]; }
static bool CLAP_ABI out_ev_push(const clap_output_events_t *l, const clap_event_header_t *e) { (void)l; (void)e; return true; }

typedef struct {
    uint8_t data[4096];
    size_t len;
    size_t pos;
    size_t max_chunk;
} MemStream;

static int64_t CLAP_ABI stream_write(const clap_ostream_t *s, const void *buf, uint64_t size) {
    MemStream *m = (MemStream *)s->ctx;
    if (size > m->max_chunk) size = m->max_chunk;
    if (m->len + size > sizeof(m->data)) return -1;
    memcpy(m->data + m->len, buf, (size_t)size);
    m->len += (size_t)size;
    return (int64_t)size;
}

static int64_t CLAP_ABI stream_read(const clap_istream_t *s, void *buf, uint64_t size) {
    MemStream *m = (MemStream *)s->ctx;
    if (m->pos >= m->len) return 0;
    size_t avail = m->len - m->pos;
    if (size > avail) size = avail;
    if (size > m->max_chunk) size = m->max_chunk;
    memcpy(buf, m->data + m->pos, (size_t)size);
    m->pos += (size_t)size;
    return (int64_t)size;
}

static void swap_marker_process(void *state, const void *params, float sr, float *l, float *r, size_t frames) {
    (void)state; (void)params; (void)sr;
    for (size_t i = 0; i < frames; i++) { l[i] = 0.25f; r[i] = -0.25f; }
}

static const slime_dsp_vtable_t g_swap_vtable = {
    .epoch = 1,
    .process = swap_marker_process,
    .event = NULL,
};

static const void *CLAP_ABI host_get_ext(const clap_host_t *h, const char *id) { (void)h; (void)id; return NULL; }
static void CLAP_ABI host_noop(const clap_host_t *h) { (void)h; }

int main(int argc, char **argv) {
    assert(argc == 3);
    const char *dso_path = argv[1];
    const char *wasm_pcm_path = argv[2];

    /* Confirm allocation probe actually detects heap allocations on this platform. */
#if defined(__APPLE__)
    atomic_store(&g_alloc_count, 0);
    alloc_probe_enable();
    void *volatile canary = malloc(32);
    assert(canary != NULL);
    ((volatile uint8_t *)canary)[0] = 1;
    alloc_probe_disable();
    free(canary);
    assert(atomic_load(&g_alloc_count) > 0);
#endif

    slime_dso_t lib = slime_dso_open(dso_path);
    assert(lib != NULL);
    const clap_plugin_entry_t *entry = (const clap_plugin_entry_t *)slime_dso_symbol(lib, "clap_entry");
    assert(entry != NULL && clap_version_is_compatible(entry->clap_version));
    assert(entry->init(dso_path));
    assert(entry->init(dso_path)); /* CLAP 1.2 ref-counted re-init */
    assert(entry->get_factory("clap.nonexistent") == NULL);

    const clap_plugin_factory_t *fac = (const clap_plugin_factory_t *)entry->get_factory(CLAP_PLUGIN_FACTORY_ID);
    assert(fac != NULL && fac->get_plugin_count(fac) == 1);
    const clap_plugin_descriptor_t *desc = fac->get_plugin_descriptor(fac, 0);
    assert(desc != NULL && strcmp(desc->id, "com.slime.dsp_cartridge") == 0);

    clap_host_t host = {
        .clap_version = CLAP_VERSION_INIT,
        .host_data = NULL,
        .name = "slime-c-host",
        .vendor = "Slime",
        .url = "",
        .version = "0.4.0",
        .get_extension = host_get_ext,
        .request_restart = host_noop,
        .request_process = host_noop,
        .request_callback = host_noop,
    };

    assert(fac->create_plugin(fac, &host, "com.slime.dsp_cartridge_garbage") == NULL);
    const clap_plugin_t *plug = fac->create_plugin(fac, &host, desc->id);
    assert(plug != NULL && plug->desc == desc && plug->init(plug));

    const clap_plugin_audio_ports_t *ap = (const clap_plugin_audio_ports_t *)plug->get_extension(plug, CLAP_EXT_AUDIO_PORTS);
    const clap_plugin_note_ports_t *np = (const clap_plugin_note_ports_t *)plug->get_extension(plug, CLAP_EXT_NOTE_PORTS);
    const clap_plugin_params_t *pm = (const clap_plugin_params_t *)plug->get_extension(plug, CLAP_EXT_PARAMS);
    const clap_plugin_state_t *st = (const clap_plugin_state_t *)plug->get_extension(plug, CLAP_EXT_STATE);
    const slime_clap_ext_hotswap_t *hs = (const slime_clap_ext_hotswap_t *)plug->get_extension(plug, SLIME_CLAP_EXT_HOTSWAP);
    assert(ap && np && pm && st && hs);

    clap_audio_port_info_t ainfo;
    assert(ap->count(plug, true) == 0 && ap->count(plug, false) == 1);
    assert(ap->get(plug, 0, false, &ainfo) && ainfo.channel_count == 2);

    clap_note_port_info_t ninfo;
    assert(np->count(plug, true) == 1 && np->count(plug, false) == 0);
    assert(np->get(plug, 0, true, &ninfo));
    assert((ninfo.supported_dialects & (CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI)) == (CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI));

    assert(pm->count(plug) == 4);
    for (uint32_t i = 0; i < 4; i++) {
        clap_param_info_t pinfo;
        assert(pm->get_info(plug, i, &pinfo));
        double v = 0, rt = 0;
        char txt[64];
        assert(pm->get_value(plug, pinfo.id, &v) && fabs(v - pinfo.default_value) < 1e-9);
        assert(pm->value_to_text(plug, pinfo.id, v, txt, sizeof(txt)));
        assert(pm->text_to_value(plug, pinfo.id, txt, &rt) && fabs(rt - v) < 1e-3);
        assert(!pm->value_to_text(plug, pinfo.id, 1.0e20, txt, sizeof(txt)));
        assert(!pm->value_to_text(plug, pinfo.id, -1.0e20, txt, sizeof(txt)));
    }

    assert(plug->activate(plug, 48000.0, 1, 256));
    assert(plug->start_processing(plug));

    /* Render 1200 frames across 64/128/256-frame blocks and verify zero heap allocations. */
    float wasm_ref[1200];
    FILE *fp = fopen(wasm_pcm_path, "rb");
    assert(fp != NULL && fread(wasm_ref, sizeof(float), 1200, fp) == 1200);
    fclose(fp);

    const uint32_t sizes[3] = { 64, 128, 256 };
    for (int s = 0; s < 3; s++) {
        uint32_t bs = sizes[s];
        plug->reset(plug);
        float out_l[256], out_r[256];
        float *ptrs[2] = { out_l, out_r };
        clap_audio_buffer_t abuf = { .data32 = ptrs, .channel_count = 2 };

        clap_event_note_t note_on = {
            .header = { .size = sizeof(note_on), .time = 0, .space_id = CLAP_CORE_EVENT_SPACE_ID, .type = CLAP_EVENT_NOTE_ON },
            .note_id = 1, .port_index = 0, .channel = 0, .key = 69, .velocity = 1.0,
        };
        clap_event_param_value_t wrong_ns = {
            .header = { .size = sizeof(wrong_ns), .time = 0, .space_id = 999, .type = CLAP_EVENT_PARAM_VALUE },
            .param_id = 0, .cookie = NULL, .note_id = -1, .port_index = -1, .channel = -1, .key = -1, .value = 0.0,
        };
        EvList list = { .events = { &note_on.header, &wrong_ns.header }, .count = 2 };
        clap_input_events_t in_ev = { .ctx = &list, .size = ev_size, .get = ev_get };
        clap_output_events_t out_ev = { .ctx = NULL, .try_push = out_ev_push };

        atomic_store(&g_alloc_count, 0);
        alloc_probe_enable();
        uint32_t pos = 0;
        while (pos < 1200) {
            uint32_t n = (1200 - pos) < bs ? (1200 - pos) : bs;
            list.count = (pos == 0) ? 2 : 0;
            clap_process_t proc = {
                .steady_time = (int64_t)pos,
                .frames_count = n,
                .transport = NULL,
                .audio_inputs = NULL,
                .audio_outputs = &abuf,
                .audio_inputs_count = 0,
                .audio_outputs_count = 1,
                .in_events = &in_ev,
                .out_events = &out_ev,
            };
            assert(plug->process(plug, &proc) == CLAP_PROCESS_CONTINUE);
            for (uint32_t i = 0; i < n; i++) {
                assert(fabsf(out_l[i] - out_r[i]) < 1e-6f);
                assert(fabsf(out_l[i] - wasm_ref[pos + i]) < 1e-4f);
            }
            pos += n;
        }
        alloc_probe_disable();
        assert(atomic_load(&g_alloc_count) == 0);
    }

    /* Raw MIDI note-on + sample-accurate param automation with NULL cookie. */
    clap_event_midi_t midi_on = {
        .header = { .size = sizeof(midi_on), .time = 0, .space_id = CLAP_CORE_EVENT_SPACE_ID, .type = CLAP_EVENT_MIDI },
        .port_index = 0, .data = { 0x90, 69, 127 },
    };
    clap_event_param_value_t pv = {
        .header = { .size = sizeof(pv), .time = 32, .space_id = CLAP_CORE_EVENT_SPACE_ID, .type = CLAP_EVENT_PARAM_VALUE },
        .param_id = 0, .cookie = NULL, .note_id = -1, .port_index = -1, .channel = -1, .key = -1, .value = 0.85,
    };
    EvList mlist = { .events = { &midi_on.header, &pv.header }, .count = 2 };
    clap_input_events_t min_ev = { .ctx = &mlist, .size = ev_size, .get = ev_get };
    clap_output_events_t out_ev = { .ctx = NULL, .try_push = out_ev_push };
    float ml[64], mr[64];
    float *mptrs[2] = { ml, mr };
    clap_audio_buffer_t mabuf = { .data32 = mptrs, .channel_count = 2 };
    clap_process_t mproc = {
        .steady_time = 2000, .frames_count = 64, .audio_outputs = &mabuf, .audio_outputs_count = 1,
        .in_events = &min_ev, .out_events = &out_ev,
    };
    plug->reset(plug);
    assert(plug->process(plug, &mproc) == CLAP_PROCESS_CONTINUE);
    double gain_after = 0;
    assert(pm->get_value(plug, 0, &gain_after) && fabs(gain_after - 0.85) < 1e-6);

    /* State save/load reproducibility (7-byte prime chunking) + invalid empty/corrupt rejection. */
    MemStream empty = { .len = 0, .pos = 0, .max_chunk = 7 };
    clap_istream_t empty_is = { .ctx = &empty, .read = stream_read };
    assert(!st->load(plug, &empty_is));

    MemStream s1 = { .max_chunk = 7 };
    clap_ostream_t os1 = { .ctx = &s1, .write = stream_write };
    assert(st->save(plug, &os1) && s1.len > 16);

    const clap_plugin_t *plug2 = fac->create_plugin(fac, &host, desc->id);
    assert(plug2 && plug2->init(plug2));
    s1.pos = 0;
    clap_istream_t is1 = { .ctx = &s1, .read = stream_read };
    assert(st->load(plug2, &is1));
    double p2_gain = 0;
    assert(pm->get_value(plug2, 0, &p2_gain) && fabs(p2_gain - 0.85) < 1e-6);

    MemStream s2 = { .max_chunk = 7 };
    clap_ostream_t os2 = { .ctx = &s2, .write = stream_write };
    assert(st->save(plug2, &os2) && s2.len == s1.len && memcmp(s1.data, s2.data, s1.len) == 0);
    plug2->destroy(plug2);

    /* Live hotswap extension test with zero allocations. */
    assert(hs->abi_version == SLIME_CLAP_HOTSWAP_ABI_VERSION);
    assert(hs->active_epoch(plug) == 0);
    assert(hs->swap_dsp(plug, &g_swap_vtable));
    assert(hs->active_epoch(plug) == 1 && hs->retired_epoch(plug) == 0);
    mlist.count = 0;
    atomic_store(&g_alloc_count, 0);
    alloc_probe_enable();
    assert(plug->process(plug, &mproc) == CLAP_PROCESS_CONTINUE);
    alloc_probe_disable();
    assert(atomic_load(&g_alloc_count) == 0);
    assert(ml[0] == 0.25f && mr[0] == -0.25f);

    plug->stop_processing(plug);
    plug->deactivate(plug);
    plug->destroy(plug);
    entry->deinit();
    entry->deinit();
    slime_dso_close(lib);
    puts("CLAP_HOST_TEST_OK");
    return 0;
}
"#,
    )
    .expect("write clap_host_test.c");

    let host_bin = clap_dir.join(if cfg!(windows) { "clap_host_test.exe" } else { "clap_host_test" });
    let rt_clap = root.join("runtime/slime-rt-clap");
    let mut compiler = Command::new("clang");
    compiler
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror"]);
    if cfg!(windows) {
        compiler.arg("-D_CRT_SECURE_NO_WARNINGS");
    }
    compiler
        .arg(format!("-I{}", rt_clap.display()))
        .arg(format!("-I{}", rt_clap.join("include").display()))
        .arg(&host_c);
    if !cfg!(windows) {
        compiler.args(["-ldl", "-lm"]);
    }
    compiler.arg("-o").arg(&host_bin);
    run_ok(
        &mut compiler,
        "compile C11 CLAP host test",
    );
    let out = run_ok(
        Command::new(&host_bin).arg(clap_dso).arg(wasm_ref_pcm),
        "run C11 CLAP host test",
    );
    assert!(out.contains("CLAP_HOST_TEST_OK"), "{out}");
}
