# Slime `v0.5.0` Handoff

**Current `main`:** `8b99f97` (`24` workspace crates + standalone `crates/slime-wasm` · `22` embedded `std/` modules · `24` capability-sandboxed `packages/`).
**Previous release reference:** [`v0.4.0`](https://github.com/robzilla1738/slime/releases/tag/v0.4.0) (`c5c4381`, full report [docs/v0.4-report.md](docs/v0.4-report.md), external gates [docs/v0.4-remaining.md](docs/v0.4-remaining.md)).

- **[README.md](README.md)** — 60-second v0.5 front door, install, Checkout+`Sim` example, verbatim `slime prove` walkthrough, headline numbers, prior art.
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

## Verified State on `8b99f97`

| Gate | Result |
| :--- | :--- |
| Workspace + `slime-wasm` Clippy (`-D warnings`) | **PASS** (`0` warnings) |
| Workspace Tests (`SLIME_ENFORCE_TIMING=0`) | **`745 passed, 0 failed, 9 ignored`** (`3d3347b`) + `t18_asin_acos_*` (`9f3da97`) + `t09_1m_json_roundtrip` (`8b99f97`) |
| `slime-wasm` & Headless Chrome Playground | **`10/10`** unit tests, **`15/15`** `node_smoke.mjs`, **`verify_site.mjs`** `0` console/page/HTTP errors |
| `order_policy.wasm` (`--lib --target web --release`) | **`766 B` raw / `459 B` gzip** (`sha256=4055cdd4513fd9e418d38f7517ff7821de387dfe2b0401ec551f543ec5243749`) |
| `T09` Round-Trips & DB Recheck | `1,000,000` wire + `1,000,000` native JSON (`2.76 s`); `1,000`-struct DB `p95=1.130 ms` |
| `T10` / `T12b` / `T14b` / `T15b` | Fused iterators **`-3.7%`** insns; TCP echo **`0.974x`**; **`50k` C11 TSan** `0` races; `0 B` default `--release` recorder; `10M` JIT steps (`27.87 ms`), `200/200` provenance |
| `T24b` / `T25b` Blind Evals (`gemini-helium-xhigh`) | `T24` post-pilot **`10/10` first try** (`0` leaks); `T25` `114/114` isolated (`H2` `grade_ms` `0.0558x`, Holm `p=2e-6`) |
| Docs & Editor Hygiene | `check_docs_codeblocks.sh` **`ignore=0, legacy_spec_fragments=0`**, `validate_editor.mjs` **`46` regexes / `34/34` keywords** |

## Verification Commands

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --manifest-path crates/slime-wasm/Cargo.toml --all-targets -- -D warnings
SLIME_ENFORCE_TIMING=0 cargo test --workspace --no-fail-fast -- --skip v02_asteroids_dual_target_release_and_rule_change
cargo test --manifest-path crates/slime-wasm/Cargo.toml
bash tools/check_docs_codeblocks.sh && node tools/validate_editor.mjs && bash tools/perf_gate.sh
bash tools/build_playground.sh /tmp/slime-site && node crates/slime-wasm/tests/verify_site.mjs /tmp/slime-site
bash apps/slime_shop/verify_prove.sh
```

## Remaining In-Flight & External Gates

- **In-flight `.slime` surface lane (`@frontend`):** `swarm/t11-t12-t13-t14-t20-t21-lang` (inferred private `uses`, `.slime` `tasks`/`spawn`/`par for`/`Chan`/`Lock`/`Atomic*`/`extern "c"`/`Secret<T>`/`embed`/`stored`, `FAsin`/`FAcos` `vectors.rs` wiring, and `50` concurrency negative tests).
- **External/hardware gates:** Cross-OS v0.5 CI refresh (Linux/Windows/Chrome WASM 0-ULP SHA-256), multi-provider `T25` replication, discrete Vulkan/D3D12 GPUs, audible/PipeWire/Windows/DAW audio, 30-min Studio & WebAudio soaks, physical iOS/second Mac/power-loss tests, and external 5-human onboarding studies ([docs/v0.5-report.md](docs/v0.5-report.md) §6).
