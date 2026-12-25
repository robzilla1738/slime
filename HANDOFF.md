# Slime `v0.4.0` release handoff

**Branch `codex/v0.4` → `main` / tag `v0.4.0` · Pinned code & kit commit `8a6c0ee` (`8a6c0eeb4e5559ced726ad2a34f31ae314681325`) · Full verification commit `071a07a` (`071a07a2d805f35fddcf72e2e67e2dbf771d22c7`)**

Slime `v0.4.0` is qualified and ready to merge to `main`, publish GitHub Pages at **[robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/)**, and cut GitHub Release `v0.4.0`. The only commit between `071a07a` and `8a6c0ee` refreshes two hashes in `bench/v03/w8/public-pin.json`; all Boat.dev Linux VMs (`bx_s4tazdzk`, `bx_6fthkgg3`, `bx_gjx6r36q`) are deleted.

- **[README.md](README.md)** — `v0.4.0` overview, live Playground URL, daily-driver + systems quickstart, headline metrics.
- **[v0.4.0 release report](docs/v0.4-report.md)** — Complete evidence index (Tickets 01–14, 4 daily-driver fixes, WASM Playground), commit traceability, `22/22` Linux CI, `527/527` macOS tests, `6/6` cross-OS bit-identical `.wasm` SHA-256 table, post-`opt-crush` + 3-way benchmarks, W5, `slime-db` 100k, separated GPU/Audio matrix, Slime Studio, honest claim boundaries (`public_development`, `formal_claims: false`).
- **[Remaining external gates](docs/v0.4-remaining.md)** — Completed software gates vs disclosed residuals, unavailable hardware, custody, and human-study gates.
- **[Frozen v0.4 spec](docs/spec/00-overview.md)** (`1,023` lines, `8,387` words) · **[Agent skill](skills/slime/SKILL.md)** (`31/31` verified blocks) · **[Ticket 04 opt report](docs/v0.4-opt-ticket-04.md)** · **[Blood v0.0.22 status](docs/v0.4-blood-status.md)**.
- **Historical references:** [v0.3 report](docs/v0.3-report.md), [v0.3 remaining](docs/v0.3-remaining.md), [v0.3 compat](docs/v0.3-compat.md), [v0.3 platforms](docs/v0.3-platforms.md).

## Start from GitHub

Use a fresh checkout and **pin LLVM/Clang/LLD `23.x`** (verified `23.1.8`) plus `rustc 1.100.1` for cross-OS bit-identical `.wasm` builds (Ubuntu 24.04 default LLVM `18.1.3` produces different `.wasm` bytes):

```sh
git clone --branch main https://github.com/robzilla1738/slime.git slime
cd slime
git rev-parse HEAD
tools/check_env.sh --verify
cargo build --locked -p slime-cli
```

## Final verified `v0.4.0` evidence

| Surface | Commit | Verified Result |
| :--- | :--- | :--- |
| **Linux x86-64 CI + safety** | `071a07a` | **`22/22` CI** (`183 s`), `perf_gate.sh` **`5/5`**, `clap-validator 0.4.1` **`35/35`**, ASan+LSan **`0` leaks** |
| **macOS ARM64 tests + safety** | `071a07a` | **`527/527`** workspace tests (`8` ignored), `slime-wasm` **`8/8`**, `SLIME_JIT_VERIFY=1` **`31/31`**, **`0`** clippy warnings, `perf_gate.sh` **`5/5`** |
| **Cross-OS `.wasm` (LLVM `23.1.8`)** | `071a07a` | **`6/6` bit-identical SHA-256** (`order_policy` **`766 B`**, `priority_queue` `2,972 B`, `owned_index` `13,538 B`, `stream_parser` `24,609 B`, `dsp_cartridge` `13,603 B`, `slime_studio_core` `32,693 B`; all `0 B` unassigned) |
| **Offline `< 10 MB` kits** | `8a6c0ee` | Linux **`8,129,992 B`** (`add95cb9…`, Lens member `31c8f9eb…`, `env -i` PASS) · macOS **`6,832,784 B`** (`e430c547…`, checksum OK) |
| **Slime Studio (3-face flagship)** | `071a07a` | Single `slime.lock` (`9c830d26…`): **`133,369 B` HTML (`42,548 B` gz-9)**, `20,568 B` Swift `.o`, `52,848 B` CLAP, `MAE=0.0000`, `0 ULP` Swift==CLAP, `35/35` `clap-validator`, `0` RT allocs |
| **WASM Playground (`site/`)** | `071a07a` | **11 interactive examples** + **7 live demos**; Ubuntu Pages & macOS smoke **`13/13` PASS**, Chrome `0` errors; Pages URL [robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/) |
| **W5 `order_service` (Node 24)** | `071a07a` | **`39/39` PASS**; 3-min endurance `writerHeapKiB` flat (`+33.09 KiB/min` OLS vs `+821.05` RC, `0` errors, `mainWasm=0.00 MiB`) |
| **`slime-db` 100k incremental** | `071a07a` | Multi-pkg `core_leaf` **`0.28 / 0.42 ms`** Linux, **`0.18 / 0.28 ms`** macOS; single-file `100k` leaf `2.79 / 3.50 ms` Linux, `1.08 / 1.47 ms` macOS |
| **Docs & spec hygiene** | `071a07a` | `docs/spec/00..05.md` `1,023` lines / `8,387` words; `check_docs_codeblocks.sh` **`31/31`** (`ignore=0`, `legacy_spec_fragments=0`) |

## Release cut & post-`v0.4.0` roadmap

1. Merge `codex/v0.4` → `main`, tag `v0.4.0`, attach both `8a6c0ee` kit tarballs + `.sha256` files and archived `/tmp/slime-v04-final/` logs to GitHub Release `v0.4.0`.
2. Confirm `.github/workflows/pages.yml` publishes `https://robzilla1738.github.io/slime/` cleanly.
3. Post-`v0.4.0` external/hardware follow-ups (full list in [docs/v0.4-remaining.md](docs/v0.4-remaining.md)):
   - Promote `.github/workflows/ci.yml` `windows-msvc` from `continue-on-error: true` on a physical Windows MSVC runner; pin LLVM `23.x` in release CI.
   - Hardware discrete Vulkan/D3D12 GPUs, bare-metal Linux PipeWire/ALSA & Windows audio, audible speaker & DAW testing, Apple mobile + second Mac.
   - Held-out benchmark draw custody (`formal_claims: false`), upstream Blood `v0.0.22` Linux `W7` crash report, external human `W8` + clean-host install studies.
   - Multi-hour W5 endurance / V8 heap snapshot, 30-min Studio soak (`DURATION=1800`), `CVDisplayLink` pacing (`4.641%` jitter vs `0` GPU overruns), and closing remaining ~2–4% `W4`/`W10` gaps.

## Verification commands

```sh
env RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 xvfb-run -a bash tools/ci.sh
bash tools/perf_gate.sh
env SLIME_ENFORCE_TIMING=0 SLIME_JIT_VERIFY=1 cargo test --locked -p slime-cranelift
bash tools/check_docs_codeblocks.sh
bash tools/dist/package-linux.sh
bash tools/dist/package-macos.sh
DURATION=3 bash apps/slime_studio/verify_all.sh
bash tools/build_playground.sh /tmp/slime-site
```

## Historical v0.3 reference

<a id="ticket-status"></a><a id="ticket-status-f194a48--f88b811"></a>

v0.3 RC code revision was `f194a48` (docs base `f88b811`, branch point `9daef68`), archived in [docs/v0.3-report.md](docs/v0.3-report.md) and [docs/v0.3-remaining.md](docs/v0.3-remaining.md). The v0.2.0 comparison reference remains `70c5170`.
