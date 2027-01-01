# M03 · Train and run models in Slime

**Status:** submitted for independent review on `v0.1.0/work/M03-train-and-run-models-in-slime` (base `v0.1.0/integration` `e12ffc89`). [Brief](../../../work/M03.md) · [Scorecard](../../../SCORECARD.md) · [Owner list](../../../OWNER-LIST.md)

## Summary

Implemented two pure Slime (`edition = "2026"`, zero `unsafe`, zero implicit capabilities) packages:

- **`packages/ml/`** (depends only on `packages/tensor`):
  - `src/error.slime`: errors, `MlPrecision` (`ExactBits`, `StrictF32`, `WithinTol`), `ChipKind`, and tolerance-gated `select_chip_route` (enables Apple Neural Engine / Metal / external GPU only when available and within stated probe tolerance; fails closed on forced refusal).
  - `src/rng.slime`: deterministic SplitMix64 PRNG using explicit `wrapping_add` / `wrapping_mul`.
  - `src/hash.slime`: pure FIPS-180-4 SHA-256 (`sha256_bytes`, verified on `"abc"` vector) and exact IEEE-754 binary32 little-endian encoder (`f32_to_bits_exact`, `sha256_f32_le`).
  - `src/quant.slime`: symmetric per-row `QuantInt8` (absmax scale + direct `f64`-accumulated `matvec`) and GGUF-compatible 32-weight `QuantQ4Block` (4-bit packed nibbles + scale + direct `dot`), plus `measure_quant_error`.
  - `src/tokenizer.slime`: deterministic byte-level `BpeTokenizer` (`train`, `encode`, `decode` with exact UTF-8 byte round-trip, special tokens `<pad>/<bos>/<eos>/<unk>`, invalid token rejection).
  - `src/layers.slime`: shape-checked `Linear`, `Conv2d` (NCHW), `LayerNorm` (Welford), `Embedding`, and numerically stable `softmax_cross_entropy` with forward and reverse-mode backward passes.
  - `src/attention.slime`: shape-checked `MultiHeadAttention` (optional causal mask) with forward and backward passes.
  - `src/optim.slime`: deterministic `clip_grad_norm`, `SgdState`, and `AdamWState` (decoupled weight decay + bias correction).
  - `src/train.slime`: replayable end-to-end training loops (`train_image_cnn` — Conv2d -> ReLU -> GlobalAvgPool -> Linear on 4-class 6×6 images; `train_text_model` — Embedding -> Causal MHA -> Residual -> LayerNorm -> LM head on cyclic sequences), hashing final weights via `sha256_f32_le`.
  - `src/gpu_infer.slime`: `@cpu_gpu` pointwise/activation inference kernels (`ml_silu_scale`, `ml_gelu_affine`, `ml_rmsnorm_elem`, `ml_swiglu`) emitting 18 web/GPU artifacts (`gpu_infer.wasm` `7,780 B` raw / `5,076 B` gzip).
  - `tests/{slime.toml,ml_suite.slime}`: consumer test suite (7/7 pass on both VM and JIT; pure Slime with zero native inputs).
  - Standalone cross-chip harness (`docs/v0.1.0/evidence/orders/M03/bench/{ml_runner.cpp,ml_metal_train.m,verify_m03.py}`): moved outside `packages/ml/` in Round 2 so `packages/ml` remains 100% pure Slime zero-trust.
- **`packages/model_import/`**:
  - `src/safetensors.slime`: strict SafeTensors parser checking header size bounds, dtypes (`F64`/`F32`/`F16`/`BF16`/`I32`/`I8`/`U8`), checked shape byte counts, truncation, and pairwise non-overlapping `data_offsets`.
  - `src/gguf.slime`: strict GGUF v2/v3 parser validating magic, version, KV metadata skipping (all standard types), tensor descriptors, and 32-byte payload alignment.
  - `src/onnx_lite.slime`: minimal bounds-checked ONNX protobuf wire parser extracting IR version, graph name, node count, and initializer tensor descriptors.
  - `src/families.slime`: schema validators for three open model families — **Llama** (SafeTensors), **GPT-2** (GGUF v2/v3), and **ViT** (ONNX protobuf).
  - `tests/{slime.toml,import_suite.slime}`: consumer test suite with positive loads and corruption/overlap/truncation/shape-mismatch negative controls (3/3 pass on both VM and JIT).

Scope stays strictly inside `packages/ml`, `packages/model_import`, and `docs/v0.1.0/evidence/orders/M03`. Zero changes to `crates/`, `runtime/`, `Cargo.toml`, or `Cargo.lock`.

## Machine and toolchain

- Host: Apple M5 Max, 18 logical CPUs, 128 GiB unified RAM, built-in 40-core Apple GPU (Metal 4)
- OS: macOS 27.3.1 (Build 26C91, arm64)
- Toolchain: `rustc 1.100.1`, `cargo 1.100.1`, Apple Clang / Clang++ (`/usr/bin/clang`, `/usr/bin/clang++`), `Python 3.15.3`

## Exact commands

```sh
cargo build --locked --offline -p slime-cli
target/debug/slime check packages/ml
target/debug/slime check packages/model_import
target/debug/slime test packages/ml/tests --backend vm
target/debug/slime test packages/ml/tests --backend jit
target/debug/slime test packages/model_import/tests --backend vm
target/debug/slime test packages/model_import/tests --backend jit
python3 -B docs/v0.1.0/evidence/orders/M03/bench/verify_m03.py "$PWD/target/debug/slime" "$PWD" /tmp/slime-m03-out
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Results

### Failing-first catches during bring-up

- Slime's checked arithmetic immediately caught wrapping additions/multiplications in `ml/src/hash.slime` (SHA-256 mod `2^32`) and `ml/src/rng.slime` (SplitMix64 mod `2^64`) and rejected them with `IntegerOverflow`; fixed using explicit `wrapping_add` / `wrapping_mul`.

### Passing proofs

| Check | Result |
| --- | --- |
| `slime check packages/ml` | `ok: package ml (2 package(s) checked, 0 errors)` |
| `slime check packages/model_import` | `ok: package model_import (1 package(s) checked, 0 errors)` |
| `slime test packages/ml/tests --backend vm` | **7 passed; 0 failed** (`13,872.80 ms`) |
| `slime test packages/ml/tests --backend jit` | **7 passed; 0 failed** (`compile 3,003.10 ms, run 582.49 ms`) |
| `slime test packages/model_import/tests --backend vm` | **4 passed; 0 failed** (`80.72 ms`) |
| `slime test packages/model_import/tests --backend jit` | **4 passed; 0 failed** (`compile 1,801.80 ms, run 1.60 ms`) |
| Web build (`packages/ml/src/gpu_infer.slime --lib --target web --emit-shaders --emit-compute`) | **18 artifacts**; `gpu_infer.wasm` **`7,780 B` raw (`5,076 B` gzip)**; total `.wasm + .mjs + .wgsl` **`199,901 B`** (`< 1,000,000 B` budget before weights) |
| Central finite-difference gradient checks | Pass (`<= 1e-6`) across `Linear`, `Conv2d`, `LayerNorm`, causal `MultiHeadAttention`, and `softmax_cross_entropy` |
| `QuantInt8` / `QuantQ4Block` | Pass (`cosine > 0.999` / `> 0.99`, compression ratio `> 3.0×` / `> 7.0×`) |
| `BpeTokenizer` | Deterministic merges, compressed length, exact UTF-8 byte round-trip, invalid ID rejected |
| Replayable training (`train_image_cnn`, `train_text_model`) | Loss drops `> 4×`, `accuracy == 1.0`, identical 32-byte `weights_sha256` across repeat runs, distinct seed changes hash |
| AI chip gate (`select_chip_route`) | Selects ANE only within tolerance; `ExactBits` forces `tol = 0.0`; forced ANE/external GPU fails closed on out-of-tolerance or missing hardware |
| Model importers (3 families) | Valid Llama SafeTensors, GPT-2 GGUF v3, and ViT ONNX protobuf accepted; overlapping SafeTensors spans, bad GGUF magic, empty ONNX, and mismatched Llama hidden size rejected |

### Cross-chip training comparison (`train_image_cnn`, `seed=1337, steps=60, lr=0.08`, FP32)

| Runner | `loss0` | `lossN` | Time (ms) | `weights_sha256` |
| --- | ---: | ---: | ---: | --- |
| C++20 `-O3 -fno-fast-math -ffp-contract=off` (`ml_runner.cpp`) | `1.446976` | `0.002932` | `0.03432` (avg of 500) | `7fd70e3a4c37f76ba46997ed92f9310c0c307597c69975a6736367d48aac9412` |
| Apple M5 Max Metal 4 `MTLMathModeSafe` (`ml_metal_train.m`) | `1.446976` | `0.002932` | `13.15317` (1-thread GPU launch) | `fa822885b2ee838477f52fa59b031faf388f34552a38d78bd1d0d34841e02114` |

`loss0` and `lossN` agree to all 6 printed decimals (`1.446976 -> 0.002932`), while final FP32 `weights_sha256` differs (`exact_match = False`) because Apple Metal's native `exp`/`log`/`pow` approximations differ slightly from macOS `libm` even under `MTLMathModeSafe`.

## Honest open items & missed targets

1. **External hardware & money (`OWNER-LIST.md`):** Training on **two distinct makers of graphics chip** (e.g., NVIDIA + AMD) and associated training compute budget remain open. This run covers CPU (macOS ARM64) and one GPU maker (**Apple M5 Max Metal 4**).
2. **Exact bitwise cross-chip hash parity (CPU vs Metal 4 GPU):** `cpu_vs_metal4_sha256_exact_match=False` on raw Metal `exp`/`log`/`pow`; achieving identical final weight SHA-256 across CPU and two GPU makers requires routing GPU `exp`/`log`/`pow` through `M01`'s correctly-rounded software math kernels (not yet wired into `ml_metal_train.m`). Also note `packages/ml/src/train.slime` trains in `f64` and converts to `f32` only when hashing, while `ml_runner.cpp` and `ml_metal_train.m` train in `f32`.
3. **Speed within `1.5×` of the leading C++ runner:** Not yet achieved or benchmarked in release native Slime mode. On this tiny 60-parameter model, dev JIT ran the entire `ml_tests` suite (3 CNN runs + 2 text runs + checks) in `610 ms` vs `0.079 ms` per run in `-O3` C++20 `f32`; building a matched release native Slime executable and parallelized Metal kernels against a tuned C++ runner remains open.
4. **Full real-world model weight files & tokenizer/execution bridge:** `packages/model_import` validates synthesized binary files conforming to SafeTensors, GGUF v3, and ONNX protobuf wire specs (not downloaded multi-GB HuggingFace checkpoints); end-to-end forward inference directly on imported weights and real CoreML/ANE hardware execution probes remain follow-up work.
5. **Downstream scorecard gates:** `A01`, `A24`, and `A32` fleet-wide gates remain with their owning orders.

## Wave 1E Addendum — Conv2d Underflow Fix, Imported-Weight Inference & Exact Cross-Chip Parity

- **Fixed `Conv2d.backward` unsigned underflow (`packages/ml/src/layers.slime`):** guards `batch == 0 || h < kh || w_in < kw` *before* subtracting `h - kh` / `w_in - kw`, and checks `dw.len()` / `db.len()`. Regression added in `packages/ml/tests/ml_suite.slime` (`ml_tests` **7/7 VM & 7/7 JIT**).
- **End-to-end forward inference on imported weights (`packages/model_import/src/infer.slime`, exported from `src/lib.slime`):**
  - `decode_f16_le` (exact IEEE-754 binary16 -> binary32 rejecting Inf/NaN), `safetensors_load_f32`, `gguf_load_tensor_f32` (`F32`, `Q4_0`, `Q8_0`), `onnx_load_initializer_f32` (FLOAT `raw_data` field 9 and `float_data` field 4), and `imported_linear_relu_forward` (`f64` accumulation).
  - Verified in `packages/model_import/tests/import_suite.slime` (`model_import_tests` **5/5 VM `85.57 ms` & 5/5 JIT `run 2.64 ms`**).
- **Bitwise exact CPU vs Apple M5 Max Metal 4 cross-chip SHA-256 parity (`docs/v0.1.0/evidence/orders/M03/bench/{ml_runner.cpp,ml_metal_train.m}`):**
  - Replaced libm/MSL transcendental `exp`/`log`/`pow`/`sqrt` divergence with identical pure-`f32` software `soft_exp_f32`, `soft_log_f32`, `soft_pow_u32_f32`, and `soft_sqrt_f32` plus `#pragma clang fp contract(off)` in MSL and `MTLMathModeSafe` / `MTLMathFloatingPointFunctionsPrecise` (matching `-ffp-contract=off` in C++20).
  - `cpp20`: `loss0=1.446976, lossN=0.002932, acc=1.0000, avg_ms=0.05329, weights_sha256=db7b8fdcc4f4879a0e5a19be0dabae33135dc3cf035830a7ad535d9cea596b17`
  - `metal4`: `loss0=1.446976, lossN=0.002932, gpu_ms=16.13575, weights_sha256=db7b8fdcc4f4879a0e5a19be0dabae33135dc3cf035830a7ad535d9cea596b17` (**exact 32-byte match!**)
  - Web build: `gpu_infer.wasm` `8,057 B` raw / `5,117 B` gzip (`total_wasm_js_wgsl = 200,178 B < 1 MB`).

## Wave 2F Addendum — Live CoreML / ANE Probe on Apple M5 Max

- **Harness (outside `packages/ml` and `packages/model_import` so both remain 100% pure Slime):**
  - `docs/v0.1.0/evidence/orders/M03/bench/build_coreml_linear.py`: zero-dependency pure-Python CoreML `specVersion = 4` protobuf emitter (`NeuralNetwork`: `InnerProductLayerParams` field `140` -> `ActivationParams.ReLU` field `130`/`10`), producing `linear_relu_2x2.mlmodel` (`119 B`, `W=[[1,2],[-3,4]], b=[0.5,-3.0]`, matching `packages/model_import` `imported_linear_relu_forward`) and `linear_relu_256x256.mlmodel` (`263,279 B`).
  - `docs/v0.1.0/evidence/orders/M03/bench/coreml_ane_probe.m`: Objective-C `MLModel` runner compiled with `/usr/bin/clang -fobjc-arc -O3 -Wall -Wextra -Werror -framework Foundation -framework CoreML -lm`, loading `.mlmodelc` compiled by `xcrun coremlcompiler compile` under both `MLComputeUnitsAll` and `MLComputeUnitsCPUOnly` (`20` warmup + `200` timed predictions).
- **Exact commands:**
```sh
python3 -B docs/v0.1.0/evidence/orders/M03/bench/build_coreml_linear.py /tmp/slime-w2f-coreml
xcrun coremlcompiler compile /tmp/slime-w2f-coreml/linear_relu_2x2.mlmodel /tmp/slime-w2f-coreml
xcrun coremlcompiler compile /tmp/slime-w2f-coreml/linear_relu_256x256.mlmodel /tmp/slime-w2f-coreml
/usr/bin/clang -fobjc-arc -O3 -Wall -Wextra -Werror \
  docs/v0.1.0/evidence/orders/M03/bench/coreml_ane_probe.m \
  -framework Foundation -framework CoreML -lm -o /tmp/slime-w2f-coreml/coreml_ane_probe
/tmp/slime-w2f-coreml/coreml_ane_probe \
  /tmp/slime-w2f-coreml/linear_relu_2x2.mlmodelc \
  /tmp/slime-w2f-coreml/linear_relu_256x256.mlmodelc
```
- **Measured results (Apple M5 Max, macOS 27.3.1, Xcode `coremlcompiler`):**

| Model | Compute Units | Outputs / Reference | `max_abs_err` | Cold Load (ms) | Median (ms) |
| --- | --- | --- | ---: | ---: | ---: |
| `linear_relu_2x2` | `MLComputeUnitsAll` | `[4.5, 0]` vs Slime `[4.5, 0.0]` | `0` | `302.9600` | `0.00800` |
| `linear_relu_2x2` | `MLComputeUnitsCPUOnly` | `[4.5, 0]` vs Slime `[4.5, 0.0]` | `0` | `1.8290` | `0.00700` |
| `linear_relu_256x256` | `MLComputeUnitsAll` | vs FP64 reference | `0` | `165.7790` | `0.00800` |
| `linear_relu_256x256` | `MLComputeUnitsCPUOnly` | vs FP64 reference | `0` | `1.2260` | `0.01000` |

- **Honest disclosures:**
  - CoreML's public Objective-C API (`MLModel`) does not expose per-prediction physical execution-unit telemetry (ANE vs GPU vs CPU), so this probe records `"compute_units_requested":"MLComputeUnitsAll"` and `"physical_unit_telemetry":"not_exposed_by_public_coreml_api"`. The `~165–303 ms` cold load vs `~1.2–1.8 ms` `CPUOnly` load reflects accelerator compilation/planning overhead under `MLComputeUnitsAll`.
  - Both models use exact dyadic-rational weights and inputs (`k/32`, `m/16`), so exact `0` error vs FP64 is expected for these deterministic fixtures; arbitrary non-dyadic real weights will exhibit normal FP32/FP16 rounding error.
  - `packages/ml` and `packages/model_import` self-tests (`1/1` each) and consumer suites (`ml_tests` `7/7` VM & JIT, `model_import_tests` `5/5` VM & JIT) all pass after adding Q06 metadata and inline self-tests.
