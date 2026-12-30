#!/usr/bin/env python3
"""Reproducible V02 / A33 60-kernel benchmark runner.

Compiles:
  1. `bench/v02_kernels/kernels.slime` via `<slime> build --lib --target c --release`
  2. `bench/v02_kernels/kernels_rust.rs` with `rustc -C opt-level=3 -C overflow-checks=on`
  3. `bench/v02_kernels/kernels_rust.rs` with `rustc -C opt-level=3 -C overflow-checks=off`
Links all three into one C11 harness with alternating paired AB/BA blocks,
verifies bit-identical i64 checksums across all 60 kernels on two seeds,
and prints honest A33 pass/miss metrics.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

KERNELS = [
    ("k01_planets_nbody", "scalar", 200_000),
    ("k02_planets_soa", "scalar", 1_000_000),
    ("k03_particle_step", "scalar", 1_000_000),
    ("k04_particle_bounce", "scalar", 1_000_000),
    ("k05_particle_drag", "scalar", 1_000_000),
    ("k06_spring_hooke", "scalar", 2_000_000),
    ("k07_verlet_step", "scalar", 2_000_000),
    ("k08_kepler_iter", "scalar", 1_000_000),
    ("k09_gravity_pot", "scalar", 500_000),
    ("k10_momentum_sum", "scalar", 1_000_000),
    ("k11_sum_u64_checked", "scalar", 5_000_000),
    ("k12_sum_step3_u64", "scalar", 5_000_000),
    ("k13_affine_loop_u64", "scalar", 5_000_000),
    ("k14_tri_sum_u64", "scalar", 5_000_000),
    ("k15_collatz_steps", "scalar", 10_000),
    ("k16_gcd_euclid", "scalar", 50_000),
    ("k17_fib_checked_u64", "scalar", 100_000),
    ("k18_prefix_acc_u64", "scalar", 5_000_000),
    ("k19_stride_sum_u64", "scalar", 5_000_000),
    ("k20_countdown_u64", "scalar", 5_000_000),
    ("k21_saxpy_f32", "slice", 262_144),
    ("k22_dot_f32", "slice", 262_144),
    ("k23_axpby_f32", "slice", 262_144),
    ("k24_vscale_add_f32", "slice", 262_144),
    ("k25_lerp_buf_f32", "slice", 262_144),
    ("k26_clamp_buf_f32", "slice", 262_144),
    ("k27_absdiff_sum_f32", "slice", 262_144),
    ("k28_stencil3_f32", "slice", 262_144),
    ("k29_fma_chain_f32", "slice", 262_144),
    ("k30_norm_sq_f32", "slice", 262_144),
    ("k31_inv_pure_mul", "scalar", 5_000_000),
    ("k32_diamond_clamp_i32", "scalar", 1_000_000),
    ("k33_leaky_relu_i32", "scalar", 1_000_000),
    ("k34_smooth_poly_f32", "scalar", 1_000_000),
    ("k35_branch_weight_i64", "scalar", 2_000_000),
    ("k36_piecewise_tax_i64", "scalar", 1_000_000),
    ("k37_color_tonemap_f32", "scalar", 1_000_000),
    ("k38_saturating_mix_u32", "scalar", 2_000_000),
    ("k39_hash_round_u64", "scalar", 2_000_000),
    ("k40_poly_horner_f64", "scalar", 1_000_000),
    ("k41_onepole_lp_f32", "scalar", 1_000_000),
    ("k42_biquad_f32", "scalar", 1_000_000),
    ("k43_softclip_f32", "scalar", 1_000_000),
    ("k44_gain_ramp_f32", "scalar", 1_000_000),
    ("k45_pan_mix_f32", "scalar", 1_000_000),
    ("k46_rms_f32", "scalar", 1_000_000),
    ("k47_zero_cross_i32", "scalar", 1_000_000),
    ("k48_env_follow_f32", "scalar", 1_000_000),
    ("k49_waveshape_f32", "scalar", 1_000_000),
    ("k50_dc_block_f32", "scalar", 1_000_000),
    ("k51_fnv1a_u64", "scalar", 2_000_000),
    ("k52_xorshift_sum_u32", "scalar", 2_000_000),
    ("k53_bitmix_u64", "scalar", 1_000_000),
    ("k54_crc_step_u32", "scalar", 500_000),
    ("k55_lcg_checksum_u64", "scalar", 2_000_000),
    ("k56_bit_interleave_u32", "scalar", 2_000_000),
    ("k57_count_gt_i32", "scalar", 1_000_000),
    ("k58_find_max_i64", "scalar", 1_000_000),
    ("k59_private_padded_sum_i64", "scalar", 2_000_000),
    ("k60_private_record_step_u64", "scalar", 2_000_000),
]

HARNESS_HEADER = r"""
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

typedef struct { float *ptr; uint64_t len; } SliceF32Mut;
typedef struct { const float *ptr; uint64_t len; } SliceF32;

typedef int64_t (*ScalarFn)(uint64_t, uint64_t);
typedef int64_t (*SliceFn)(SliceF32Mut, SliceF32, SliceF32);

void __slime_trap(int32_t code) {
    fprintf(stderr, "SLIME_TRAP=%d\n", code);
    exit(20 + code);
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static volatile int64_t g_sink = 0;

static void fill_bufs(float *a, float *b, uint64_t n, uint64_t seed) {
    uint32_t s = (uint32_t)(seed ^ 0x9e3779b9U);
    if (!s) s = 1;
    for (uint64_t i = 0; i < n; i++) {
        s ^= s << 13; s ^= s >> 17; s ^= s << 5;
        a[i] = ((float)(s & 65535U) / 65536.0f) * 4.0f - 2.0f;
        s ^= s << 13; s ^= s >> 17; s ^= s << 5;
        b[i] = ((float)(s & 65535U) / 65536.0f) * 4.0f - 2.0f;
    }
}
"""


def run(cmd: list[str], cwd: Path | None = None) -> str:
    res = subprocess.run(cmd, cwd=cwd, text=True, capture_output=True)
    if res.returncode != 0:
        raise RuntimeError(f"command failed ({res.returncode}): {' '.join(cmd)}\n{res.stderr}\n{res.stdout}")
    return res.stdout


def build_harness_c(rounds: int, warmup: int) -> str:
    decls = []
    body = []
    for name, kind, default_n in KERNELS:
        if kind == "scalar":
            for pref in ("s_", "ro_", "rr_"):
                decls.append(f"extern int64_t {pref}{name}(uint64_t, uint64_t);")
        else:
            for pref in ("s_", "ro_", "rr_"):
                decls.append(f"extern int64_t {pref}{name}(SliceF32Mut, SliceF32, SliceF32);")

    body.append(f"""
int main(void) {{
    const uint64_t ROUNDS = {rounds};
    const uint64_t WARMUP = {warmup};
    const uint64_t MAX_SLICE = 262144;
    float *out_s = malloc(MAX_SLICE * sizeof(float));
    float *out_ro = malloc(MAX_SLICE * sizeof(float));
    float *out_rr = malloc(MAX_SLICE * sizeof(float));
    float *buf_a = malloc(MAX_SLICE * sizeof(float));
    float *buf_b = malloc(MAX_SLICE * sizeof(float));
    if (!out_s || !out_ro || !out_rr || !buf_a || !buf_b) return 2;
    uint64_t *ts_s = malloc(ROUNDS * sizeof(uint64_t));
    uint64_t *ts_ro = malloc(ROUNDS * sizeof(uint64_t));
    uint64_t *ts_rr = malloc(ROUNDS * sizeof(uint64_t));
    if (!ts_s || !ts_ro || !ts_rr) return 2;
    printf("[\\n");
""")
    for idx, (name, kind, default_n) in enumerate(KERNELS):
        comma = "," if idx + 1 < len(KERNELS) else ""
        if kind == "scalar":
            body.append(f"""
    {{
        uint64_t n = {default_n}ULL;
        int64_t c1_s = s_{name}(n, 17ULL);
        int64_t c1_ro = ro_{name}(n, 17ULL);
        int64_t c1_rr = rr_{name}(n, 17ULL);
        int64_t c2_s = s_{name}(n, 101ULL);
        int64_t c2_ro = ro_{name}(n, 101ULL);
        int64_t c2_rr = rr_{name}(n, 101ULL);
        if (c1_s != c1_ro || c1_s != c1_rr || c2_s != c2_ro || c2_s != c2_rr) {{
            fprintf(stderr, "CHECKSUM MISMATCH %s: s=%lld ro=%lld rr=%lld (s2=%lld ro2=%lld rr2=%lld)\\n",
                    "{name}", (long long)c1_s, (long long)c1_ro, (long long)c1_rr,
                    (long long)c2_s, (long long)c2_ro, (long long)c2_rr);
            return 3;
        }}
        for (uint64_t w = 0; w < WARMUP; w++) {{
            g_sink ^= s_{name}(n, 17ULL + w);
            g_sink ^= ro_{name}(n, 17ULL + w);
            g_sink ^= rr_{name}(n, 17ULL + w);
        }}
        for (uint64_t r = 0; r < ROUNDS; r++) {{
            uint64_t t0, t1, seed = 17ULL + (r & 3ULL);
            if ((r % 3) == 0) {{
                t0 = now_ns(); g_sink ^= s_{name}(n, seed); t1 = now_ns(); ts_s[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= ro_{name}(n, seed); t1 = now_ns(); ts_ro[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= rr_{name}(n, seed); t1 = now_ns(); ts_rr[r] = t1 - t0;
            }} else if ((r % 3) == 1) {{
                t0 = now_ns(); g_sink ^= ro_{name}(n, seed); t1 = now_ns(); ts_ro[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= rr_{name}(n, seed); t1 = now_ns(); ts_rr[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= s_{name}(n, seed); t1 = now_ns(); ts_s[r] = t1 - t0;
            }} else {{
                t0 = now_ns(); g_sink ^= rr_{name}(n, seed); t1 = now_ns(); ts_rr[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= s_{name}(n, seed); t1 = now_ns(); ts_s[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= ro_{name}(n, seed); t1 = now_ns(); ts_ro[r] = t1 - t0;
            }}
        }}
        qsort(ts_s, ROUNDS, sizeof(uint64_t), cmp_u64);
        qsort(ts_ro, ROUNDS, sizeof(uint64_t), cmp_u64);
        qsort(ts_rr, ROUNDS, sizeof(uint64_t), cmp_u64);
        printf("  {{\\"name\\":\\"{name}\\",\\"kind\\":\\"scalar\\",\\"n\\":%llu,\\"checksum\\":%lld,\\"slime_ns\\":%llu,\\"rust_ovf_ns\\":%llu,\\"rust_rel_ns\\":%llu}}{comma}\\n",
               (unsigned long long)n, (long long)c1_s,
               (unsigned long long)ts_s[ROUNDS / 2],
               (unsigned long long)ts_ro[ROUNDS / 2],
               (unsigned long long)ts_rr[ROUNDS / 2]);
    }}
""")
        else:
            body.append(f"""
    {{
        uint64_t n = {default_n}ULL;
        fill_bufs(buf_a, buf_b, n, 17ULL);
        SliceF32 sa = {{ buf_a, n }}, sb = {{ buf_b, n }};
        SliceF32Mut os = {{ out_s, n }}, oro = {{ out_ro, n }}, orr = {{ out_rr, n }};
        int64_t c1_s = s_{name}(os, sa, sb);
        int64_t c1_ro = ro_{name}(oro, sa, sb);
        int64_t c1_rr = rr_{name}(orr, sa, sb);
        fill_bufs(buf_a, buf_b, n, 101ULL);
        int64_t c2_s = s_{name}(os, sa, sb);
        int64_t c2_ro = ro_{name}(oro, sa, sb);
        int64_t c2_rr = rr_{name}(orr, sa, sb);
        if (c1_s != c1_ro || c1_s != c1_rr || c2_s != c2_ro || c2_s != c2_rr) {{
            fprintf(stderr, "CHECKSUM MISMATCH %s: s=%lld ro=%lld rr=%lld\\n",
                    "{name}", (long long)c1_s, (long long)c1_ro, (long long)c1_rr);
            return 3;
        }}
        fill_bufs(buf_a, buf_b, n, 17ULL);
        for (uint64_t w = 0; w < WARMUP; w++) {{
            g_sink ^= s_{name}(os, sa, sb);
            g_sink ^= ro_{name}(oro, sa, sb);
            g_sink ^= rr_{name}(orr, sa, sb);
        }}
        for (uint64_t r = 0; r < ROUNDS; r++) {{
            uint64_t t0, t1;
            if ((r % 3) == 0) {{
                t0 = now_ns(); g_sink ^= s_{name}(os, sa, sb); t1 = now_ns(); ts_s[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= ro_{name}(oro, sa, sb); t1 = now_ns(); ts_ro[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= rr_{name}(orr, sa, sb); t1 = now_ns(); ts_rr[r] = t1 - t0;
            }} else if ((r % 3) == 1) {{
                t0 = now_ns(); g_sink ^= ro_{name}(oro, sa, sb); t1 = now_ns(); ts_ro[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= rr_{name}(orr, sa, sb); t1 = now_ns(); ts_rr[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= s_{name}(os, sa, sb); t1 = now_ns(); ts_s[r] = t1 - t0;
            }} else {{
                t0 = now_ns(); g_sink ^= rr_{name}(orr, sa, sb); t1 = now_ns(); ts_rr[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= s_{name}(os, sa, sb); t1 = now_ns(); ts_s[r] = t1 - t0;
                t0 = now_ns(); g_sink ^= ro_{name}(oro, sa, sb); t1 = now_ns(); ts_ro[r] = t1 - t0;
            }}
        }}
        qsort(ts_s, ROUNDS, sizeof(uint64_t), cmp_u64);
        qsort(ts_ro, ROUNDS, sizeof(uint64_t), cmp_u64);
        qsort(ts_rr, ROUNDS, sizeof(uint64_t), cmp_u64);
        printf("  {{\\"name\\":\\"{name}\\",\\"kind\\":\\"slice\\",\\"n\\":%llu,\\"checksum\\":%lld,\\"slime_ns\\":%llu,\\"rust_ovf_ns\\":%llu,\\"rust_rel_ns\\":%llu}}{comma}\\n",
               (unsigned long long)n, (long long)c1_s,
               (unsigned long long)ts_s[ROUNDS / 2],
               (unsigned long long)ts_ro[ROUNDS / 2],
               (unsigned long long)ts_rr[ROUNDS / 2]);
    }}
""")
    body.append("    printf(\"]\\n\");\n    return g_sink == 0x7fffffffffffffffLL;\n}\n")
    return HARNESS_HEADER + "\n".join(decls) + "\n" + "".join(body)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=True, help="Path to built slime CLI binary")
    ap.add_argument("--target-cpu", default="x86-64-v3" if platform.machine() == "x86_64" else "apple-m1")
    ap.add_argument("--rounds", type=int, default=15)
    ap.add_argument("--warmup", type=int, default=3)
    ap.add_argument("--out-json", default="")
    args = ap.parse_args()

    here = Path(__file__).resolve().parent
    slime_src = here / "kernels.slime"
    rust_src = here / "kernels_rust.rs"

    with tempfile.TemporaryDirectory(prefix="v02_k60_") as tmp:
        td = Path(tmp)
        slime_out = td / "slime_lib"
        slime_out.mkdir()
        run([
            args.slime, "build", str(slime_src),
            "--lib", "--target", "c", "--target-cpu", args.target_cpu,
            "--release", "--out", str(slime_out),
        ])
        archives = sorted(slime_out.glob("*.a"))
        if not archives:
            raise RuntimeError(f"no .a emitted in {slime_out}: {list(slime_out.iterdir())}")
        slime_lib = archives[0]

        rust_ovf_src = td / "rust_ovf.rs"
        rust_rel_src = td / "rust_rel.rs"
        raw_rs = rust_src.read_text()
        rust_ovf_src.write_text(raw_rs.replace("PREFIX_", "ro_"))
        rust_rel_src.write_text(raw_rs.replace("PREFIX_", "rr_"))
        rust_ovf_a = td / "librust_ovf.a"
        rust_rel_a = td / "librust_rel.a"
        run([
            "rustc", "--edition=2021", "--crate-type=staticlib",
            "-C", "opt-level=3", "-C", "overflow-checks=on",
            "-C", f"target-cpu={args.target_cpu}",
            str(rust_ovf_src), "-o", str(rust_ovf_a),
        ])
        run([
            "rustc", "--edition=2021", "--crate-type=staticlib",
            "-C", "opt-level=3", "-C", "overflow-checks=off",
            "-C", f"target-cpu={args.target_cpu}",
            str(rust_rel_src), "-o", str(rust_rel_a),
        ])

        harness_c = td / "harness.c"
        harness_c.write_text(build_harness_c(args.rounds, args.warmup))
        exe = td / "bench60"
        cc = shutil.which("clang") or "cc"
        run([
            cc, "-O2", "-std=c11", str(harness_c),
            str(slime_lib), str(rust_ovf_a), str(rust_rel_a),
            "-lm", "-lpthread", "-ldl", "-o", str(exe),
        ])

        rows = json.loads(run([str(exe)]))

    behind_ovf = []
    ahead_10 = []
    behind_rel = []
    sub_tick = []
    for r in rows:
        if r["slime_ns"] == 0 or r["rust_ovf_ns"] == 0 or r["rust_rel_ns"] == 0:
            r["vs_rust_ovf"] = None
            r["vs_rust_rel"] = None
            sub_tick.append(r["name"])
            continue
        ovf_ratio = r["slime_ns"] / r["rust_ovf_ns"]
        rel_ratio = r["slime_ns"] / r["rust_rel_ns"]
        r["vs_rust_ovf"] = round(ovf_ratio, 4)
        r["vs_rust_rel"] = round(rel_ratio, 4)
        if ovf_ratio > 1.02:
            behind_ovf.append((r["name"], ovf_ratio))
        if ovf_ratio <= 0.90:
            ahead_10.append((r["name"], ovf_ratio))
        if rel_ratio > 1.05:
            behind_rel.append((r["name"], rel_ratio))

    summary = {
        "target_cpu": args.target_cpu,
        "rounds": args.rounds,
        "warmup": args.warmup,
        "total_kernels": len(rows),
        "measured_kernels": len(rows) - len(sub_tick),
        "sub_tick_unresolved": len(sub_tick),
        "behind_ovf_gt_2pct": len(behind_ovf),
        "ahead_ovf_ge_10pct": len(ahead_10),
        "behind_rel_gt_5pct": len(behind_rel),
        "rows": rows,
    }
    if args.out_json:
        Path(args.out_json).write_text(json.dumps(summary, indent=2) + "\n")

    print(
        f"V02_60_KERNELS total={len(rows)} measured={len(rows)-len(sub_tick)} "
        f"sub_tick={len(sub_tick)} behind_ovf>2%={len(behind_ovf)} "
        f"ahead_ovf>=10%={len(ahead_10)} behind_rel>5%={len(behind_rel)}"
    )
    print("| Kernel | Slime (ns) | Rust ovf-on (ns) | Slime/Ovf | Rust rel (ns) | Slime/Rel |")
    print("| --- | ---: | ---: | ---: | ---: | ---: |")
    for r in rows:
        ovf_s = f"{r['vs_rust_ovf']:.3f}x" if r["vs_rust_ovf"] is not None else "n/a (<1us)"
        rel_s = f"{r['vs_rust_rel']:.3f}x" if r["vs_rust_rel"] is not None else "n/a (<1us)"
        print(f"| `{r['name']}` | {r['slime_ns']} | {r['rust_ovf_ns']} | {ovf_s} | {r['rust_rel_ns']} | {rel_s} |")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
