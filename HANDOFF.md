# Slime contributor handoff

## 0.0.10 development preview

The `v0.0.10/integration` branch builds on the complete `v0.0.9/integration` snapshot at `4df2efce`. That snapshot still printed `0.0.8` in the CLI. Use the commit ID to identify it. The [runtime guide](docs/v0.0.10-runtime.md) and [measurements](bench/v010/README.md) cover the changes to task scheduling and memory.

To build a local toolchain and verify the extracted compiler, run these commands from this checkout.

```fish
env SLIME_DIST_OUT=dist/development bash tools/dist/package_toolchain.sh --verify-compute
python3 -B tools/dist/check-version.py target/release/slime
```

On macOS ARM64, the installed 0.0.10 build and a clean build of `4df2efce` gave identical check results, exit codes and standard output on the [40 frozen programs](bench/v009/everyday/README.md) with `--skip-fix`. Both passed 26 programs across VM, JIT and native. Twelve first drafts failed checking. Two compiled but missed the expected output, one for average rounding and one for template substitution. The [Dispatch replay](apps/dispatch/replay/) also passed from the installed 0.0.10 toolchain. Full release qualification remains open.

Previous development notes include the [0.0.8 handoff](docs/v0.0.8-handoff.md#start-here-for-the-remote-session) and [0.0.7 checklist](docs/v0.0.7-handoff.md).

## Historical 0.0.6 notes

The 0.0.6 CLI reports `slime 0.0.6`. The compiler numbering reset preserves existing language editions and application versions. Older releases can sort higher, so verify the installed binary with `slime --version`. See the [installation notes](docs/v0.0.6-release.md#upgrading-a-project) for projects that pin the compiler in `slime.lock`.

## 0.0.6 preview

- The editor checks unsaved buffers against their owning package. The [editor results](docs/v0.6-report.md#checking-the-active-editor-buffer) distinguish the active file from downstream workspace checks.
- [Native library reuse](docs/v0.6-report.md#native-libraries-for-c-and-rust) and [publication recovery](docs/v0.6-report.md#binary-publication-recovery) have separate coverage. Review the [worker failure boundaries](docs/v0.6-report.md#failed-joins-inside-native-task-callees) before relying on cleanup across foreign calls.
- The [ARM64 column filter](docs/v0.6-report.md#wider-alternating-copies-on-arm64) has focused correctness checks and a preliminary timing comparison on one Mac. The [roadmap](docs/v0.6-roadmap.md) tracks independent hardware, comparative performance and release qualification.

Build and check the current source with the following commands.

```sh
cargo build --locked --release -p slime-cli
target/release/slime --version
cargo test --locked --workspace --no-fail-fast
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
```

The sections below preserve the historical v0.5.0 baseline. The [preview report](docs/v0.6-report.md) identifies which measurements belong to each build.

## v0.5.0 baseline

**Baseline commit** `v0.5.0` (`b531639` + docs sync · `24` workspace crates + standalone `crates/slime-wasm` · `22` embedded `std/` modules · `24` capability-sandboxed `packages/`).
**Previous release reference:** [`v0.4.0`](https://github.com/robzilla1738/slime/releases/tag/v0.4.0) (`c5c4381`, full report [docs/v0.4-report.md](docs/v0.4-report.md), external gates [docs/v0.4-remaining.md](docs/v0.4-remaining.md)).

- **[Historical README](https://github.com/robzilla1738/slime/blob/97d9aeb/README.md)** — 60-second v0.5 front door, install, Checkout+`Sim` example, verbatim `slime prove` walkthrough, headline numbers, prior art.
- **[docs/v0.5-report.md](docs/v0.5-report.md)** — Full v0.5 commit matrix (`T01`–`T26`), live benchmarks, `T24b`/`T25b` blind study summary, disclosures, and remaining external/hardware gates.
- **[docs/spec/00-overview.md](docs/spec/00-overview.md)** — 6-chapter Slime v0.5 specification (`check_docs_codeblocks.sh` green, `ignore = 0`).
- **[skills/slime/SKILL.md](skills/slime/SKILL.md)** — Embedded coding-agent guide (`slime guide`, `< 6,000` est. tokens).

## Start from Source

Pin **LLVM/Clang/LLD `23.x`** (verified `23.1.8`) and **`rustc 1.100.1`** for cross-OS bit-identical `.wasm` builds:

```sh
git clone --branch main https://github.com/robzilla1738/slime.git && cd slime
tools/check_env.sh --verify
cargo build --locked --release -p slime-cli
```

## Workspace Architecture (`24` Root Crates + `slime-wasm`)

| Layer | Crates |
| :--- | :--- |
| **Frontend & IR** | `slime-diagnostics`, `slime-syntax`, `slime-hir`, `slime-check`, `slime-lower`, `slime-mir` |
| **Execution & Math** | `slime-vm`, `slime-cranelift`, `slime-llvm`, `slime-math` (`0 ULP` CORE-MATH), `slime-gpu` (Naga 24) |
| **Replay, Debug & FFI** | `slime-replay` (`SLMRUN01`, `Sim`, SMT-LIB2), `slime-debug` (CoW checkpoints, `prove`, DAP, `keep`), `slime-interop` (`slime bind`) |
| **v0.5 Runtime Stack** | `slime-io` (`kqueue`/`epoll`/`io_uring` + memory), `slime-tasks` (work-stealing + C11), `slime-net` (HTTP/1.1, H2, WS, SRPC, TLS 1.3), `slime-store` (WAL/CoW, SQL, PGv3), `slime-app` (shell, render, hot-reload) |
| **Tooling & Stdlib** | `slime-db`, `slime-lsp`, `slime-stdlib` (`22` modules), `slime-pkg` (Ed25519 Trust Cards), `slime-cli` (`mcp`, `guide`, `fix`, `prove`, ...) |
| **Browser Engine** | Standalone `crates/slime-wasm` (`Edition::V05` Playground + interactive Rewind & Prove) |

## Verified State (`v0.5.0`)

| Gate | Result |
| :--- | :--- |
| Workspace + `slime-wasm` Clippy (`-D warnings`) | **PASS** (`0` warnings) |
| Workspace Tests (`SLIME_ENFORCE_TIMING=0`) | **`758 passed, 0 failed, 9 ignored`** (`b531639`, incl. `t11_t12_t13_t14_t20_t21_parity` `10/10`, `t23_pkg_trust`, `t09_1m_json_roundtrip`, `explain`) |
| `slime-wasm` & Headless Chrome Playground | **`10/10`** unit tests, **`15/15`** `node_smoke.mjs`, **`verify_site.mjs`** `0` console/page/HTTP errors |
| `order_policy.wasm` (`--lib --target web --release`) | **`766 B` raw / `459 B` gzip** (`sha256=4055cdd4513fd9e418d38f7517ff7821de387dfe2b0401ec551f543ec5243749`, **`0 B` delta**) |
| Standalone Offline Toolchain (`package_toolchain.sh --verify`) | **`slime-0.5.0-macos-arm64.tar.gz`** (`7.95 MiB < 15 MiB`, `slime 0.5.0`, `ISOLATED_VERIFY: PASS`) |
| `T09` Round-Trips & DB Recheck | `1,000,000` wire + `1,000,000` native JSON (`2.76 s`); `1,000`-struct DB `p95=1.130 ms` |
| `T10` / `T12` / `T14` / `T15` | Fused iterators **`-3.7%`** insns; multi-capture borrowed-view `tasks`/`Lock.with` + slice/Vec `par for`; TCP echo **`0.974x`**; **`50k` C11 TSan** `0` races; `0 B` default `--release` recorder; `10M` JIT steps (`27.87 ms`), `200/200` provenance |
| `T24b` / `T25b` Blind Evals (`gemini-helium-xhigh`) | `T24` post-pilot **`10/10` first try** (`0` leaks); `T25` `114/114` isolated (`H2` `grade_ms` `0.0558x`, Holm `p=2e-6`) |
| Docs & Editor Hygiene | `check_docs_codeblocks.sh` **`33/33` (`ignore=0, legacy_spec_fragments=0`)**, `validate_editor.mjs` **`46` regexes / `34/34` keywords** |

## Verification Commands

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --manifest-path crates/slime-wasm/Cargo.toml --all-targets -- -D warnings
SLIME_ENFORCE_TIMING=0 cargo test --workspace --no-fail-fast -- --skip v02_asteroids_dual_target_release_and_rule_change
cargo test --manifest-path crates/slime-wasm/Cargo.toml
bash tools/check_docs_codeblocks.sh && node tools/validate_editor.mjs && bash tools/perf_gate.sh
bash tools/build_site.sh && node crates/slime-wasm/tests/verify_site.mjs dist/site
bash tools/dist/package_toolchain.sh --verify
bash apps/slime_shop/verify_prove.sh
```

## Remaining External & Hardware Gates

- **All `T01`–`T26` software tickets are merged on local `main`.**
- **External/hardware gates:** Cross-OS v0.5 CI refresh (Linux/Windows/Chrome WASM 0-ULP SHA-256), multi-provider `T25` replication, discrete Vulkan/D3D12 GPUs, audible/PipeWire/Windows/DAW audio, 30-min Studio & WebAudio soaks, physical iOS/second Mac/power-loss tests, and external 5-human onboarding studies ([docs/v0.5-report.md](docs/v0.5-report.md) §6).
