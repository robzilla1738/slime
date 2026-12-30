# X10 · Use Slime as an embedded extension language

- **Base branch:** `v0.1.0/integration` (`9ca44dc88732ee92f0d00d4e6673e3b24ae87098`)
- **Work branch:** `v0.1.0/work/X10-use-slime-as-an-embedded-extension-langu`
- **Build host:** macOS ARM64 (`rustc 1.100.1`, `cargo 1.100.1`, `Node v26.15.1`, Apple `clang` via `cc`, `CARGO_BUILD_JOBS=2 nice -n 10`, Mac Slot #31)
- **Perf override:** none (`tools/ci_perf_baseline.json` untouched; zero `SLIME_PERF_OVERRIDE`)
- **Zero `boat.dev` commands:** honored (`#1347`).

## Summary of Changes

1. **Reentrant embedded host API (`crates/slime-vm/src/embed/`, exposed via `pub mod embed;` in `crates/slime-vm/src/lib.rs`):**
   - `mod.rs`: `InstanceId`, lock-free `CancelToken`, `HostLimits`, default-deny `CapabilityGrant`, `DeterminismSeed` (explicit virtual clock + SplitMix64 PRNG), and structured `EmbedError`.
   - `host.rs`: `EmbedHost`, `InstanceSpec`, `HostHandler` (returning `Result<Value, EmbedError>` so nested host/guest errors propagate losslessly), `HostCallCtx`, `ModuleValidator`, `StateMigration`, and `InstanceStats` (including `kind: PluginKind`). Supports isolated multi-instance execution, safe guest->host->guest reentrancy (same instance sharing live state/fuel/cancel/recording, or isolated cross-instance call with mutual-cycle `InstanceBusy` protection), exact per-step fuel and cooperative cancellation, VM memory-budget enforcement, default-deny capability checks before host dispatch, and rollback-safe `hot_replace` (MIR verify + signature compatibility + optional validator + staging `init_fn` with `active_instances` reentrancy guard before swap; any failure leaves previous guest active).
   - `trust.rs`: separate `NativeTrustMode` (`SandboxOnly` default refusal vs `ExplicitlyTrusted` requiring non-empty `trust_label`, matching 64-hex SHA-256 via `slime_gpu::hash::sha256_hex`, and explicit `allow_boundary_taint = true`), plus direct `NativePluginSlot::call_fast` hot path.
   - `record.rs`: bounded `PluginRecording` ring joining guest entry, reentrant entry, capability calls, denied capabilities, native plugin calls (marked `tainted = true`), hot-replace commit/rollback, cancel, fault, write trace, and print events with canonical deterministic formatting and `contains_secrets` redaction.
2. **Interop plugin manifest & host wrappers (`crates/slime-interop/src/plugin_host.rs`, exposed via `pub mod plugin_host;` in `crates/slime-interop/src/lib.rs`):**
   - `PluginTrustTier`, `PluginLimits`, `PluginCapabilityGrant`, `PluginManifest` (validated from `ExportModule` with `abi_digest`), `check_hot_replace_compat` (rejects missing/changed exports, sandbox-to-native trust escalation, and silent grant expansion), deterministic `to_manifest_json`, plus emitters for C11 (`emit_plugin_host_c_header`, incl. `slime_native_plugin_register`), JS/Browser Wasm ES module (`emit_plugin_host_mjs`), and Safe Rust (`emit_plugin_host_rust_contract`).
3. **One-policy multi-host demo & 10-plugin editor (`apps/plugin_editor_demo/`):**
   - `policy/`: pure `@no_alloc` Slime document-lint policy (`evaluate_policy`, `policy_checksum`, `edition = "0.4"`) shared verbatim across C, Safe Rust, and JS/Browser Wasm.
   - `native_bench/native_plugin_lib.c` + `c_policy_host.c`: C11 host driving the Slime C cartridge (`-std=c11 -O3 -Wall -Wextra -Werror`), separate `dlopen`/`dlsym` native plugin shared library with explicit trust + SHA-256 checks, and honest `CLOCK_MONOTONIC` timing reporting raw call cost and empty-loop overhead separately.
   - `web_host/verify_wasm_policy.mjs` + `index.html`: offline Wasm verifier and browser demo running the same policy across 7 benign instances and blocking 3 hostile scenarios (`WebAssembly.LinkError` undeclared `env.read_secret` import, bounded `WebAssembly.Memory` `RangeError` overflow, corrupt hot-reload rollback).
   - `run_demo.sh`: reproducible end-to-end build, cross-host parity check, and native latency runner.
4. **Tests:**
   - `crates/slime-vm/tests/x10_embed_host.rs`: 6/6 tests (reentrancy same/cross-instance/depth cap, determinism/offline parity, cooperative cancellation with responsive neighbor, rollback-safe hot replacement across trapping init / signature mismatch / validator failure / valid upgrade, 10-plugin editor with 7 benign + 3 hostile plugins, separate native trust model + release `< 5 ns` `NativePluginSlot::call_fast` measurement).
   - `crates/slime-interop/tests/x10_plugin_host.rs`: 3/3 tests (manifest validation and native trust enforcement, hot-replace compatibility / trust-escalation / grant-expansion refusal, deterministic JSON and C11/MJS/Safe-Rust emitters).

## Commands & Observed Results (Mac Slot #31)

```sh
CARGO_BUILD_JOBS=2 nice -n 10 cargo clippy --locked --offline -p slime-vm -p slime-interop --no-deps --all-targets -- -D warnings
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-vm --test x10_embed_host --release -- --nocapture
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-interop --test x10_plugin_host --release
CARGO_BUILD_JOBS=2 nice -n 10 cargo build --locked --offline --release -p slime-cli --bin slime
SLIME_BIN="$PWD/target/release/slime" bash apps/plugin_editor_demo/run_demo.sh
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

```text
clippy (slime-vm, slime-interop --no-deps --all-targets -D warnings): 0 warnings, 0 errors (2.16s)
slime-vm::x10_embed_host (release): 6 passed; 0 failed (0.01s)
  X10_RUST_NATIVE_FAST_NS=0.747 iters=10000000 acc=150000055000000
slime-interop::x10_plugin_host (release): 3 passed; 0 failed (0.00s)
editor_policy check --offline: 0 errors
editor_policy test: 1 passed; 0 failed (1.48 ms)
editor_policy native Mach-O object: 1832 B raw (884 B code)
editor_policy wasm: 1105 B raw, 675 B gzip (0.66 KiB <= 16.00 KiB budget PASS)
c host:       {"host":"c","sample":{"score":47,"lines":3,"trailing_ws":1,"over_limit":1,"bad_tabs":1,"balance_err":1},"clean_score":10,"clean_checksum":"0x4f9f2cab","empty_err":true,"limit_err":true,"native_call_raw_ns":0.740,"empty_loop_ns":0.259,"native_call_delta_ns":0.481,"iters":20000000,"sink":600000110000000}
rust host:    {"host":"rust","sample":{"score":47,"lines":3,"trailing_ws":1,"over_limit":1,"bad_tabs":1,"balance_err":1},"clean_score":10,"clean_checksum":"0x4f9f2cab","empty_err":true,"limit_err":true}
js_wasm host: {"host":"js_wasm","sample":{"score":47,"lines":3,"trailing_ws":1,"over_limit":1,"bad_tabs":1,"balance_err":1},"clean_score":10,"clean_checksum":"0x4f9f2cab","empty_err":true,"limit_err":true,"benign_plugins":7,"hostile_blocked":3,"records":11}
X10_CROSS_HOST_PARITY_OK
check_docs_codeblocks.sh: OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

## Failing & Passing Controls

- **Native call latency `< 5 ns`:** Rust `NativePluginSlot::call_fast` (10M iters, `black_box`, `#[inline(never)]`) measured **`0.747 ns/call`**; C `dlopen`/`dlsym` separate `.dylib` (20M iters, `CLOCK_MONOTONIC`, asm barrier) measured **`0.740 ns/call` raw** (`0.481 ns/call` delta over `0.259 ns/call` empty loop).
- **Failing controls caught and verified:**
  - `load_instance` rejected MIR capability calls lacking `uses { ... }` declarations (`E_MISSING_CAPABILITY`).
  - `verify_wasm_policy.mjs` initially encoded the import section length as `0x12` instead of `0x13` (triggering `CompileError` instead of `LinkError`); fixed to `0x13` so `env.read_secret` genuinely triggers `WebAssembly.LinkError`.
  - Default-deny `CapabilityGrant` refuses `Fs.read_secret` without invoking the host callback; `SandboxOnly` and mismatched SHA-256 refuse native plugins; trapping `init`, signature break, and custom validator failure all roll back `hot_replace` leaving generation `1` active; fuel limit stops the infinite loop in `< 2 s`; `MemoryBudget` stops the OOM allocation; cooperative `CancelToken` cancels a nonterminating guest from another thread while the neighbor returns `37`.
- **Passing controls:** 7 benign VM plugins and 7 benign Wasm instances execute cleanly with identical outputs and all events joined into the recording.

## Remaining Risks & Open Items

- Physical browser execution (Safari, Chrome, Firefox) of `apps/plugin_editor_demo/web_host/index.html` and cross-OS verification (Linux x86-64/ARM64, Windows x86-64) have not been executed in this macOS ARM64 slot.
- `NativePluginSlot::call_fast` measures the verified direct function-pointer path (trust + SHA-256 checked once at registration); recorded calls (`call_native_recorded`) incur additional bounded ring-buffer bookkeeping and mark the recording tainted.
- No Wasm instruction-metering injector is shipped in `slime-interop`'s generated `.mjs` wrapper; the ES module enforces fuel/cancel at host-import boundaries, bounded `WebAssembly.Memory`, and `LinkError` import denial (while `slime-vm::embed::EmbedHost` enforces exact per-step instruction fuel and cancellation inside the VM).
