# X10 · Use Slime as an embedded extension language

- **Base branch:** `v0.1.0/integration` (`9ca44dc88732ee92f0d00d4e6673e3b24ae87098`)
- **Work branch:** `v0.1.0/work/X10-use-slime-as-an-embedded-extension-langu` (PR #181)
- **Build host:** macOS ARM64 (`rustc 1.100.1`, `cargo 1.100.1`, `Node v26.15.1`, Apple `clang` via `cc`, `CARGO_BUILD_JOBS=2 nice -n 10`, Mac Slot #34)
- **Perf override:** none (`tools/ci_perf_baseline.json` untouched; zero `SLIME_PERF_OVERRIDE`)
- **Zero `boat.dev` commands:** honored (`#1347`).

## Summary of Changes

1. **Reentrant embedded host API (`crates/slime-vm/src/embed/`, exposed via `pub mod embed;` in `crates/slime-vm/src/lib.rs`):**
   - `mod.rs`: `InstanceId`, lock-free `CancelToken`, `HostLimits`, default-deny `CapabilityGrant`, `DeterminismSeed` (explicit virtual clock + SplitMix64 PRNG), and structured `EmbedError`.
   - `host.rs`: `EmbedHost`, `InstanceSpec`, `HostHandler` (returning `Result<Value, EmbedError>` losslessly), `HostCallCtx`, `ModuleValidator`, `StateMigration`, and `InstanceStats` (including `kind: PluginKind`).
     - Safe guest->host->guest reentrancy (same instance sharing live state/fuel/cancel/recording, or isolated cross-instance call with `InstanceBusy` cycle protection).
     - Cross-instance `ExecBudget`: `child_for` bounds callee by `min(parent_remaining, callee.limits)` and unions `cancel_tokens`; `absorb_child` charges caller even on callee fault; caught `call_same` faults emit `Fault`/`Cancel` records and increment `fault_count`.
     - Bounded execution: `vm.config.max_steps` is always bounded by remaining fuel (never `u64::MAX`), unhandled parking waits fail closed inside the step loop, and `run_call_cleanups_down_to` is strictly capped (`CLEANUP_MAX_STEPS = 1_024`, charged to fuel).
     - Grant and memory enforcement: default-deny `CapabilityGrant` is checked before `eval_operand` or slice copying; `vm.stdout` growth charges `vm.memory_budget` persistently (truncated on OOM) alongside `AggregateKind::Array` peak bound; all VM state fields (including `borrowed_fat_refs`, `fat_cell_vtables`, `task_scopes`, `scheduler`, `task_id`, `last_task_id`, `last_parked_bytes`, `collection_trace`, `edge_trace`) are swapped cleanly.
     - Rollback-safe `hot_replace`: MIR `verify_all`, interface compatibility, optional validator, and staging `init_fn` run with isolated `CancelToken` and staged `PluginRecording` (absorbed only on commit). Preserves `virtual_now_ns`, `rng_state`, and sticky `extern_c_tainted`, charges `init_fn` fuel on commit and rollback, and rejects non-migratable `Value::{Ref,Handle,Func,Table,Columns,Slice,ColumnsView}` globals under `StateMigration::PreserveMatchingGlobals`.
     - `contains_secrets` redacts error, fault, and rollback outcomes in `PluginRecording`.
   - `trust.rs`: separate `NativeTrustMode` (`SandboxOnly` default refusal vs `ExplicitlyTrusted` requiring non-empty `trust_label`, FIPS 180-4 SHA-256 verification directly over `artifact_bytes` via `slime_gpu::hash::sha256_hex`, and explicit `allow_boundary_taint = true`). `load_instance` unconditionally refuses `PluginKind::Native`.
   - `record.rs`: bounded `PluginRecording` ring with `absorb()` staging support, canonical deterministic formatting, and `contains_secrets` redaction.
2. **Interop plugin manifest & host wrappers (`crates/slime-interop/src/plugin_host.rs`, exposed via `pub mod plugin_host;` in `crates/slime-interop/src/lib.rs`):**
   - `PluginTrustTier`, `PluginLimits`, `PluginCapabilityGrant`, `PluginManifest` (validated from `ExportModule` with `abi_digest`), `check_hot_replace_compat` (rejects missing/changed exports, dropped `@no_alloc`, raised limits, sandbox->native escalation, changed `native_trusted` identity, and grant expansion), deterministic `to_manifest_json`.
   - C11 emitter copies SHA-256 into fixed `char sha256_hex[65]` and guards `slime_plugin_hot_replace` with `active_call` + `reentrancy_depth == 0`.
   - JS/Browser Wasm ES module emitter rejects `native_trusted`, validates integer `maxPages`, rejects undeclared `hostFns` keys, inspects `WebAssembly.Module.imports(mod)` and required exports before instantiation/replace, and documents Worker `terminate()` watchdog enforcement for pure-compute loops.
   - Safe Rust emitter escapes `PLUGIN_NAME`, `PLUGIN_VERSION`, `PLUGIN_TRUST_TIER`, `PLUGIN_ABI_DIGEST`, and `NATIVE_TRUST_LABEL`.
3. **One-policy multi-host demo & 10-plugin editor (`apps/plugin_editor_demo/`):**
   - `policy/`: pure `@no_alloc` Slime document-lint policy (`evaluate_policy`, `policy_checksum`, `edition = "0.4"`) shared verbatim across C, Safe Rust, and JS/Browser Wasm.
   - `native_bench/native_plugin_lib.c` + `c_policy_host.c`: C11 host (`-std=c11 -O3 -Wall -Wextra -Werror`) driving the Slime C cartridge, computing FIPS 180-4 SHA-256 of the plugin file bytes strictly before `dlopen()`, and measuring both pipelined throughput and serial dependency-chained native call latency alongside empty-loop overhead.
   - `web_host/verify_wasm_policy.mjs` + `index.html`: offline Wasm verifier exercising 7 benign instances and 3 real compiled hostile Wasm modules (`reader` undeclared `env.read_secret` import rejected before instantiation, `oom` `(memory.grow 8)` returning `-1` inside 2-page bound, `spin` infinite loop terminated by `worker_threads` watchdog + valid `spin` candidate missing required exports rolled back on `replace`).
   - `run_demo.sh`: reproducible end-to-end runner (`cargo run --quiet --release --offline` for the Rust consumer).
4. **Tests:**
   - `crates/slime-vm/tests/x10_embed_host.rs`: 7/7 tests (reentrancy, determinism/offline parity, cooperative cancel + responsive neighbor, rollback-safe hot replace, 10-plugin editor with 7 benign + 3 hostile, separate native trust + pipelined/serial `< 5 ns` timing, cross-instance budget + redaction + staged rollback isolation).
   - `crates/slime-interop/tests/x10_plugin_host.rs`: 3/3 tests (manifest/native trust, hot-replace compat incl. raised limits / dropped `@no_alloc` / changed native identity, JSON/C11/MJS/Rust emitters incl. version injection escaping).

## Commands & Observed Results (Round 2, Mac Slot #34)

```sh
CARGO_BUILD_JOBS=2 nice -n 10 cargo clippy --locked --offline -p slime-vm -p slime-interop --no-deps --all-targets -- -D warnings
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-vm --test x10_embed_host --release -- --nocapture
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-interop --test x10_plugin_host --release
CARGO_BUILD_JOBS=2 nice -n 10 cargo build --locked --offline --release -p slime-cli --bin slime
SLIME_BIN="$PWD/target/release/slime" bash apps/plugin_editor_demo/run_demo.sh
SLIME_BIN_PREBUILT=1 SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
```

```text
clippy (slime-vm, slime-interop --no-deps --all-targets -D warnings): 0 warnings, 0 errors (12.15s)
slime-vm::x10_embed_host (release): 7 passed; 0 failed (0.03s)
  X10_RUST_NATIVE_FAST_NS=0.544 X10_RUST_NATIVE_SERIAL_NS=2.227 iters=10000000 sink=1735243691354784001
slime-interop::x10_plugin_host (release): 3 passed; 0 failed (0.00s)
editor_policy native Mach-O object: 1832 B raw (884 B code)
editor_policy wasm: 1105 B raw, 675 B gzip (0.66 KiB <= 16.00 KiB budget PASS)
c host:       {"host":"c","sample":{"score":47,"lines":3,"trailing_ws":1,"over_limit":1,"bad_tabs":1,"balance_err":1},"clean_score":10,"clean_checksum":"0x4f9f2cab","empty_err":true,"limit_err":true,"native_call_raw_ns":0.971,"native_call_serial_ns":0.838,"empty_loop_ns":0.382,"native_call_delta_ns":0.589,"iters":20000000,"sink":8741306199973233153}
rust host:    {"host":"rust","sample":{"score":47,"lines":3,"trailing_ws":1,"over_limit":1,"bad_tabs":1,"balance_err":1},"clean_score":10,"clean_checksum":"0x4f9f2cab","empty_err":true,"limit_err":true}
js_wasm host: {"host":"js_wasm","sample":{"score":47,"lines":3,"trailing_ws":1,"over_limit":1,"bad_tabs":1,"balance_err":1},"clean_score":10,"clean_checksum":"0x4f9f2cab","empty_err":true,"limit_err":true,"benign_plugins":7,"hostile_blocked":3,"reload_rollback_ok":true,"records":19}
X10_CROSS_HOST_PARITY_OK
check_docs_codeblocks.sh: OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

## Failing & Passing Controls

- **Native call latency `< 5 ns` (both pipelined and serial dependency-chained):**
  - Rust `NativePluginSlot::call_fast` (10M iters, `black_box`, `#[inline(never)]`): **`0.544 ns/call` pipelined**, **`2.227 ns/call` serial dependency-chained**.
  - C `dlopen`/`dlsym` separate `.dylib` (20M iters, `CLOCK_MONOTONIC`, asm barrier, FIPS SHA-256 verified before `dlopen()`): **`0.971 ns/call` pipelined** (`0.589 ns` delta over `0.382 ns` empty loop), **`0.838 ns/call` serial dependency-chained**.
- **All 10 Round 1 review defects fixed and covered:** `hot_replace` state/clock/taint/cancel/record isolation and non-migratable global refusal; bounded `max_steps` / cleanup / parking rejection; cross-instance budget absorption + caught `call_same` fault recording; pre-grant allowlist check + persistent `stdout` charging + full `Vm` field swap; artifact-byte SHA-256 hashing before registration/`dlopen` + `load_instance` refusal + fixed `char sha256_hex[65]`; real 3-hostile Wasm verifier; hardened `.mjs` host emitter; Rust string escaping + strict `check_hot_replace_compat` + C `active_call` guard; `contains_secrets` error redaction; `--offline` Rust consumer + serial `< 5 ns` measurements.

## Remaining Risks & Open Items

- Physical browser execution (Safari, Chrome, Firefox) of `apps/plugin_editor_demo/web_host/index.html` and cross-OS verification (Linux x86-64/ARM64, Windows x86-64) remain unrun in this macOS ARM64 slot.
- `NativePluginSlot::call_fast` measures the verified direct function-pointer path (trust + SHA-256 checked once at registration); `call_native_recorded` adds bounded ring-buffer bookkeeping and marks the recording tainted.
- `emit_plugin_host_mjs` checks fuel/cancel at host-import boundaries; pure-compute Wasm loops rely on Worker `terminate()` watchdog enforcement (demonstrated in `verify_wasm_policy.mjs`).
