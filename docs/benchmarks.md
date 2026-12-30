# Slime v0.2 — Verified Measurements, Benchmarks & Known Limitations

> **This is a record of v0.2.** The current compiler is 0.0.8, which is newer despite the lower number. Later measurements are in the [v0.6 report](v0.6-report.md) and the [0.0.8 Linux report](v0.0.8-linux-development.md), each for the machine and revision it names.

Every figure below comes directly from running the Slime v0.2 toolchain, `bench/run_benchmarks.mjs`, `tools/measure_native_ladder.sh`, and `./tools/ci.sh` (**10/10 gates passed**) on Linux `6.18.65` x86-64 (`INTEL(R) XEON(R) PLATINUM 8581C CPU @ 2.10GHz`, 4 cores, `rustc 1.100.0`, `clang`/`lld`/`wasm-ld 18.1.3`, `binaryen wasm-opt 108`, `node v22.23.5`, `python3 3.12.16`). For the full Ticket 12 engineering report and §11 trusted-boundary catalogue, see [v0.2-report.md](v0.2-report.md).

---

## 1. Delivered Artifacts (Decimal Bytes, `1 MB = 1,000,000 B`)

Measured via `/tmp/slime_v02_measurements/` (`gzip -9 -c` for gzip column; internal `slime size` uses pure-Rust deflate within ~18 B):

| Project / Artifact | Target | Raw Bytes | Gzip-9 Bytes | Notes |
| :--- | :--- | ---: | ---: | :--- |
| `energy_lib.wasm` (compute kernel) | Web `-Oz` | 154 B | 153 B | Zero libc |
| `calc_e2e.wasm` (structs, enums, `Result`, loops) | Web `-Oz` | 574 B | 403 B | Zero libc |
| `particles_e2e.wasm` (SoA `table<T>` + `retain_mut`) | Web `-Oz` | 1,149 B | — | Zero libc |
| `packages/order_policy` (`order_policy.wasm`) | Web `--lib --release` | 1,174 B | 709 B | `.d.ts` 2,179 B, `.mjs` 4,768 B, `.slime.iface.json` 3,983 B |
| `packages/order_policy` (`liborder_policy.a` / `.h`) | C `--lib --release` | 3,832 B / 4,065 B | 1,368 B / 1,160 B | `.text` 1,071 B; `liborder_policy.o` 3,352 B |
| `apps/slime_importer` (`slime_importer`) | Native `--release` | 16,752 B (14,520 B stripped) | — | `.text` 1,315 B; `libm`/`libc` only |
| `examples/05_web_physics_lib.slime` | Web `--lib` | 1,749 B | 971 B | `.d.ts` 2,696 B, `.mjs` 11,287 B |
| `apps/slime_synth/main.slime` (`main.wasm` / `main.html`) | Web `--release` | 1,807 B / 39,476 B | 1,072 B / 12,579 B | `wgsl` 1,639 B, `manifest` 637 B |
| `apps/slime_synth/main.slime` (`main`) | Native `--release` | 16,464 B | 4,129 B | `libm`/`libc` only |
| `apps/slime_physics_widget/lib.slime` (`lib.wasm`) | Web `--lib --release` | 3,056 B | 1,567 B | `.d.ts` 3,051 B, `.mjs` 13,694 B |
| `apps/slime_physics_widget/lib.slime` (`liblib.a` / `.h`) | C `--lib --release` | 5,662 B / 10,452 B | 2,278 B / 1,997 B | `.text` 2,525 B; `liblib.o` 5,240 B |
| `apps/slime_asteroids/main.slime` (`main.wasm`) | Web `--release` | 10,702 B | 5,215 B | `slime_app_step` 3,575 B, `slime_app_init` 2,325 B, `func[14]` 1,545 B, `unassigned` 12 B |
| `apps/slime_asteroids/main.slime` (`main.html`) | Web `--release` | **52,819 B** | **18,402 B** | 0 dev/tape/scrub/HUD code (**18.9× under 1,000,000 B**) |
| `apps/slime_asteroids/main.slime` (`main.html`) | Web `--dev` | 64,600 B | 22,381 B | Includes HUD/dock/scrubber (**+11,781 B raw / +3,979 B gz**) |
| `apps/slime_asteroids/main.slime` (`main` stripped) | Native X11 `--window --release` | **31,160 B** | **14,164 B** | `text` 22,952 B, `data` 880 B, `bss` 8,568 B; 0 private libs (`libX11`, `libm`, `libc`) |

Runtime footprints:
- `runtime/slime-rt-web/slime_app_release.mjs`: **11,170 B** raw / **3,991 B** gzip.
- `runtime/slime-rt-web/slime_app.mjs` (dev shell): **17,117 B** raw / **5,907 B** gzip.
- `runtime/slime-rt-c/slime_rt.c` (`-DSLIME_FREESTANDING`): **574–672 B** `.text`, **0 B** `.data`, **8 B** `.bss`.
- `runtime/slime-rt-native/slime_native_host.c`: **6,564 B** `.text`, **0 B** `.data`, **0 B** `.bss`.
- Live X11 4-step ladder (`tools/measure_native_ladder.sh`, stripped): `01_startup` **14,360 B** → `02_window` **14,720 B** → `03_triangle` **18,808 B** → `04_table_text` **22,912 B**.

---

## 2. Matched Optimized Rust vs. Slime (`bench/results.json`)

Compiled with matched checked overflow (`slime build --lib --target c` LLVM 18 `-O3` vs `rustc -C opt-level=3 -C overflow-checks=on`), dual-seed checksum verification before timing, and **2 warm-ups + 16 interleaved ABBA independent process trials**:

| Workload | Slime `p50` (`p95`) | Rust `p50` (`p95`) | Ratio (Slime/Rust) |
| :--- | ---: | ---: | ---: |
| `particles_100k_40ticks` vs Rust AoS | **8.200 ms** (`8.568 ms`) | 12.059 ms (`12.347 ms`) | **`0.680×` (Slime 32.0% faster)** |
| `particles_100k_40ticks` vs Rust SoA | 8.200 ms (`8.568 ms`) | **6.889 ms** (`7.155 ms`) | **`1.190×` (loss: +19.0%)** |
| `retain_filter_50k` vs Rust AoS / SoA | 1.373 ms (`1.541 ms`) | **0.944 ms** / **1.010 ms** | **`1.455×` / `1.359×` (loss)** |
| `dsp_48khz_128f_200blk` (`@no_alloc`) | **0.317 ms** (`0.349 ms`) | **0.313 ms** (`0.363 ms`) | **`1.014×` (tie)** |
| `dsp_48khz_256f_200blk` (`@no_alloc`) | **0.631 ms** (`0.677 ms`) | **0.630 ms** (`0.672 ms`) | **`1.002×` (tie)** |
| `order_policy_100k` (`@no_alloc`, checked `i64`) | 0.383 ms (`0.415 ms`) | **0.284 ms** (`0.308 ms`) | **`1.348×` (loss: +34.8%)** |

---

## 3. Shader Validation, DSP Deadlines & Live Hot-Swap Latency

- **Naga 24 (`ValidationFlags::all()`):** emits **WGSL**, **SPIR-V** (`0x07230203`), **MSL**, and **HLSL**. On `examples/02_particle_arena.slime`: WGSL **2,179 B**, SPIR-V **1,223 words**, MSL **3,502 B**, HLSL **3,594 B**, `vel` pruned (**28 B** active stride = **2.80 MB** per 100k rows).
- **48 kHz DSP (`slime-cranelift --release`, `dsp_and_live_audit`, 0 underruns, 0 allocs):**
  - `64f` (`1.333 ms` budget): `p50=0.015 ms`, `p95=0.018 ms`, `p99=0.031 ms`, worst `0.069 ms`
  - `128f` (`2.667 ms` budget): `p50=0.029 ms`, `p95=0.039 ms`, `p99=0.060 ms`, worst `0.380 ms`
  - `256f` (`5.333 ms` budget): `p50=0.056 ms`, `p95=0.075 ms`, `p99=0.216 ms`, worst `0.461 ms`
- **Live body edit (`n=25`, `--release`):** **`p50 = 0.487 ms`**, **`p95 = 0.564 ms`** (`verify 0.120 ms`, `compile 0.358 ms`, `swap 0.009 ms`). Rejected ABI edit (`n=10`): `p50 = 0.001 ms`, `p95 = 0.005 ms`.
- **Incremental `slime-db` / `slime-lsp`:** warm single-file edit `<30 ms`; 25-step randomized multi-package edit sequence matches cold builds identically (`slime-db` `6/6`, `slime-lsp` `3/3`).

---

## 4. Soundness, Fuzzing & 10-Gate CI Evidence

- **`./tools/ci.sh`:** **10/10 gates passed, 0 failed** across all **17 Rust crates** (`clippy --workspace --all-targets -- -D warnings` exit 0), web/C/native runtimes, live X11 ladder, `32/32` bounded-failure matrix, and VS Code validator.
- **Differential & Negative Fuzzing:** `1,000/1,000` valid MIR programs bit-identical VM == native `-O3` (`872` OK, `128` exact `TrapCode`s); `200/200` invalid MIR rejected; `10,000-input` adversarial parser fuzz clean.
- **Sanitizers:** Native 200-row SoA table, `slime-rt-c`, `slime-rt-native`, and `04_table_text` X11 window pass ASan+UBSan with zero findings.
- **Live Tests:** **8/8** `std/*.slime` pass parse/format/check; **23/23** tests across `examples/` + `apps/` pass live in `slime test` (plus `order_policy` `3/3` and `slime_importer` `1/1` = **27/27**); `slime-cli` `v02_e2e` (`2/2`) + `cli_e2e` (`5/5`) green.

---

## 5. Honest Known v0.2 Limitations

- **Native windowing:** Linux x86-64 X11 only today; macOS and Windows native window hosts remain post-v0.2.
- **Physical GPU timings:** No hardware Vulkan/Metal/DX12/WebGPU `frame_ms` benchmarks yet.
- **Optimizer parity vs hand-written Rust:** `retain_filter_50k` (`1.36–1.46×`), `order_policy_100k` (`1.35×`), and `particles` vs Rust SoA (`1.19×`) are slower today; closing these gaps is a v0.3 priority.
- **Deferred tooling & ecosystem:** `slime bench`, `slime inspect layout`, DWARF debug info, native async/thread-pool runtime, HTTP/TLS/SQLite adapters, package registry, and intra-file partial re-typechecking inside `slime-check`.
- **Measurement scope:** Single Linux x86-64 dev VM (4-core Xeon).
