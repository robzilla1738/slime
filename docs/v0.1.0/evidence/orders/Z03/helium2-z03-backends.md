# Z03: Self-Hosted LLVM 23 IR & GPU Shader Backends (`helium2-z03-backends`)

- **Branch:** `v0.1.0/fix/helium2-z03-backends`
- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Files owned & changed:**
  - `compiler/src/backend_llvm.slime` (new)
  - `compiler/src/backend_gpu.slime` (new)
  - `compiler/src/main.slime` (minimal dispatch hooks: `mod backend_llvm`, `mod backend_gpu`, `emit-llvm`, `--backend llvm`, `--emit-shaders`)
  - `compiler/tests/helium2_z03_llvm_gpu.py` (new)
  - `docs/v0.1.0/evidence/orders/Z03/helium2-z03-backends.md` (new)
- **Zero edits** to `crates/`, `runtime/`, `std/`, `packages/`, or any Z03 core/IDE files (`ast`, `parser`, `check`, `borrow`, `mir`, `backend_c`, `backend_vm`, `backend_wasm`, `slime_selfhost_rt.c`).
- **Environment:** macOS 27.3.1 (Build 26C91, arm64), Apple M5 Max, Homebrew LLVM/Clang 23.1.8, Apple Metal 32023.928 (`metalfe-32023.928.1`), Node v26.15.1, Python 3.15.3.

## Deliverables Implemented

### 1. Standalone Pure-Slime LLVM 23 IR Backend (`compiler/src/backend_llvm.slime`)
- Invoked via `slimec emit-llvm [-o <out.ll>] <file>`, `slimec build --backend llvm -o <out> <file>`, `slimec run --backend llvm <file>`, and `slimec test --backend llvm -o <bin> <file>`.
- Lowers verified `MirModule` directly to textual LLVM 23 IR using opaque `ptr` types and zero Rust runtime dependency.
- Every `build`/`run`/`test --backend llvm` gates emitted `.ll` through `opt -passes=verify -disable-output` before compiling with `clang -O2 <file>.ll -lm -o <out>`.
- Uses LLVM checked arithmetic intrinsics (`llvm.sadd/uadd/ssub/usub/smul/umul.with.overflow.{i8,i16,i32,i64}`), checked negation, checked div/rem, checked shifts, and bounds-checked array/Vec/slice indexing & slicing.
- Runtime trap helper `@__slime_trap(i32 %code, ptr %msg, i64 %len)` writes `slime trap [<code>]: <msg>\n` to stderr via POSIX fd 2 and exits with exact `SLIME_TRAP` codes (`1=OVERFLOW`, `2=DIV_ZERO`, `3=BOUNDS`, `5=PANIC`, `6=ASSERT`, `7=OOM`).
- Pure LLVM IR runtime helpers using only libc/POSIX `write`/`malloc`/`realloc`/`free`/`memcpy`/`memcmp`/`snprintf`/`strtod`/`strtof`/`strtoll`/`strtoull`/`strlen`/`exit` and libm: `f32`/`f64` shortest round-trip float printing, `i64::MIN` formatting, `u128` printing, `str`/`String` equality/ordering/growth, `Vec<T>` overflow-checked growth, structs (incl. nested structs, `mut` params, inherent methods), tagged enums (unit, tuple, and struct variants + `match`), `Option<T>`, `Result<T, E>`, tuples, fixed arrays, slices, and `Range<T>`.
- Test harness `@main(i32 %argc, ptr %argv)` matches `compiler/src/testing.slime` ordinal argv dispatch, supporting unit tests, `(forall ...)` property tests, `--filter`, `--seed`, `--fuzz-cases`, and `--json`.
- Fail-closed: unsupported types, calls, methods, rvalues, and `defer`/`errdefer` (`.Schedule`) return explicit errors rather than emitting stubs or silently skipping cleanup.

### 2. Standalone Pure-Slime GPU Shader Backend (`compiler/src/backend_gpu.slime`)
- Invoked via `slimec build --emit-shaders [-o <prefix>] <file>`.
- Scans `@cpu_gpu`, `@workgroup_size(X[, Y[, Z]])`, and parameter `@uniform` attributes from exact `lex_bytes` token streams (never fooled by comments or string literals containing `@cpu_gpu`).
- Validates purity (`E_GPU_EFFECT` on capabilities, `print`/`println`/`eprintln`/`panic`/`assert`), DAG non-recursion (`E_GPU_RECURSION`), `@copy` host-shareable struct rules, and positive workgroup dimensions before emitting outputs (never writes partial `.msl`/`.wgsl` on error).
- Computes exact `std430` and `std140` layouts (matching `docs/spec/03-gpu-and-shaders.md` Section 5, including `vec3` size 12 / align 16 verified via `alignas(16) packed_float3` and Metal `static_assert`).
- Emits deterministic `<prefix>.wgsl`, `<prefix>.msl` (with `#pragma clang fp contract(off)`), and `<prefix>.shaders.json` reflection manifest (`version`, `source`, `wgsl_file`, `msl_file`, `structs`, `entries`, `pointwise`, `bindings`, `metal_slot`, `can_step`, `output_stride`).
- Supports forward-declared structs, multiple `@cpu_gpu` kernels per file (sequential unique WGSL bindings, per-kernel MSL `[[buffer(0..)]]`), transitive pure helper functions, expression-position `if` (`select` / ternary), early `return`, `while`/`for`/`loop`, vector/matrix types, and on-demand exact helpers (`slime_round_f32` ties-away-from-zero, bit-level IEEE-754 `slime_div_rn`, and subnormal-safe `slime_normalize` wired in MSL).

## Verification Commands & Results

```sh
export PATH="/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export SLIME="<shared-seed>/slime"
export SLIMEC_CC="/opt/homebrew/opt/llvm@23/bin/clang"
export Z03_WORK=".z03_stage_verify"
bash compiler/tests/stage_bootstrap.sh
Z03_SLIMEC=".z03_stage_verify/s2/slimec" \
Z03_SLIMEC_S3=".z03_stage_verify/s3/slimec" \
SLIME_GPU_METAL="<shared-seed>/slime_gpu_metal" \
python3 -B compiler/tests/helium2_z03_llvm_gpu.py -v
Z03_SLIMEC=".z03_stage_verify/s2/slimec" \
Z03_SLIMEC_S3=".z03_stage_verify/s3/slimec" \
python3 -B compiler/tests/helium_wasm.py -v
```

### Bootstrap & A41 Determinism (`stage_bootstrap.sh`)
- `stage1_bytes=3,755,848` (`rust_build_sec=26.924`)
- `stage2_bytes == stage3_bytes`: `1,878,904` (vs base `64783de0` self-hosted `slimec` adding both full LLVM IR and GPU shader backends; `stage1_to_stage2_sec=12.605`, `stage2_to_stage3_sec=13.941`)
- `stage2.c == stage3.c`: `5,359,539` bytes, SHA-256 `0cf4b76bb64bc3e8910e531a61ee092b451a231c731af8b17bf47ebcdd4a174c`
- `stage2 == stage3`: `1,878,904` bytes, SHA-256 `0a65160cedf51d56e524e1c3602774b70770b36481219ad73ec7503658b7edd4`
- `stage2_self_check`: `{"modules":24,"diags":[]}`
- Negative controls: `20/20 PASS`
- Differential execution: `7/7 PASS`
- Generated differential corpus: `25/25 PASS` (`traps=3`)

### LLVM 23 IR & GPU Shader Suite (`helium2_z03_llvm_gpu.py` — `6/6 OK`, `28.332s`)
- `test_01_llvm_5way_parity`: **9/9 programs 5-way EXACT** (`slimec --backend llvm` == `slimec --backend c` == `slimec --backend vm` == `slimec --target wasm` == Rust `slime`), `stage2 emit-llvm == stage3 emit-llvm` SHA-256, `opt -passes=verify` PASS on every `.ll`.
- `test_02_llvm_rich_4way_parity`: **5/5 programs 4-way EXACT** (`floats_math`, `structs_methods_mut`, `enums_match` incl. unit/tuple/struct variants, `arrays_vec_string` incl. `Vec` growth past capacity 8, `tuples_opt_res`).
- `test_03_llvm_intrinsics_traps_and_harness`: confirmed `llvm.sadd/ssub/smul/uadd.with.overflow.i32` in emitted IR; **19/19 exact trap codes** (`1=OVERFLOW`, `2=DIV_ZERO`, `3=BOUNDS`, `5=PANIC`, `6=ASSERT`); `slimec test --backend llvm --json` (`2/2` passed incl. `(forall x: i32)`); `slimec run --backend llvm` (`42\n`); fail-closed checks on `E0301` type error and `defer/errdefer`.
- `test_04_llvm_generated_20_corpus`: **20/20 randomized programs 5-way EXACT** (`traps=6`).
- `test_05_gpu_emit_validate_and_live_metal`:
  - `examples/07_cpu_gpu.slime` (1 kernel), `packages/dispatch_score/src/lib.slime` (2 kernels, forward-declared `Query`), `packages/media/src/gpu.slime` (8 kernels, transitive helpers): all `.wgsl` & `.msl` byte-identical across `stage2 == stage3`, all `.msl` contain `#pragma clang fp contract(off)` and compile cleanly with `xcrun -sdk macosx metal -c`, all `.wgsl` pass structural/delimiter/binding/guard validation.
  - `V3Rec { pos: vec3, weight: f32 }` verified `size=16, align=16, offset(weight)=12` in manifest JSON and via Apple Metal `static_assert`.
  - **Live Apple M5 Max Metal 4 execution (`slime_gpu_metal` RPC):**
    - `advance` (`examples/07_cpu_gpu.slime`): `67/67` active particles EXACT + `61/61` sentinel tail lanes untouched (`0xdeadbeef`).
    - `score` (`packages/dispatch_score/src/lib.slime`): `5/5` active records EXACT + `59/59` sentinel tail lanes untouched (`0xcafebabe`).
    - `round_and_div` (`round` ties-away-from-zero + bit-level `div_rn`): `7/7` exact IEEE-754 f32 bits + `57/57` sentinel tail lanes untouched.
    - `ycbcr_bt601_to_rgba` (`packages/media/src/gpu.slime`): `2/2` BT.601 black/white pixels match within `1e-4` (alpha exact `1.0`) + `62/62` sentinel tail lanes untouched.
    - `safe_norm2` (subnormal-safe `slime_normalize`): `3/3` zero, normal `(3, 4)`, and subnormal `(1e-20, 0)` vectors match + `61/61` sentinel tail lanes untouched.
- `test_06_gpu_fail_closed_negatives`: **9/9 fail-closed** (no kernel, comment/string `@cpu_gpu`, `uses { Console }`, `println`, recursion, `f64`, `String`, non-`@copy` struct, `@workgroup_size(0)`) with no partial `.msl` emitted.

### Existing Regression (`helium_wasm.py` — `3/3 OK`, `3.576s`)
- `test_build_target_wasm_flag`, `test_parity_suite`, `test_traps_and_gating`: all PASS.

## Honest Open Items

- **WGSL external validator (`naga` / `tint`):** neither CLI is installed on this host, so WGSL validation used delimiter/binding/guard/manifest checks in `helium2_z03_llvm_gpu.py`. Running `naga`/`tint` (and browser WebGPU execution) remains open.
- **WGSL `normalize` helper dispatch:** `slime_normalize2/3/4` are emitted in WGSL when `normalize` appears, and MSL maps `normalize` directly to the overloaded `slime_normalize`; WGSL width-inferred call rewriting (`slime_normalize2/3/4`) remains open.
- **LLVM backend remaining features (all fail closed with explicit errors):** `defer`/`errdefer` cleanup stack (`.Schedule`), closures/indirect calls, `Map`/`Set`/`table`, `Fs`/`Process`/`Atomic*` runtime links (beyond libc/POSIX stdio), and `println` for aggregates.
- **Explicit `@gpu(compute)` / graphics stages:** `backend_gpu.slime` targets pointwise `@cpu_gpu` compute kernels; `@gpu(vertex|fragment|compute)` with `@workgroup_var`/textures/barriers remains open.
- **Cross-OS & CI:** verified on macOS arm64 (Apple M5 Max); Linux x86-64 / Windows verification remains open.
- **Self-hosted binary size:** adding both full backends grew `stage2` to `1,878,904` bytes; exact comparison against `64783de0` baseline `slimec` was not captured separately in this run.
- **`slimec run --backend llvm`:** leaves `.slimec_llvm_run` / `.slimec_llvm_run.ll` on disk when `-o` is omitted.
