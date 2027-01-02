//! End-to-end Ticket 10 verification: builds `examples/cartridge_demo` into all
//! five host cartridges (Web, C11/C++17, Windows x86-64 MSVC, Apple Swift
//! XCFramework + Metal, and Safe Rust `#![forbid(unsafe_code)]`), checks `0 B`
//! unassigned byte ledgers across WASM, Mach-O, and COFF, and runs real host
//! consumers including Node + headless Chrome `memory.grow`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_cartridge_e2e_{tag}_{}_{id}",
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
fn unified_cartridge_demo_builds_and_runs_all_host_targets() {
    let root = repo_root();
    let fixture = root.join("examples/cartridge_demo");
    let tmp = TempDir::new("all_hosts");
    // Copy the package into temp so building multiple targets never dirties the repo with slime.lock.
    let demo = tmp.0.join("cartridge_demo");
    fs::create_dir_all(demo.join("src")).expect("create demo copy");
    fs::copy(fixture.join("slime.toml"), demo.join("slime.toml")).expect("copy slime.toml");
    fs::copy(fixture.join("src/main.slime"), demo.join("src/main.slime")).expect("copy main.slime");

    // 0. Slime VM unit tests pass on the shared package.
    run_ok(
        Command::new(slime_bin()).args(["test"]).arg(&demo),
        "slime test cartridge_demo",
    );

    // 1. Web Cartridge: WASM + .wasm.sym + .mjs + .d.ts/.d.mts + .wgsl + .manifest.json
    let web_dir = tmp.0.join("web");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "web", "--release", "--out"])
            .arg(&web_dir),
        "build web cartridge",
    );
    for file in [
        "cartridge_demo.wasm",
        "cartridge_demo.wasm.sym",
        "cartridge_demo.mjs",
        "cartridge_demo.d.ts",
        "cartridge_demo.d.mts",
        "cartridge_demo.wgsl",
        "cartridge_demo.manifest.json",
    ] {
        assert!(web_dir.join(file).is_file(), "missing web artifact {file}");
    }
    let wgsl = fs::read_to_string(web_dir.join("cartridge_demo.wgsl")).expect("read wgsl");
    assert!(wgsl.contains("advect_positions") && wgsl.contains("quad_vert"));
    let dts = fs::read_to_string(web_dir.join("cartridge_demo.d.ts")).expect("read d.ts");
    assert!(dts.contains("SlimeLinearMemory") && dts.contains("SlimeLiveView"));
    assert_zero_unassigned_why(&web_dir.join("cartridge_demo.wasm"), Some(&demo));

    // Real Node consumer + explicit and internal memory.grow view refresh test.
    let node_script = r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import { loadCartridgeDemo, CartridgeError } from "./cartridge_demo.mjs";
const m = await loadCartridgeDemo(fs.readFileSync("./cartridge_demo.wasm"));
const ra = m.validate_body({ x: 0, y: 0 }, { x: 10, y: 0 }, 1, 1);
const rb = m.validate_body({ x: 1.5, y: 0 }, { x: -10, y: 0 }, 1, 1);
assert.equal(ra.ok, true);
assert.deepEqual(m.validate_body({ x: 0, y: 0 }, { x: 0, y: 0 }, -1, 1), { ok: false, error: CartridgeError.InvalidMass });
const hit = m.circle_overlap(ra.value, rb.value);
assert.ok(hit && Math.abs(hit.depth - 0.5) < 0.001);
const bodies = [ra.value, rb.value];
m.integrate_batch(bodies, { x: 0, y: -10 }, 0.1);
assert.ok(Math.abs(bodies[0].vel.y - (-1)) < 0.001);
const pts = [{ x: 1, y: 2 }, { x: 3, y: 4 }];
assert.equal(m.transform_points(pts, { x: 10, y: 20 }, 2), 2);
assert.deepEqual(pts, [{ x: 12, y: 24 }, { x: 16, y: 28 }]);
const [mid, dist] = m.segment_metrics({ x: 0, y: 0 }, { x: 3, y: 4 });
assert.ok(Math.abs(mid.x - 1.5) < 0.001 && Math.abs(dist - 5) < 0.001);
assert.deepEqual(m.parse_u32_ascii(new TextEncoder().encode("4294967295")), { ok: true, value: 4294967295 });
assert.deepEqual(m.parse_u32_ascii(new TextEncoder().encode("4294967296")), { ok: false, error: CartridgeError.Overflow });
assert.deepEqual(m.parse_u32_ascii(new Uint8Array([])), { ok: false, error: CartridgeError.EmptyInput });
assert.deepEqual(m.parse_u32_ascii(new TextEncoder().encode("12x")), { ok: false, error: CartridgeError.InvalidDigit });
assert.deepEqual(m.parse_packet_header(new Uint8Array([0x4c, 0x53, 3, 9, 5, 0, 0, 0])), {
  ok: true,
  value: { magic: 0x534c, version: 3, count: 5, flags: 9 },
});
assert.deepEqual(m.parse_packet_header(new Uint8Array([0, 0, 0, 0, 0, 0, 0, 0])), { ok: false, error: CartridgeError.BadMagic });
assert.equal(m.fnv1a_32(new TextEncoder().encode("hello")), 0x4f9f2cab);
const ptr = m.memory.alloc(16, 4);
const live = m.memory.liveView(ptr, 4, "f32");
live.write(0, 12.5);
live.write(3, -7.25);
const g0 = m.memory.generation;
const b0 = m.memory.buffer;
m.memory.grow(2);
assert.ok(m.memory.generation > g0 && m.memory.buffer !== b0);
assert.equal(live.read(0), 12.5);
assert.equal(live.read(3), -7.25);
m.fnv1a_32(new Uint8Array(200_000).fill(0x41));
assert.equal(live.read(0), 12.5);
assert.equal(live.generation, m.memory.generation);
"#;
    run_ok(
        Command::new("node")
            .current_dir(&web_dir)
            .args(["--input-type=module", "-e", node_script]),
        "node web cartridge consumer",
    );

    // Optional headless Chrome verification of memory.grow auto-refreshing views.
    let chrome = ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "google-chrome", "chromium"]
        .into_iter()
        .find(|p| Path::new(p).is_file());
    if let Some(chrome_bin) = chrome {
        verify_web_memory_grow_in_chrome(chrome_bin, &web_dir);
    }

    // 2. C11 / C++17 host cartridge + .hlsl + Mach-O 0 B byte ledger.
    let c_dir = tmp.0.join("c");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "c", "--release", "--out"])
            .arg(&c_dir),
        "build c cartridge",
    );
    assert!(c_dir.join("cartridge_demo.hlsl").is_file());
    assert!(c_dir.join("cartridge_demo.manifest.json").is_file());
    if cfg!(target_os = "macos") {
        assert_zero_unassigned_why(&c_dir.join("libcartridge_demo.o"), None);
    }

    let c_client = r#"
#include "cartridge_demo.h"
#include <assert.h>
#include <math.h>
int main(void) {
    SlimeResult_Body2D_CartridgeError ra = validate_body((SlimeVec2){0, 0}, (SlimeVec2){10, 0}, 1.0f, 1.0f);
    SlimeResult_Body2D_CartridgeError rb = validate_body((SlimeVec2){1.5f, 0}, (SlimeVec2){-10, 0}, 1.0f, 1.0f);
    SlimeResult_Body2D_CartridgeError bad = validate_body((SlimeVec2){0, 0}, (SlimeVec2){0, 0}, -1.0f, 1.0f);
    assert(ra.is_ok && rb.is_ok && !bad.is_ok && bad.payload.err == CartridgeError_InvalidMass);
    SlimeOption_Hit2D hit = circle_overlap(ra.payload.ok, rb.payload.ok);
    assert(hit.is_some && fabsf(hit.value.depth - 0.5f) < 0.001f);
    Body2D bodies[2] = { ra.payload.ok, rb.payload.ok };
    integrate_batch((SlimeMutSlice_Body2D){ bodies, 2 }, (SlimeVec2){0, -10}, 0.1f);
    assert(fabsf(bodies[0].vel.y - (-1.0f)) < 0.001f);
    SlimeVec2 pts[2] = { {1, 2}, {3, 4} };
    assert(transform_points((SlimeMutSlice_Vec2){ pts, 2 }, (SlimeVec2){10, 20}, 2.0f) == 2u);
    assert(fabsf(pts[0].x - 12.0f) < 0.001f && fabsf(pts[1].y - 28.0f) < 0.001f);
    SlimeTuple_Vec2_F32 m = segment_metrics((SlimeVec2){0, 0}, (SlimeVec2){3, 4});
    assert(fabsf(m._0.x - 1.5f) < 0.001f && fabsf(m._1 - 5.0f) < 0.001f);
    const uint8_t digits[] = "4294967295";
    SlimeResult_U32_CartridgeError num = parse_u32_ascii((SlimeSlice_U8){ digits, 10 });
    assert(num.is_ok && num.payload.ok == 4294967295u);
    const uint8_t hdr_bytes[8] = { 0x4c, 0x53, 3, 9, 5, 0, 0, 0 };
    SlimeResult_PacketHeader_CartridgeError hdr = parse_packet_header((SlimeSlice_U8){ hdr_bytes, 8 });
    assert(hdr.is_ok && hdr.payload.ok.magic == 0x534cu && hdr.payload.ok.flags == 9u);
    const uint8_t hello[] = "hello";
    assert(fnv1a_32((SlimeSlice_U8){ hello, 5 }) == 0x4f9f2cabu);
    return 0;
}
"#;
    let cpp_client = r#"
#include "cartridge_demo.h"
#include <cassert>
#include <cmath>
int main() {
    auto ra = validate_body(SlimeVec2{0, 0}, SlimeVec2{10, 0}, 1.0f, 1.0f);
    auto rb = validate_body(SlimeVec2{1.5f, 0}, SlimeVec2{-10, 0}, 1.0f, 1.0f);
    assert(ra.is_ok && rb.is_ok);
    auto hit = circle_overlap(ra.payload.ok, rb.payload.ok);
    assert(hit.is_some && std::fabs(hit.value.depth - 0.5f) < 0.001f);
    const uint8_t hello[] = "hello";
    assert(fnv1a_32(SlimeSlice_U8{ hello, 5 }) == 0x4f9f2cabu);
    return 0;
}
"#;
    fs::write(c_dir.join("client.c"), c_client).expect("write client.c");
    fs::write(c_dir.join("client.cpp"), cpp_client).expect("write client.cpp");
    let mut c_build = Command::new("clang");
    c_build
        .current_dir(&c_dir)
        .args([
            "-std=c11",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic-errors",
            "-I.",
            "client.c",
            "libcartridge_demo.a",
        ]);
    if !cfg!(windows) {
        c_build.arg("-lm");
    }
    c_build.args(["-o", "client_c"]);
    run_ok(&mut c_build, "compile C11 consumer");
    run_ok(&mut Command::new(c_dir.join("client_c")), "run C11 consumer");
    let mut cpp_build = Command::new("clang++");
    cpp_build
        .current_dir(&c_dir)
        .args([
            "-std=c++17",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic-errors",
            "-I.",
            "client.cpp",
            "libcartridge_demo.a",
        ]);
    if !cfg!(windows) {
        cpp_build.arg("-lm");
    }
    cpp_build.args(["-o", "client_cpp"]);
    run_ok(&mut cpp_build, "compile C++17 consumer");
    run_ok(&mut Command::new(c_dir.join("client_cpp")), "run C++17 consumer");

    // 3. Windows x86-64 MSVC COFF cartridge (.obj + .lib + .h + .hlsl + ABI check + 0 B ledger).
    let win_dir = tmp.0.join("msvc");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "windows-x86_64-msvc", "--release", "--out"])
            .arg(&win_dir),
        "build windows-x86_64-msvc cartridge",
    );
    assert!(win_dir.join("cartridge_demo.obj").is_file());
    assert!(win_dir.join("cartridge_demo.lib").is_file());
    assert!(win_dir.join("cartridge_demo.hlsl").is_file());
    assert_zero_unassigned_why(&win_dir.join("cartridge_demo.obj"), None);
    assert_zero_unassigned_why(&win_dir.join("cartridge_demo.lib"), None);

    let abi_src = win_dir.join("abi_probe.c");
    fs::write(
        &abi_src,
        r#"#include "cartridge_demo.h"
uint32_t probe_fnv(const uint8_t *p, size_t n) { SlimeSlice_U8 s = { p, n }; return fnv1a_32(s); }
SlimeResult_Body2D_CartridgeError probe_val(SlimeVec2 a, SlimeVec2 b, float m, float r) { return validate_body(a, b, m, r); }
"#,
    )
    .expect("write abi_probe.c");
    let win_obj = win_dir.join("probe_win.obj");
    let sysv_obj = win_dir.join("probe_sysv.o");
    run_ok(
        Command::new("clang")
            .current_dir(&win_dir)
            .args([
                "-target",
                "x86_64-pc-windows-msvc",
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic-errors",
                "-I.",
                "-c",
            ])
            .arg(&abi_src)
            .arg("-o")
            .arg(&win_obj),
        "MSVC C11 ABI probe",
    );
    run_ok(
        Command::new("clang++")
            .current_dir(&win_dir)
            .args([
                "-target",
                "x86_64-pc-windows-msvc",
                "-std=c++17",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-x",
                "c++-header",
                "-fsyntax-only",
                "cartridge_demo.h",
            ]),
        "MSVC C++17 header check",
    );
    run_ok(
        Command::new("clang")
            .current_dir(&win_dir)
            .args([
                "-target",
                "x86_64-unknown-linux-gnu",
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic-errors",
                "-I.",
                "-c",
            ])
            .arg(&abi_src)
            .arg("-o")
            .arg(&sysv_obj),
        "SysV C11 ABI probe",
    );
    let win_dis = run_ok(
        Command::new("llvm-objdump").args(["-d"]).arg(&win_obj),
        "objdump win64",
    );
    let sysv_dis = run_ok(
        Command::new("llvm-objdump").args(["-d"]).arg(&sysv_obj),
        "objdump sysv",
    );
    // Win64 passes the 16-byte SlimeSlice_U8 by hidden pointer (`leaq ...(%rsp), %rcx`).
    assert!(
        win_dis.contains("(%rsp), %rcx"),
        "expected Win64 indirect slice pointer in:\n{win_dis}"
    );
    // SysV passes `{ptr, len}` directly in registers with tail jump.
    assert!(
        sysv_dis.contains("jmp"),
        "expected SysV register tail-call in:\n{sysv_dis}"
    );

    // 4. Safe Rust cartridge + downstream `#![forbid(unsafe_code)]` Cargo consumer.
    let rs_dir = tmp.0.join("rust");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&demo)
            .args(["--lib", "--target", "rust", "--release", "--out"])
            .arg(&rs_dir),
        "build rust cartridge",
    );
    let rs_app = tmp.0.join("rs_consumer");
    fs::create_dir_all(rs_app.join("src")).expect("create rs_consumer");
    fs::write(
        rs_app.join("Cargo.toml"),
        format!(
            "[package]\nname = \"rs_consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dev-dependencies]\ncartridge_demo = {{ path = \"{}\" }}\n",
            rs_dir.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write consumer Cargo.toml");
    fs::write(rs_app.join("src/lib.rs"), "#![forbid(unsafe_code)]\n").expect("write consumer lib.rs");
    fs::write(
        rs_app.join("src/lib.rs"),
        r#"#![forbid(unsafe_code)]
#[cfg(test)]
mod tests {
    use cartridge_demo::*;
    #[test]
    fn consumes_cartridge_safely() {
        let a = validate_body(Vec2 { x: 0.0, y: 0.0 }, Vec2 { x: 10.0, y: 0.0 }, 1.0, 1.0).unwrap();
        let b = validate_body(Vec2 { x: 1.5, y: 0.0 }, Vec2 { x: -10.0, y: 0.0 }, 1.0, 1.0).unwrap();
        assert_eq!(validate_body(Vec2::default(), Vec2::default(), -1.0, 1.0), Err(CartridgeError::InvalidMass));
        assert!((circle_overlap(a, b).unwrap().depth - 0.5).abs() < 0.001);
        let mut bodies = [a, b];
        integrate_batch(&mut bodies, Vec2 { x: 0.0, y: -10.0 }, 0.1);
        assert!((bodies[0].vel.y - (-1.0)).abs() < 0.001);
        let mut pts = [Vec2 { x: 1.0, y: 2.0 }, Vec2 { x: 3.0, y: 4.0 }];
        assert_eq!(transform_points(&mut pts, Vec2 { x: 10.0, y: 20.0 }, 2.0), 2);
        let (mid, dist) = segment_metrics(Vec2 { x: 0.0, y: 0.0 }, Vec2 { x: 3.0, y: 4.0 });
        assert!((mid.x - 1.5).abs() < 0.001 && (dist - 5.0).abs() < 0.001);
        assert_eq!(parse_u32_ascii(b"4294967295"), Ok(4294967295));
        assert_eq!(parse_u32_ascii(b"4294967296"), Err(CartridgeError::Overflow));
        assert_eq!(
            parse_packet_header(&[0x4c, 0x53, 3, 9, 5, 0, 0, 0]),
            Ok(PacketHeader { magic: 0x534c, version: 3, count: 5, flags: 9 })
        );
        assert_eq!(fnv1a_32(b"hello"), 0x4f9f2cab);
        assert_eq!(fnv1a_32(&[]), 0x811c9dc5);
        assert_eq!(parse_u32_ascii(&[]), Err(CartridgeError::EmptyInput));
        let mut empty_bodies: [Body2D; 0] = [];
        integrate_batch(&mut empty_bodies, Vec2 { x: 0.0, y: -10.0 }, 0.1);
        let mut empty_pts: [Vec2; 0] = [];
        assert_eq!(transform_points(&mut empty_pts, Vec2 { x: 1.0, y: 2.0 }, 3.0), 0);
    }
}
"#,
    )
    .expect("write consumer test");
    run_ok(
        Command::new("cargo")
            .args(["test", "--offline", "--manifest-path"])
            .arg(rs_app.join("Cargo.toml")),
        "cargo test #![forbid(unsafe_code)] consumer",
    );

    // 5. Apple Swift XCFramework + Metal pipelines (macOS host).
    if cfg!(target_os = "macos") {
        let sw_dir = tmp.0.join("swift");
        run_ok(
            Command::new(slime_bin())
                .args(["build"])
                .arg(&demo)
                .args(["--lib", "--target", "swift", "--release", "--out"])
                .arg(&sw_dir),
            "build swift cartridge",
        );
        let host_slice = if cfg!(target_arch = "x86_64") {
            "macos-x86_64"
        } else {
            "macos-arm64"
        };
        let xcf = sw_dir.join("CartridgeDemo.xcframework");
        assert!(xcf.join("Info.plist").is_file());
        assert!(xcf.join(host_slice).is_dir());
        assert!(sw_dir.join("cartridge_demo.msl").is_file());

        let driver = sw_dir.join("main.swift");
        fs::write(
            &driver,
            r#"import Foundation
#if canImport(Metal)
import Metal
#endif
let a = try validate_body(pos: Vec2(x: 0, y: 0), vel: Vec2(x: 10, y: 0), mass: 1, radius: 1)
let b = try validate_body(pos: Vec2(x: 1.5, y: 0), vel: Vec2(x: -10, y: 0), mass: 1, radius: 1)
do { _ = try validate_body(pos: Vec2(x: 0, y: 0), vel: Vec2(x: 0, y: 0), mass: -1, radius: 1); fatalError() }
catch CartridgeError.InvalidMass {}
guard let hit = circle_overlap(a: a, b: b), abs(hit.depth - 0.5) < 0.001 else { fatalError() }
var bodies = [a, b]
integrate_batch(bodies: &bodies, gravity: Vec2(x: 0, y: -10), dt: 0.1)
precondition(abs(bodies[0].vel.y - (-1.0)) < 0.001)
var pts = [Vec2(x: 1, y: 2), Vec2(x: 3, y: 4)]
precondition(transform_points(pts: &pts, offset: Vec2(x: 10, y: 20), scale: 2.0) == 2)
let (mid, dist) = segment_metrics(a: Vec2(x: 0, y: 0), b: Vec2(x: 3, y: 4))
precondition(abs(mid.x - 1.5) < 0.001 && abs(dist - 5.0) < 0.001)
let parsedNum = try parse_u32_ascii(bytes: Array("4294967295".utf8))
precondition(parsedNum == 4294967295)
let hdr = try parse_packet_header(bytes: [0x4c, 0x53, 3, 9, 5, 0, 0, 0])
precondition(hdr == PacketHeader(magic: 0x534c, version: 3, count: 5, flags: 9))
precondition(fnv1a_32(bytes: Array("hello".utf8)) == 0x4f9f2cab)
precondition(fnv1a_32(bytes: []) == 0x811c9dc5)
var emptyBodies: [Body2D] = []
integrate_batch(bodies: &emptyBodies, gravity: Vec2(x: 0, y: -10), dt: 0.1)
var emptyPts: [Vec2] = []
precondition(transform_points(pts: &emptyPts, offset: Vec2(x: 1, y: 2), scale: 3.0) == 0)
#if canImport(Metal)
if let device = MTLCreateSystemDefaultDevice() {
    let lib = try CartridgeDemoShaders.makeLibrary(device: device)
    let cdesc = CartridgeDemoShaders.makeComputePipelineDescriptor(library: lib)!
    let _ = try device.makeComputePipelineState(descriptor: cdesc, options: [], reflection: nil)
    let rdesc = CartridgeDemoShaders.makeRenderPipelineDescriptor(library: lib)
    let _ = try device.makeRenderPipelineState(descriptor: rdesc)
}
#endif
print("SWIFT_OK")
"#,
        )
        .expect("write swift driver");
        let sw_bin = sw_dir.join("driver");
        run_ok(
            Command::new("swiftc")
                .arg("-I")
                .arg(xcf.join(format!("{host_slice}/Headers")))
                .arg(sw_dir.join("CartridgeDemo.swift"))
                .arg(&driver)
                .arg(xcf.join(format!("{host_slice}/libcartridge_demo.a")))
                .args(["-lm", "-o"])
                .arg(&sw_bin),
            "compile swift macos consumer",
        );
        let sw_out = run_ok(&mut Command::new(&sw_bin), "run swift macos consumer");
        assert!(sw_out.contains("SWIFT_OK"));

        if xcf.join("ios-arm64-simulator").is_dir() {
            let sdk = run_ok(
                Command::new("xcrun").args(["--sdk", "iphonesimulator", "--show-sdk-path"]),
                "ios sim sdk",
            );
            run_ok(
                Command::new("swiftc")
                    .args([
                        "-typecheck",
                        "-target",
                        "arm64-apple-ios16.0-simulator",
                        "-sdk",
                        sdk.trim(),
                        "-I",
                    ])
                    .arg(xcf.join("ios-arm64-simulator/Headers"))
                    .arg(sw_dir.join("CartridgeDemo.swift")),
                "swift ios simulator typecheck",
            );
        }
    }
}

#[test]
fn rust_and_swift_cartridges_own_handles_tagged_enums_and_result_error_boxes() {
    let tmp = TempDir::new("handles_enums");
    let src = tmp.0.join("complex.slime");
    let table = include_str!("../../../tools/slimefall/interop/web_host_heap/main.slime");
    fs::write(
        &src,
        format!(
            "{table}\n{}\n",
            r#"
@world
pub struct Counter { pub count: u32 }
pub enum Shape { Dot, Circle(f32), Rect(vec2) }
@export("counter_new")
pub fn start(initial: u32) -> Counter { Counter { count: initial } }
@export("counter_add")
pub fn add(mut c: Counter, delta: u32) -> u32 { c.count = c.count.wrapping_add(delta); c.count }
@export("counter_consume")
pub fn finish(c: Counter) -> u32 { c.count }
@export
pub fn shape_area(s: Shape) -> f32 {
    match s { .Dot => 0.0, .Circle(r) => 3.14159265 * r * r, .Rect(sz) => sz.x * sz.y }
}
@export
pub fn flip_flag(mut b: bool) -> bool { b = !b; b }
@export
pub fn check_code(x: i32) -> Result<i32, i32> { if x < 0 { Err(x) } else { Ok(x * 2) } }
@export
pub fn str_len_check(s: str) -> usize { s.len() }
"#
        ),
    )
    .expect("write complex.slime");

    let rs_dir = tmp.0.join("rust");
    run_ok(
        Command::new(slime_bin())
            .args(["build"])
            .arg(&src)
            .args(["--lib", "--target", "rust", "--release", "--out"])
            .arg(&rs_dir),
        "build complex rust",
    );
    let generated_rs = fs::read_to_string(rs_dir.join("src/lib.rs")).expect("read generated lib.rs");
    assert!(
        !generated_rs.contains("into_raw_ptr"),
        "must use stack-pinned take_raw_ptr(&mut self), not dangling into_raw_ptr(mut self)"
    );
    assert!(generated_rs.contains("take_raw_ptr(&mut self)"));

    let rs_app = tmp.0.join("rs_app");
    fs::create_dir_all(rs_app.join("src")).expect("create rs_app");
    fs::write(
        rs_app.join("Cargo.toml"),
        format!(
            "[package]\nname = \"complex_consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dev-dependencies]\ncomplex = {{ path = \"{}\" }}\n",
            rs_dir.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write Cargo.toml");
    fs::write(
        rs_app.join("src/lib.rs"),
        r#"#![forbid(unsafe_code)]
#[cfg(test)]
mod tests {
    use complex::*;
    #[test]
    fn handles_enums_and_mut_refs() {
        let mut owned = fresh();
        fill(&mut owned, 2048);
        assert_eq!(live(&owned), 2048);
        // Exercises move-consume through `take_raw_ptr(&mut self)` in release mode!
        assert_eq!(consume(owned), 2048);
        {
            let mut dropped = fresh();
            fill(&mut dropped, 512);
            assert_eq!(live(&dropped), 512);
        }
        let mut c = start(10);
        assert_eq!(add(&mut c, 5), 15);
        assert_eq!(finish(&c), 15);
        assert!((shape_area(&Shape::Circle(2.0)) - 12.56637).abs() < 0.001);
        assert!((shape_area(&Shape::Rect(Vec2 { x: 3.0, y: 4.0 })) - 12.0).abs() < 0.001);
        assert_eq!(shape_area(&Shape::Dot), 0.0);
        let mut f = false;
        assert!(flip_flag(&mut f) && f);
        assert_eq!(check_code(6), Ok(12));
        assert_eq!(check_code(-3), Err(-3));
        assert_eq!(str_len_check(""), 0);
        assert_eq!(str_len_check("slime"), 5);
    }
}
"#,
    )
    .expect("write rs test");
    run_ok(
        Command::new("cargo")
            .args(["test", "--release", "--offline", "--manifest-path"])
            .arg(rs_app.join("Cargo.toml")),
        "cargo test --release complex rust consumer",
    );

    if cfg!(target_os = "macos") {
        let sw_dir = tmp.0.join("swift");
        run_ok(
            Command::new(slime_bin())
                .args(["build"])
                .arg(&src)
                .args(["--lib", "--target", "swift", "--release", "--out"])
                .arg(&sw_dir),
            "build complex swift",
        );
        let driver = sw_dir.join("main.swift");
        fs::write(
            &driver,
            r#"import Foundation
do {
    let owned = fresh()
    fill(b: owned, n: 2048)
    precondition(live(b: owned) == 2048)
    precondition(consume(b: owned) == 2048)
}
do {
    let dropped = fresh()
    fill(b: dropped, n: 512)
    precondition(live(b: dropped) == 512)
}
do {
    let c = start(initial: 10)
    precondition(add(c: c, delta: 5) == 15)
    precondition(finish(c: c) == 15)
}
precondition(abs(shape_area(s: .Circle(2.0)) - 12.56637) < 0.001)
precondition(abs(shape_area(s: .Rect(Vec2(x: 3.0, y: 4.0))) - 12.0) < 0.001)
precondition(shape_area(s: .Dot) == 0.0)
var flag = false
precondition(flip_flag(b: &flag) && flag)
let okVal = try check_code(x: 6)
precondition(okVal == 12)
do {
    _ = try check_code(x: -3)
    fatalError("expected throw")
} catch let err as ComplexErrorBox_Int32 {
    precondition(err.value == -3)
}
precondition(str_len_check(s: "") == 0)
precondition(str_len_check(s: "slime") == 5)
print("SWIFT_COMPLEX_OK")
"#,
        )
        .expect("write swift driver");
        let host_slice = if cfg!(target_arch = "x86_64") {
            "macos-x86_64"
        } else {
            "macos-arm64"
        };
        let xcf = sw_dir.join("Complex.xcframework");
        let sw_bin = sw_dir.join("driver");
        run_ok(
            Command::new("swiftc")
                .arg("-I")
                .arg(xcf.join(format!("{host_slice}/Headers")))
                .arg(sw_dir.join("Complex.swift"))
                .arg(&driver)
                .arg(xcf.join(format!("{host_slice}/libcomplex.a")))
                .args(["-lm", "-o"])
                .arg(&sw_bin),
            "compile complex swift consumer",
        );
        let sw_out = run_ok(&mut Command::new(&sw_bin), "run complex swift consumer");
        assert!(sw_out.contains("SWIFT_COMPLEX_OK"));
    }
}

fn verify_web_memory_grow_in_chrome(chrome_bin: &str, web_dir: &Path) {
    let html = r#"<!doctype html><html><body><pre id="out">PENDING</pre>
<script type="module">
try {
  const { loadCartridgeDemo } = await import('./cartridge_demo.mjs');
  const bytes = await (await fetch('./cartridge_demo.wasm')).arrayBuffer();
  const m = await loadCartridgeDemo(bytes);
  const ptr = m.memory.alloc(16, 4);
  const live = m.memory.liveView(ptr, 4, 'f32');
  live.write(0, 42.25);
  const gen0 = m.memory.generation;
  m.memory.grow(3);
  const big = new Uint8Array(200000).fill(0x41);
  const hash = m.fnv1a_32(big);
  const ok = m.memory.generation > gen0 && live.read(0) === 42.25 && typeof hash === 'number';
  document.getElementById('out').textContent = ok ? `CHROME_OK:${gen0}:${m.memory.generation}` : 'CHROME_FAIL';
} catch (e) {
  document.getElementById('out').textContent = 'CHROME_ERR:' + e;
}
</script></body></html>"#;
    let _ = fs::write(web_dir.join("index.html"), html);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind localhost");
    let port = listener.local_addr().expect("addr").port();
    let dir = web_dir.to_path_buf();
    let handle = thread::spawn(move || {
        for stream in listener.incoming().take(12).flatten() {
            let mut s = stream;
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let clean = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
            let file_path = dir.join(clean);
            if let Ok(body) = fs::read(&file_path) {
                let ctype = if clean.ends_with(".wasm") {
                    "application/wasm"
                } else if clean.ends_with(".mjs") {
                    "text/javascript"
                } else {
                    "text/html"
                };
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(hdr.as_bytes());
                let _ = s.write_all(&body);
            } else {
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        }
    });

    let mut browser = Command::new(chrome_bin);
    // Chrome's account services need the real home on macOS, while each test
    // keeps its browser state inside the fixture directory.
    if cfg!(target_os = "macos") {
        browser.env_remove("HOME");
    }
    let dom = run_ok(
        browser
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "--no-sandbox",
                "--virtual-time-budget=5000",
                "--dump-dom",
            ])
            .arg(format!(
                "--user-data-dir={}",
                web_dir.join("chrome-profile").display()
            ))
            .arg(format!("http://127.0.0.1:{port}/")),
        "headless Chrome memory.grow test",
    );
    drop(handle);
    assert!(
        dom.contains("<pre id=\"out\">CHROME_OK:"),
        "headless Chrome memory.grow failed:\n{dom}"
    );
}
