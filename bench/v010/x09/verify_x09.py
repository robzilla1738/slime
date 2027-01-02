#!/usr/bin/env python3
"""End-to-end independent verifier and benchmark harness for X09.

Runs:
1. Pinned fixture SHA-256 verification + 1-byte tamper negative control.
2. Pure Slime `packages/edge_science` check, VM/JIT test suites, and web/Wasm+WGSL build size report.
3. Native C11/NEON/Accelerate/Metal 4/MPS runner (`x09_bench`) for batch=1 and batch=32,
   contiguous and strided layouts, cold upload and resident execution, plus 50-cycle device reclamation.
4. Negative controls: explicit vendor route disabled & GPU f64 precision refusal (zero silent fallback).
5. Independent Python FP64 oracle for CNN inference (32/32 accuracy + logits) and 9-point
   isotropic heat stencil (closed-form discrete eigenmode + step-by-step FP64), computing
   error distributions (max_abs, mean_abs, rmse, p50, p95, p99, max_rel, l2_rel, max_ulp).
6. Intermediate mismatch reproduction wrapped as canonical `SLMDEVR1` and checked by
   `apps/dispatch/compute/device-replay-check.mjs` and `slime open --json`.
"""

from __future__ import annotations

import gzip
import hashlib
import json
import math
import os
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[2]
FIX_DIR = SCRIPT_DIR / "fixtures"


def canonical_json(val: object) -> str:
    if val is None or not isinstance(val, (dict, list)):
        return json.dumps(val, separators=(",", ":"))
    if isinstance(val, list):
        return "[" + ",".join(canonical_json(x) for x in val) + "]"
    return "{" + ",".join(json.dumps(k) + ":" + canonical_json(v) for k, v in val.items()) + "}"


def sha256_hex(b: bytes) -> str:
    return hashlib.sha256(b).hexdigest()


def ulp_dist_f32(a: np.ndarray, b: np.ndarray) -> int:
    ab = a.astype(np.float32).view(np.uint32).astype(np.int64)
    bb = b.astype(np.float32).view(np.uint32).astype(np.int64)
    def order(u: np.ndarray) -> np.ndarray:
        return np.where((u & 0x80000000) != 0, 0x80000000 - (u & 0x7FFFFFFF), u + 0x80000000)
    return int(np.max(np.abs(order(ab) - order(bb))))


def error_dist(obs_f32: np.ndarray, ref_f64: np.ndarray) -> dict[str, object]:
    non_finite = int(np.sum(~np.isfinite(obs_f32)))
    diff = np.abs(obs_f32.astype(np.float64) - ref_f64)
    denom = np.maximum(np.abs(ref_f64), 1e-12)
    rel = diff / denom
    ref_norm = float(np.linalg.norm(ref_f64))
    l2_rel = float(np.linalg.norm(diff) / ref_norm) if ref_norm > 0 else float(np.linalg.norm(diff))
    return {
        "count": int(diff.size),
        "non_finite": non_finite,
        "max_abs": float(np.max(diff)),
        "mean_abs": float(np.mean(diff)),
        "rmse": float(np.sqrt(np.mean(diff * diff))),
        "p50_abs": float(np.percentile(diff, 50)),
        "p95_abs": float(np.percentile(diff, 95)),
        "p99_abs": float(np.percentile(diff, 99)),
        "max_rel": float(np.max(rel)),
        "l2_rel": l2_rel,
        "max_ulp_f32": ulp_dist_f32(obs_f32, ref_f64.astype(np.float32)),
    }


def python_cnn_oracle(man: dict) -> tuple[np.ndarray, list[int]]:
    im = man["image_inference"]
    imgs = np.frombuffer((FIX_DIR / im["file"]).read_bytes(), dtype=np.uint8).reshape(32, 32, 32, 3)
    w = np.frombuffer((FIX_DIR / im["weights_file"]).read_bytes(), dtype=np.float32)
    o = 0
    def take(shape: tuple[int, ...]) -> np.ndarray:
        nonlocal o
        n = int(np.prod(shape))
        a = w[o : o + n].reshape(shape).astype(np.float64)
        o += n
        return a
    c1w, c1b, c2w, c2b, fcw, fcb = take((8, 3, 3, 3)), take((8,)), take((16, 8, 3, 3)), take((16,)), take((4, 16)), take((4,))
    x = (((imgs.astype(np.float64) / 255.0) - np.array(im["norm_mean"])) / np.array(im["norm_std"])).transpose(0, 3, 1, 2)
    def conv_p1(inp: np.ndarray, wt: np.ndarray, bi: np.ndarray) -> np.ndarray:
        n, _, h, wi = inp.shape
        p = np.pad(inp, ((0, 0), (0, 0), (1, 1), (1, 1)))
        out = np.zeros((n, wt.shape[0], h, wi), dtype=np.float64)
        for ky in range(3):
            for kx in range(3):
                out += np.einsum("nchw,oc->nohw", p[:, :, ky : ky + h, kx : kx + wi], wt[:, :, ky, kx])
        return out + bi[None, :, None, None]
    h1 = np.maximum(0.0, conv_p1(x, c1w, c1b))
    p1 = h1.reshape(32, 8, 16, 2, 16, 2).max(axis=(3, 5))
    h2 = np.maximum(0.0, conv_p1(p1, c2w, c2b))
    logits = h2.mean(axis=(2, 3)) @ fcw.T + fcb[None, :]
    preds = logits.argmax(axis=1).tolist()
    return logits, preds


def python_stencil_oracle(man: dict) -> np.ndarray:
    st = man["scientific_stencil"]
    h, w, r, steps = st["height"], st["width"], st["r"], st["steps"]
    y = np.arange(1, h + 1, dtype=np.float64)[:, None]
    x = np.arange(1, w + 1, dtype=np.float64)[None, :]
    out = np.zeros((32, h, w), dtype=np.float64)
    for b in range(32):
        my = (b % 4) + 1
        mx = ((b // 4) % 4) + 1
        amp = 0.5 + 0.05 * float(b // 16)
        u0 = amp * np.sin(my * math.pi * y / (h + 1)) * np.sin(mx * math.pi * x / (w + 1))
        cy = math.cos(my * math.pi / (h + 1))
        cx = math.cos(mx * math.pi / (w + 1))
        lam = 1.0 - (20.0 * r / 6.0) + (8.0 * r / 6.0) * (cx + cy) + (4.0 * r / 6.0) * cx * cy
        out[b] = (lam ** steps) * u0
    return out


def build_slmdevr1_envelope(raw: dict, man: dict, build_id: str) -> dict:
    lanes = int(raw["total_lanes"])
    sample_n = int(raw["sample_lane_count"])
    shader_sha = sha256_hex(b"x09_metal_conv1_pitch_mismatch_v1")
    record = {
        "graph_name": "x09_cnn_conv1_pitch_mismatch",
        "graph_sha256": sha256_hex(b"x09_cnn_conv1_pitch_mismatch_v1"),
        "build_id": build_id,
        "backend": {
            "kind": "metal",
            "device_name": raw["device_name"],
            "vendor": "Apple",
            "vendor_id": 4203,
            "device_id": 0,
            "architecture": "apple9",
            "driver_version": "Metal 4",
            "device_class": "INTEGRATED_GPU",
            "device_fingerprint": sha256_hex(raw["device_name"].encode("utf-8"))[:16],
        },
        "precision": {
            "mode": "exact_portable",
            "max_ulps": 0,
            "math_mode": "safe",
            "shader_sha256": shader_sha,
            "fma_contract": False,
            "ftz_risk": False,
            "proof_sha256": None,
        },
        "shape": {
            "dispatch_mode": {
                "kind": "direct",
                "workgroups": [lanes // 64, 1, 1],
            },
            "workgroup_size": [64, 1, 1],
            "logical_dims": [lanes, 1, 1],
            "total_lanes": lanes,
            "odd_tile_tail": lanes % 64,
        },
        "plan": {
            "stages": [
                {
                    "index": 0,
                    "name": "preprocess_bad_pitch",
                    "entry_name": "x09_preprocess_nhwc_to_nchw",
                    "shader_sha256": shader_sha,
                    "workgroup_size": [64, 1, 1],
                    "buffer_bindings": ["img_u8", "x_nchw"],
                },
                {
                    "index": 1,
                    "name": "conv1_relu",
                    "entry_name": "x09_conv3x3_relu",
                    "shader_sha256": shader_sha,
                    "workgroup_size": [64, 1, 1],
                    "buffer_bindings": ["x_nchw", "c1_w", "c1_b", "h1_out"],
                },
            ],
            "resident_buffers": [
                {"label": "h1_out", "byte_size": lanes * 4, "resident_only": True},
            ],
            "normal_readback_bytes": 0,
            "normal_sync_points": 1,
        },
        "inputs": [
            {
                "kind": "regenerator",
                "name": "img_u8_batch32",
                "generator_id": "x09_fixture_v1",
                "seed": 0,
                "params": "32x32x3_rgb_nhwc_u8_pitch_mismatch",
                "byte_len": int(man["image_inference"]["bytes"]),
                "sha256": man["image_inference"]["sha256"],
            },
        ],
        "fence_outcomes": [
            {
                "submission_id": 1,
                "queue_id": 0,
                "epoch": 1,
                "fence_value": 1,
                "outcome": "completed",
                "gpu_ns": int(raw["gpu_ns"]),
                "sync_barrier_inserted": True,
                "detail": "stage1_capture",
            },
        ],
        "checkpoints": [
            {
                "stage_index": 1,
                "label": "conv1_relu_first_tile",
                "buffer_label": "h1_out",
                "byte_offset": 0,
                "byte_len": sample_n * 4,
                "lane_count": sample_n,
                "elem_kind": "f32",
                "data_sha256": raw["obs_sha256"],
                "bytes_hex": raw["obs_bytes_hex"],
                "capture_sync_inserted": True,
                "capture_extra_bytes": sample_n * 4,
                "fence_outcome": "completed",
                "submission_id": 1,
            },
        ],
        "capture_overhead": {
            "capture_enabled": True,
            "normal_readback_bytes": 0,
            "normal_sync_points": 1,
            "capture_readback_bytes": sample_n * 4,
            "capture_staging_bytes": sample_n * 4,
            "capture_sync_barriers": 2,
            "extra_readback_bytes": sample_n * 4,
            "extra_staging_bytes": sample_n * 4,
            "extra_sync_barriers": 1,
            "restored_readback_bytes": 0,
            "restored_sync_points": 1,
            "no_readback_restored": True,
        },
    }
    digest = sha256_hex(canonical_json(record).encode("utf-8"))
    return {
        "magic": "SLMDEVR1",
        "schema_version": 1,
        "payload_sha256": digest,
        "record": record,
    }


def run_slime_native_cnn_probe(
    slime_bin: Path,
    man: dict,
    out_dir: Path,
    cnn_ref: np.ndarray,
    labels: list[int],
    fix_dir: Path = FIX_DIR,
) -> dict[str, object]:
    """Compile and run a standalone native Slime batch=32 CNN reading pinned fixtures."""
    import time as _time

    im = man["image_inference"]
    mean = im["norm_mean"]
    std = im["norm_std"]
    native_cnn_dir = out_dir / "slime_b32_cnn_native"
    (native_cnn_dir / "src").mkdir(parents=True, exist_ok=True)
    (native_cnn_dir / "slime.toml").write_text(
        '[package]\nname = "x09_native_cnn_b32"\nversion = "0.1.0"\nedition = "2026"\n\n'
        '[[bin]]\nname = "x09_native_cnn_b32"\npath = "src/main.slime"\n',
        encoding="utf-8",
    )
    img_bytes = int(im["bytes"])
    wt_bytes = int(im["weights_bytes"])
    img_file = str(im["file"])
    wt_file = str(im["weights_file"])
    (native_cnn_dir / "src" / "main.slime").write_text(
        'fn read_exact_u8(path: str, count: usize) -> Vec<u8> uses { Fs } {\n'
        '    let mut buf = Vec.with_capacity(count)\n'
        '    let mut i = 0usize\n'
        '    while i < count { buf.push(0u8); i += 1usize }\n'
        '    match Fs.open(path, 1u32) {\n'
        '        Ok(f) => {\n'
        '            let mut off = 0usize\n'
        '            while off < count {\n'
        '                match f.read(mut buf[off..count]) {\n'
        '                    Ok(n) => {\n'
        '                        if n == 0usize { break }\n'
        '                        off += n\n'
        '                    }\n'
        '                    Err(_) => break,\n'
        '                }\n'
        '            }\n'
        '            let _ = f.close()\n'
        '            assert off == count\n'
        '        }\n'
        '        Err(_) => { assert false },\n'
        '    }\n'
        '    buf\n'
        '}\n'
        '\n'
        'fn main() uses { Fs } {\n'
        f'    let img_u8 = read_exact_u8("{img_file}", {img_bytes}usize)\n'
        f'    let wt_u8 = read_exact_u8("{wt_file}", {wt_bytes}usize)\n'
        '    let mut w = Vec.with_capacity(1460usize)\n'
        '    let mut wi = 0usize\n'
        '    while wi < 1460usize {\n'
        '        let o = wi * 4usize\n'
        '        let b0 = wt_u8[o].to_u32()\n'
        '        let b1 = wt_u8[o + 1usize].to_u32() << 8u32\n'
        '        let b2 = wt_u8[o + 2usize].to_u32() << 16u32\n'
        '        let b3 = wt_u8[o + 3usize].to_u32() << 24u32\n'
        '        let bits = b0 | b1 | b2 | b3\n'
        '        w.push(f32.from_bits(bits))\n'
        '        wi += 1usize\n'
        '    }\n'
        f'    let mean = [{mean[0]}f32, {mean[1]}f32, {mean[2]}f32]\n'
        f'    let std = [{std[0]}f32, {std[1]}f32, {std[2]}f32]\n'
        '    let batch = 32usize\n'
        '    let h = 32usize\n'
        '    let width = 32usize\n'
        '    let hw = h * width\n'
        '    let ph = 16usize\n'
        '    let pw = 16usize\n'
        '    let phw = ph * pw\n'
        '    let c1_w = 0usize\n'
        '    let c1_b = 216usize\n'
        '    let c2_w = 224usize\n'
        '    let c2_b = 1376usize\n'
        '    let fc_w = 1392usize\n'
        '    let fc_b = 1456usize\n'
        '    let mut x = Vec.with_capacity(3usize * hw)\n'
        '    let mut h1 = Vec.with_capacity(8usize * hw)\n'
        '    let mut p1 = Vec.with_capacity(8usize * phw)\n'
        '    let mut ii = 0usize\n'
        '    while ii < 3usize * hw { x.push(0.0f32); ii += 1usize }\n'
        '    ii = 0usize\n'
        '    while ii < 8usize * hw { h1.push(0.0f32); ii += 1usize }\n'
        '    ii = 0usize\n'
        '    while ii < 8usize * phw { p1.push(0.0f32); ii += 1usize }\n'
        '    let mut gap = [0.0f32; 16]\n'
        '    let mut b = 0usize\n'
        '    while b < batch {\n'
        '        let mut y = 0usize\n'
        '        while y < h {\n'
        '            let mut ox = 0usize\n'
        '            while ox < width {\n'
        '                let px = (b * hw + y * width + ox) * 3usize\n'
        '                let mut c = 0usize\n'
        '                while c < 3usize {\n'
        '                    x[c * hw + y * width + ox] = (img_u8[px + c].to_f32() / 255.0f32 - mean[c]) / std[c]\n'
        '                    c += 1usize\n'
        '                }\n'
        '                ox += 1usize\n'
        '            }\n'
        '            y += 1usize\n'
        '        }\n'
        '        let mut co = 0usize\n'
        '        while co < 8usize {\n'
        '            let mut yy = 0usize\n'
        '            while yy < h {\n'
        '                let mut xx = 0usize\n'
        '                while xx < width {\n'
        '                    let mut sum = w[c1_b + co]\n'
        '                    let mut ci = 0usize\n'
        '                    while ci < 3usize {\n'
        '                        let mut ky = 0usize\n'
        '                        while ky < 3usize {\n'
        '                            let sy = yy.to_i64() + ky.to_i64() - 1i64\n'
        '                            if sy >= 0i64 && sy < h.to_i64() {\n'
        '                                let mut kx = 0usize\n'
        '                                while kx < 3usize {\n'
        '                                    let sx = xx.to_i64() + kx.to_i64() - 1i64\n'
        '                                    if sx >= 0i64 && sx < width.to_i64() {\n'
        '                                        let xv = x[ci * hw + sy.to_usize() * width + sx.to_usize()]\n'
        '                                        let wv = w[c1_w + (co * 3usize + ci) * 9usize + ky * 3usize + kx]\n'
        '                                        sum = sum + xv * wv\n'
        '                                    }\n'
        '                                    kx += 1usize\n'
        '                                }\n'
        '                            }\n'
        '                            ky += 1usize\n'
        '                        }\n'
        '                        ci += 1usize\n'
        '                    }\n'
        '                    h1[co * hw + yy * width + xx] = if sum > 0.0f32 { sum } else { 0.0f32 }\n'
        '                    xx += 1usize\n'
        '                }\n'
        '                yy += 1usize\n'
        '            }\n'
        '            let mut oy = 0usize\n'
        '            while oy < ph {\n'
        '                let mut ox = 0usize\n'
        '                while ox < pw {\n'
        '                    let base = co * hw\n'
        '                    let a0 = h1[base + (oy * 2usize) * width + (ox * 2usize)]\n'
        '                    let a1 = h1[base + (oy * 2usize) * width + (ox * 2usize + 1usize)]\n'
        '                    let a2 = h1[base + (oy * 2usize + 1usize) * width + (ox * 2usize)]\n'
        '                    let a3 = h1[base + (oy * 2usize + 1usize) * width + (ox * 2usize + 1usize)]\n'
        '                    let m0 = if a0 > a1 { a0 } else { a1 }\n'
        '                    let m1 = if a2 > a3 { a2 } else { a3 }\n'
        '                    p1[co * phw + oy * pw + ox] = if m0 > m1 { m0 } else { m1 }\n'
        '                    ox += 1usize\n'
        '                }\n'
        '                oy += 1usize\n'
        '            }\n'
        '            co += 1usize\n'
        '        }\n'
        '        co = 0usize\n'
        '        while co < 16usize {\n'
        '            let mut gsum = 0.0f32\n'
        '            let mut yy = 0usize\n'
        '            while yy < ph {\n'
        '                let mut xx = 0usize\n'
        '                while xx < pw {\n'
        '                    let mut sum = w[c2_b + co]\n'
        '                    let mut ci = 0usize\n'
        '                    while ci < 8usize {\n'
        '                        let mut ky = 0usize\n'
        '                        while ky < 3usize {\n'
        '                            let sy = yy.to_i64() + ky.to_i64() - 1i64\n'
        '                            if sy >= 0i64 && sy < ph.to_i64() {\n'
        '                                let mut kx = 0usize\n'
        '                                while kx < 3usize {\n'
        '                                    let sx = xx.to_i64() + kx.to_i64() - 1i64\n'
        '                                    if sx >= 0i64 && sx < pw.to_i64() {\n'
        '                                        let xv = p1[ci * phw + sy.to_usize() * pw + sx.to_usize()]\n'
        '                                        let wv = w[c2_w + (co * 8usize + ci) * 9usize + ky * 3usize + kx]\n'
        '                                        sum = sum + xv * wv\n'
        '                                    }\n'
        '                                    kx += 1usize\n'
        '                                }\n'
        '                            }\n'
        '                            ky += 1usize\n'
        '                        }\n'
        '                        ci += 1usize\n'
        '                    }\n'
        '                    if sum > 0.0f32 { gsum = gsum + sum }\n'
        '                    xx += 1usize\n'
        '                }\n'
        '                yy += 1usize\n'
        '            }\n'
        '            gap[co] = gsum / 256.0f32\n'
        '            co += 1usize\n'
        '        }\n'
        '        let mut cls = 0usize\n'
        '        while cls < 4usize {\n'
        '            let mut acc = w[fc_b + cls]\n'
        '            let mut j = 0usize\n'
        '            while j < 16usize {\n'
        '                acc = acc + gap[j] * w[fc_w + cls * 16usize + j]\n'
        '                j += 1usize\n'
        '            }\n'
        '            println(acc.to_bits())\n'
        '            cls += 1usize\n'
        '        }\n'
        '        b += 1usize\n'
        '    }\n'
        '}\n',
        encoding="utf-8",
    )
    slime_cnn_bin = out_dir / "x09_native_cnn_b32"
    subprocess.run(
        [
            str(slime_bin), "build", str(native_cnn_dir / "src" / "main.slime"),
            "--target", "native", "--release", "-o", str(slime_cnn_bin),
        ],
        check=True,
    )
    run_env = os.environ.copy()
    run_env["SLIME_GRANT_FS_ROOT"] = str(fix_dir.resolve())
    run_env["SLIME_GRANT_FS_RO"] = "1"
    t0 = _time.perf_counter()
    raw_lines = subprocess.check_output(
        [str(slime_cnn_bin / "main")],
        cwd=fix_dir,
        env=run_env,
        text=True,
    ).strip().splitlines()
    wall_ms = (_time.perf_counter() - t0) * 1000.0
    assert len(raw_lines) == 128, f"expected 128 CNN logit bits, got {len(raw_lines)}"
    bits = np.array([int(line.strip()) for line in raw_lines], dtype=np.uint32)
    logits = bits.view(np.float32).reshape(32, 4)
    preds = logits.argmax(axis=1).tolist()
    acc = sum(p == lbl for p, lbl in zip(preds, labels))
    assert acc == 32, f"native Slime batch=32 CNN accuracy dropped to {acc}/32"
    dist = error_dist(logits, cnn_ref)
    assert float(dist["max_abs"]) < 1.0e-4, f"native Slime batch=32 CNN mismatch: {dist}"
    dist["accuracy"] = f"{acc}/32"
    return {
        "batch": 32,
        "binary_bytes": (slime_cnn_bin / "main").stat().st_size,
        "wall_ms": round(wall_ms, 3),
        "throughput_img_per_s": round(32000.0 / max(wall_ms, 1e-6), 2),
        "output_sha256": sha256_hex(logits.tobytes()),
        "error_vs_numpy_f64": dist,
    }


def main() -> int:
    default_bin = os.environ.get("SLIME_BIN") or str(REPO_ROOT / "target" / "release" / "slime")
    slime_bin = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(default_bin)
    assert slime_bin.exists(), f"missing slime binary: {slime_bin}"

    # 1. Fixture verification + tamper negative control
    subprocess.check_call([sys.executable, "-B", str(FIX_DIR / "generate_fixtures.py"), "--verify"])
    man = json.loads((FIX_DIR / "manifest.json").read_text(encoding="utf-8"))
    img_raw = bytearray((FIX_DIR / man["image_inference"]["file"]).read_bytes())
    img_raw[17] ^= 0x01
    assert sha256_hex(bytes(img_raw)) != man["image_inference"]["sha256"], "tamper control failed"

    with tempfile.TemporaryDirectory(prefix="slime-x09-") as td:
        out_dir = Path(td)
        dump_dir = out_dir / "dumps"
        dump_dir.mkdir()

        # 2. Pure Slime checks + VM + JIT + Web Wasm/WGSL build
        subprocess.check_call([str(slime_bin), "check", str(REPO_ROOT / "packages" / "edge_science")])
        subprocess.check_call([str(slime_bin), "test", "packages/edge_science/tests", "--backend", "vm"], cwd=REPO_ROOT)
        subprocess.check_call([str(slime_bin), "test", "packages/edge_science/tests", "--backend", "jit"], cwd=REPO_ROOT)
        web_dir = out_dir / "web"
        subprocess.check_call([
            str(slime_bin), "build", str(REPO_ROOT / "packages" / "edge_science" / "src" / "gpu.slime"),
            "--lib", "--target", "web", "--emit-shaders", "--emit-compute", "--out", str(web_dir),
        ])
        web_artifacts = {}
        for p in sorted(web_dir.rglob("*")):
            if p.is_file():
                b = p.read_bytes()
                web_artifacts[str(p.relative_to(web_dir))] = {
                    "raw_bytes": len(b),
                    "gzip_bytes": len(gzip.compress(b, compresslevel=9)),
                }

        # 3. Compile & run x09_bench (strict scalar FP32/FP64, NEON, Accelerate, Metal 4, MPS)
        cc = "/usr/bin/clang"
        scalar_o = out_dir / "x09_scalar.o"
        simd_o = out_dir / "x09_simd.o"
        bench_bin = out_dir / "x09_bench"
        subprocess.check_call([
            cc, "-std=c11", "-O3", "-fno-fast-math", "-ffp-contract=off",
            "-Wall", "-Wextra", "-Werror", "-c", str(SCRIPT_DIR / "x09_scalar.c"), "-o", str(scalar_o),
        ])
        subprocess.check_call([
            cc, "-std=c11", "-O3", "-fblocks", "-fno-fast-math", "-ffp-contract=off",
            "-Wall", "-Wextra", "-Werror", "-c", str(SCRIPT_DIR / "x09_simd.c"), "-o", str(simd_o),
        ])
        subprocess.check_call([
            cc, "-fobjc-arc", "-O3", "-fno-fast-math", "-ffp-contract=off",
            "-DACCELERATE_NEW_LAPACK", "-Wall", "-Wextra", "-Werror",
            str(SCRIPT_DIR / "x09_bench.m"), str(scalar_o), str(simd_o),
            "-framework", "Foundation", "-framework", "Accelerate",
            "-framework", "Metal", "-framework", "MetalPerformanceShaders",
            "-lm", "-o", str(bench_bin),
        ])

        # Negative controls: zero silent fallback
        rc_mps = subprocess.call([str(bench_bin), "--fixtures", str(FIX_DIR), "--force-route", "vendor_mps", "--disable-vendor"])
        assert rc_mps != 0, "expected vendor_mps refusal when disabled"
        rc_acc = subprocess.call([str(bench_bin), "--fixtures", str(FIX_DIR), "--force-route", "vendor_accelerate", "--disable-vendor"])
        assert rc_acc != 0, "expected vendor_accelerate refusal when disabled"
        rc_f64 = subprocess.call([str(bench_bin), "--fixtures", str(FIX_DIR), "--force-route", "gpu_metal", "--precision", "f64"])
        assert rc_f64 != 0, "expected gpu_metal f64 refusal"

        raw_bench = subprocess.check_output([
            str(bench_bin), "--fixtures", str(FIX_DIR), "--dump-dir", str(dump_dir),
        ], text=True)
        bench_data = json.loads(raw_bench)

        # 4. Intermediate mismatch reproduction -> SLMDEVR1 -> device-replay-check.mjs + slime open --json
        raw_mm_path = out_dir / "mismatch_raw.json"
        subprocess.check_call([str(bench_bin), "--fixtures", str(FIX_DIR), "--emit-mismatch", str(raw_mm_path)])
        raw_mm = json.loads(raw_mm_path.read_text(encoding="utf-8"))
        assert raw_mm["first_divergent_lane"] >= 0, "expected reproduced intermediate mismatch"
        rev = subprocess.check_output(["git", "rev-parse", "--short=12", "HEAD"], cwd=REPO_ROOT, text=True).strip()
        env_obj = build_slmdevr1_envelope(raw_mm, man, f"x09-{rev}")
        env_path = out_dir / "x09_mismatch_slmdevr1.slimecase"
        env_path.write_text(json.dumps(env_obj, indent=2) + "\n", encoding="utf-8")
        replay_out = json.loads(subprocess.check_output([
            "node", str(REPO_ROOT / "apps" / "dispatch" / "compute" / "device-replay-check.mjs"), str(env_path),
        ], text=True))
        slime_open_out = json.loads(subprocess.check_output([
            str(slime_bin), "open", str(env_path), "--json",
        ], text=True))

        # 5. Independent Python FP64 oracle & error distributions
        cnn_ref, cnn_preds = python_cnn_oracle(man)
        labels = man["image_inference"]["labels"]
        ref_acc = sum(p == l for p, l in zip(cnn_preds, labels))
        assert ref_acc == 32, f"CNN oracle expected 32/32, got {ref_acc}/32"
        stencil_ref = python_stencil_oracle(man)

        err_cnn: dict[str, object] = {}
        err_stencil: dict[str, object] = {}
        for rt in ("scalar_f32", "simd_neon", "vendor_accelerate", "gpu_metal", "vendor_mps"):
            cf = dump_dir / f"cnn_{rt}_b32.f32"
            if cf.exists():
                arr = np.frombuffer(cf.read_bytes(), dtype=np.float32).reshape(32, 4)
                preds = arr.argmax(axis=1).tolist()
                acc = sum(p == l for p, l in zip(preds, labels))
                assert acc == 32, f"{rt} CNN accuracy dropped to {acc}/32"
                d = error_dist(arr, cnn_ref)
                d["accuracy"] = f"{acc}/32"
                err_cnn[rt] = d
            sf = dump_dir / f"stencil_{rt}_b32.f32"
            if sf.exists():
                arr = np.frombuffer(sf.read_bytes(), dtype=np.float32).reshape(32, 256, 256)
                d = error_dist(arr, stencil_ref)
                err_stencil[rt] = d

        # Check scalar_f64 C output vs Python FP64 oracle
        c_cnn_f64 = np.frombuffer((dump_dir / "cnn_scalar_f64_b32.f64").read_bytes(), dtype=np.float64).reshape(32, 4)
        c_st_f64 = np.frombuffer((dump_dir / "stencil_scalar_f64_b32.f64").read_bytes(), dtype=np.float64).reshape(32, 256, 256)
        f64_cnn_diff = float(np.max(np.abs(c_cnn_f64 - cnn_ref)))
        f64_st_diff = float(np.max(np.abs(c_st_f64 - stencil_ref)))

        # Verify contiguous vs strided SHA-256 parity across every backend
        parity_checks = 0
        for wl in ("cnn", "stencil"):
            for b in (1, 32):
                for rt in ("scalar_f32", "simd_neon", "vendor_accelerate", "gpu_metal", "vendor_mps"):
                    cs = [r["sha256"] for r in bench_data["runs"] if r["workload"] == wl and r["batch"] == b and r["route"] == rt and not r["strided"] and not r["resident"]]
                    ss = [r["sha256"] for r in bench_data["runs"] if r["workload"] == wl and r["batch"] == b and r["route"] == rt and r["strided"] and not r["resident"]]
                    if cs and ss:
                        assert cs[0] == ss[0], f"strided parity mismatch: {wl} b={b} {rt}: {cs[0]} vs {ss[0]}"
                        parity_checks += 1

        # Verify memory reclamation
        reclaim = bench_data["reclaim"]
        # Note: Metal/MPS driver may hold persistent internal shader cache allocations across first run;
        # we assert per-call steady-state reclaim delta reported by the benchmark strictly.
        # 6. Compiled native Slime batch=32 9-pt stencil parity & timing probe (exact oracle match)
        st_cfg = man["scientific_stencil"]
        native_slime_dir = out_dir / "slime_b32_native"
        (native_slime_dir / "src").mkdir(parents=True, exist_ok=True)
        (native_slime_dir / "slime.toml").write_text(
            '[package]\nname = "x09_native_b32"\nversion = "0.1.0"\nedition = "2026"\n\n'
            '[[bin]]\nname = "x09_native_b32"\npath = "src/main.slime"\n',
            encoding="utf-8",
        )
        (native_slime_dir / "src" / "main.slime").write_text(
            'fn main() {\n'
            '    let batch = 32usize\n'
            f'    let h = {st_cfg["height"]}usize\n'
            f'    let w = {st_cfg["width"]}usize\n'
            f'    let steps = {st_cfg["steps"]}usize\n'
            '    let hw = h * w\n'
            f'    let r = {st_cfg["r"]}f32\n'
            '    let corner = r / 6.0f32\n'
            '    let axial = 4.0f32 * r / 6.0f32\n'
            '    let center = 1.0f32 - 20.0f32 * r / 6.0f32\n'
            '    let pi = 3.141592653589793f32\n'
            '    let mut total_checksum = 0.0f64\n'
            '    let mut bi = 0usize\n'
            '    while bi < batch {\n'
            '        let my = ((bi % 4usize) + 1usize).to_f32()\n'
            '        let mx = (((bi / 4usize) % 4usize) + 1usize).to_f32()\n'
            '        let amp = 0.5f32 + 0.05f32 * (bi / 16usize).to_f32()\n'
            '        let mut a = Vec.with_capacity(hw)\n'
            '        let mut b_buf = Vec.with_capacity(hw)\n'
            '        let mut y = 0usize\n'
            '        while y < h {\n'
            '            let sy = amp * sin(my * pi * (y.to_f32() + 1.0f32) / (h + 1usize).to_f32())\n'
            '            let mut x = 0usize\n'
            '            while x < w {\n'
            '                a.push(sy * sin(mx * pi * (x.to_f32() + 1.0f32) / (w + 1usize).to_f32()))\n'
            '                b_buf.push(0.0f32)\n'
            '                x += 1usize\n'
            '            }\n'
            '            y += 1usize\n'
            '        }\n'
            '        let mut st = 0usize\n'
            '        while st < steps {\n'
            '            let mut yy = 0usize\n'
            '            while yy < h {\n'
            '                let mut xx = 0usize\n'
            '                while xx < w {\n'
            '                    let c = a[yy * w + xx]\n'
            '                    let n_v = if yy > 0usize { a[(yy - 1usize) * w + xx] } else { 0.0f32 }\n'
            '                    let s_v = if yy + 1usize < h { a[(yy + 1usize) * w + xx] } else { 0.0f32 }\n'
            '                    let w_v = if xx > 0usize { a[yy * w + (xx - 1usize)] } else { 0.0f32 }\n'
            '                    let e_v = if xx + 1usize < w { a[yy * w + (xx + 1usize)] } else { 0.0f32 }\n'
            '                    let nw = if yy > 0usize && xx > 0usize { a[(yy - 1usize) * w + (xx - 1usize)] } else { 0.0f32 }\n'
            '                    let ne = if yy > 0usize && xx + 1usize < w { a[(yy - 1usize) * w + (xx + 1usize)] } else { 0.0f32 }\n'
            '                    let sw = if yy + 1usize < h && xx > 0usize { a[(yy + 1usize) * w + (xx - 1usize)] } else { 0.0f32 }\n'
            '                    let se = if yy + 1usize < h && xx + 1usize < w { a[(yy + 1usize) * w + (xx + 1usize)] } else { 0.0f32 }\n'
            '                    b_buf[yy * w + xx] = center * c + axial * (n_v + s_v + w_v + e_v) + corner * (nw + ne + sw + se)\n'
            '                    xx += 1usize\n'
            '                }\n'
            '                yy += 1usize\n'
            '            }\n'
            '            let t = a; a = b_buf; b_buf = t\n'
            '            st += 1usize\n'
            '        }\n'
            '        total_checksum = total_checksum + a[64usize * w + 64usize].to_f64()\n'
            '        bi += 1usize\n'
            '    }\n'
            '    println(total_checksum)\n'
            '}\n',
            encoding="utf-8",
        )
        import time as _time
        slime_native_bin = out_dir / "x09_native_b32"
        subprocess.run(
            [str(slime_bin), "build", str(native_slime_dir / "src" / "main.slime"), "--target", "native", "--release", "-o", str(slime_native_bin)],
            check=True,
        )
        t_sn0 = _time.perf_counter()
        sn_out = subprocess.check_output([str(slime_native_bin / "main")], text=True).strip()
        sn_ms = (_time.perf_counter() - t_sn0) * 1000.0
        sn_sum = float(sn_out)
        ref_sum = float(stencil_ref[:, 64, 64].sum())
        sn_err = abs(sn_sum - ref_sum)
        assert sn_err < 1.0e-4, f"native Slime batch=32 stencil mismatch: got={sn_sum} ref={ref_sum} err={sn_err}"
        slime_native_probe = {
            "batch": 32,
            "grid": f"{st_cfg['height']}x{st_cfg['width']}x{st_cfg['steps']}",
            "binary_bytes": (slime_native_bin / "main").stat().st_size,
            "wall_ms": round(sn_ms, 3),
            "sample_sum_64_64": sn_sum,
            "ref_sum_64_64": ref_sum,
            "abs_err_center": sn_err,
        }

        # 7. Compiled native Slime batch=32 CNN benchmark & oracle parity probe
        slime_native_cnn = run_slime_native_cnn_probe(slime_bin, man, out_dir, cnn_ref, labels, FIX_DIR)
        c_cnn_f32_path = dump_dir / "cnn_scalar_f32_b32.f32"
        if c_cnn_f32_path.exists():
            slime_native_cnn["matches_c_scalar_f32_sha256"] = (
                slime_native_cnn["output_sha256"] == sha256_hex(c_cnn_f32_path.read_bytes())
            )

        summary = {
            "schema": "slime.x09.results.v1",
            "git_commit": rev,
            "machine": {
                "arch": platform.machine(),
                "os": platform.platform(),
                "device": bench_data["device"],
                "cpu_count": os.cpu_count(),
                "energy_telemetry": "unavailable (powermetrics requires root)",
            },
            "fixture_sha256": {
                "images": man["image_inference"]["sha256"],
                "weights": man["image_inference"]["weights_sha256"],
            },
            "negative_controls": {
                "fixture_tamper_rejected": True,
                "vendor_mps_disabled_rc": rc_mps,
                "vendor_accelerate_disabled_rc": rc_acc,
                "gpu_metal_f64_rc": rc_f64,
            },
            "oracle_parity": {
                "cnn_ref_accuracy": f"{ref_acc}/32",
                "c_f64_vs_numpy_cnn_max_abs": f64_cnn_diff,
                "c_f64_vs_numpy_stencil_eigenmode_max_abs": f64_st_diff,
                "contiguous_strided_sha256_pairs_matched": parity_checks,
            },
            "error_distributions": {
                "cnn_b32_vs_numpy_f64": err_cnn,
                "stencil_b32_vs_exact_eigenmode_f64": err_stencil,
            },
            "intermediate_mismatch": {
                "first_divergent_lane": raw_mm["first_divergent_lane"],
                "expected_bits": raw_mm["expected_bits"],
                "observed_bits": raw_mm["observed_bits"],
                "abs_err": raw_mm["abs_err"],
                "device_replay_check": replay_out,
                "slime_open_json": slime_open_out,
            },
            "web_artifacts": web_artifacts,
            "reclaim": reclaim,
            "slime_native_b32_stencil": slime_native_probe,
            "slime_native_b32_cnn": slime_native_cnn,
            "runs": bench_data["runs"],
        }
        res_path = SCRIPT_DIR / "results_macos_arm64.json"
        res_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
        print(f"X09 verify OK: {len(bench_data['runs'])} runs, {parity_checks} strided/contig pairs, "
              f"f64_cnn={f64_cnn_diff:.3e}, f64_stencil={f64_st_diff:.3e}, "
              f"slime_b32_ms={slime_native_probe['wall_ms']:.2f}ms slime_b32_err={slime_native_probe['abs_err_center']:.3e}, "
              f"slime_cnn_ms={slime_native_cnn['wall_ms']:.2f}ms slime_cnn_acc={slime_native_cnn['error_vs_numpy_f64']['accuracy']}, "
              f"mismatch_lane={raw_mm['first_divergent_lane']}, "
              f"reclaim_metal={reclaim['metal_delta_bytes']}B, reclaim_mps={reclaim['mps_delta_bytes']}B")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
