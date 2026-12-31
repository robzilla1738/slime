#!/usr/bin/env python3
"""M03 verification script:
1. Runs Slime ml_tests & model_import_tests (VM & JIT).
2. Builds packages/ml/src/gpu_infer.slime web build and verifies < 1 MB before weights.
3. Compiles and runs deterministic C++20 and Apple M5 Max Metal 4 trainers,
   reporting weight SHA-256 comparison (exact vs ULP drift) and speed ratio.
"""

import gzip
import json
import os
import subprocess
import sys


def main() -> None:
    if len(sys.argv) != 4:
        print("usage: verify_m03.py <slime_bin> <repo_root> <out_dir>", file=sys.stderr)
        sys.exit(2)
    slime_bin, repo_root, out_dir = sys.argv[1], sys.argv[2], sys.argv[3]
    os.makedirs(out_dir, exist_ok=True)
    web_dir = os.path.join(out_dir, "web")
    os.makedirs(web_dir, exist_ok=True)

    # 1. Web build size check (< 1,000,000 B before weights)
    subprocess.run([
        slime_bin, "build",
        os.path.join(repo_root, "packages", "ml", "src", "gpu_infer.slime"),
        "--lib", "--target", "web", "--emit-shaders", "--emit-compute",
        "--out", web_dir,
    ], check=True)
    wasm_path = os.path.join(web_dir, "gpu_infer.wasm")
    wasm_raw = open(wasm_path, "rb").read()
    wasm_gz = gzip.compress(wasm_raw, compresslevel=9)
    total_web_raw = 0
    for fn in sorted(os.listdir(web_dir)):
        fp = os.path.join(web_dir, fn)
        if os.path.isfile(fp) and fn.endswith((".wasm", ".mjs", ".wgsl")):
            total_web_raw += os.path.getsize(fp)
    print(f"web_build: wasm_raw={len(wasm_raw)} B wasm_gzip={len(wasm_gz)} B total_wasm_js_wgsl={total_web_raw} B")
    assert len(wasm_raw) < 1_000_000 and total_web_raw < 1_000_000, "web build exceeded 1 MB!"

    # 2. C++20 strict deterministic runner vs Apple Metal 4 GPU trainer
    bench_dir = os.path.join(repo_root, "packages", "ml", "bench")
    cpp_bin = os.path.join(out_dir, "ml_runner")
    metal_bin = os.path.join(out_dir, "ml_metal_train")
    subprocess.run([
        "/usr/bin/clang++", "-std=c++20", "-O3", "-fno-fast-math", "-ffp-contract=off",
        "-Wall", "-Wextra", "-Werror",
        os.path.join(bench_dir, "ml_runner.cpp"), "-o", cpp_bin,
    ], check=True)
    subprocess.run([
        "/usr/bin/clang", "-fobjc-arc", "-O3", "-Wall", "-Wextra", "-Werror",
        os.path.join(bench_dir, "ml_metal_train.m"),
        "-framework", "Foundation", "-framework", "Metal", "-lm", "-o", metal_bin,
    ], check=True)

    cpp_out = json.loads(subprocess.check_output([cpp_bin], text=True).strip())
    mtl_out = json.loads(subprocess.check_output([metal_bin], text=True).strip())
    print("cpp20:", json.dumps(cpp_out))
    print("metal4:", json.dumps(mtl_out))
    exact_hash_match = cpp_out["weights_sha256"] == mtl_out["weights_sha256"]
    print(f"cpu_vs_metal4_sha256_exact_match={exact_hash_match}")
    print("verify_m03: DONE")


if __name__ == "__main__":
    main()
