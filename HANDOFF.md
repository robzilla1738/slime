# Slime `v0.4.0` release handoff

**Published on `main` / tag [`v0.4.0`](https://github.com/robzilla1738/slime/releases/tag/v0.4.0) (`c5c4381b339a229acc9c8820b5f2563b1cea299c`) · Full-suite verification commit `071a07a` (`071a07a2d805f35fddcf72e2e67e2dbf771d22c7`) · Linux kit commit `8a6c0ee` (`8a6c0eeb4e5559ced726ad2a34f31ae314681325`)**

Slime `v0.4.0` is **merged to `main`, live on GitHub Pages at [robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/), green across all 3 GitHub Actions OSes (Linux x86-64, macOS ARM64, Windows x86-64 MSVC), and published as [GitHub Release `v0.4.0`](https://github.com/robzilla1738/slime/releases/tag/v0.4.0)**. Superseded Draft PR #1 is closed and all Boat.dev Linux VMs (`bx_s4tazdzk`, `bx_6fthkgg3`, `bx_gjx6r36q`) are deleted.

- **[README.md](README.md)** — `v0.4.0` overview, live Playground URL, daily-driver + systems quickstart, headline metrics.
- **[v0.4.0 release report](docs/v0.4-report.md)** — Complete evidence index (Tickets 01–14, 4 daily-driver fixes, WASM Playground), commit traceability, `22/22` Linux CI, `527/527` macOS tests, `6/6` cross-OS bit-identical `.wasm` SHA-256 table, post-`opt-crush` + 3-way benchmarks, W5, `slime-db` 100k, separated GPU/Audio matrix, Slime Studio, honest claim boundaries (`public_development`, `formal_claims: false`).
- **[Remaining external gates](docs/v0.4-remaining.md)** — Completed software gates vs disclosed residuals, unavailable hardware, custody, and human-study gates.
- **[Frozen v0.4 spec](docs/spec/00-overview.md)** (`1,034` lines, `8,531` words; `uses`/`with` capability keywords + Prior Art & Design Lineage) · **[Agent skill](skills/slime/SKILL.md)** (`31/31` verified blocks) · **[Ticket 04 opt report](docs/v0.4-opt-ticket-04.md)** · **[Blood v0.0.22 status](docs/v0.4-blood-status.md)**.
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
| **GitHub Actions CI (`c5c4381`)** | `c5c4381` | **3/3 OSes GREEN** (run `51819363116`): Linux x86-64 (`22/22`), macOS ARM64 (Xcode 26 Swift fix + full workspace + wasm + docs + perf gate), **Windows x86-64 MSVC** (`cl.exe /W4 /WX` + `clang` + COFF `0 B` unassigned) |
| **Linux x86-64 CI + safety** | `071a07a` | **`22/22` CI** (`183 s`), `perf_gate.sh` **`5/5`**, `clap-validator 0.4.1` **`35/35`**, ASan+LSan **`0` leaks** |
| **macOS ARM64 tests + safety** | `071a07a` | **`527/527`** workspace tests (`8` ignored), `slime-wasm` **`8/8`**, `SLIME_JIT_VERIFY=1` **`31/31`**, **`0`** clippy warnings, `perf_gate.sh` **`5/5`** |
| **Cross-OS `.wasm` (LLVM `23.1.8`)** | `071a07a` | **`6/6` bit-identical SHA-256** (`order_policy` **`766 B`**, `priority_queue` `2,972 B`, `owned_index` `13,538 B`, `stream_parser` `24,609 B`, `dsp_cartridge` `13,603 B`, `slime_studio_core` `32,693 B`; all `0 B` unassigned) |
| **Offline `< 10 MB` kits (`v0.4.0`)** | `8a6c0ee` / `c5c4381` | Linux **`8,129,992 B`** (`add95cb9…`, Lens member `31c8f9eb…`, `env -i` PASS) · macOS **`6,835,459 B`** (`a3d5ffa8…`, `env -i` PASS) — attached to Release `v0.4.0` + `SHA256SUMS.txt` |
| **Slime Studio (3-face flagship)** | `071a07a` | Single `slime.lock` (`9c830d26…`): **`133,369 B` HTML (`42,548 B` gz-9)**, `20,568 B` Swift `.o`, `52,848 B` CLAP, `MAE=0.0000`, `0 ULP` Swift==CLAP, `35/35` `clap-validator`, `0` RT allocs |
| **WASM Playground (`site/`)** | `c5c4381` | **Live** at [robzilla1738.github.io/slime](https://robzilla1738.github.io/slime/) (`HTTP 200`, `11` interactive examples + `7` live demos, `13/13` smoke, headless Chrome `0` errors) |
| **W5 `order_service` (Node 24)** | `071a07a` | **`39/39` PASS**; 3-min endurance `writerHeapKiB` flat (`+33.09 KiB/min` OLS vs `+821.05` RC, `0` errors, `mainWasm=0.00 MiB`) |
| **`slime-db` 100k incremental** | `071a07a` | Multi-pkg `core_leaf` **`0.28 / 0.42 ms`** Linux, **`0.18 / 0.28 ms`** macOS; single-file `100k` leaf `2.79 / 3.50 ms` Linux, `1.08 / 1.47 ms` macOS |
| **Docs & spec hygiene** | `HEAD` | `docs/spec/00..05.md` `1,034` lines / `8,531` words; `check_docs_codeblocks.sh` **`31/31`** (`ignore=0`, `legacy_spec_fragments=0`) |

## Post-`v0.4.0` roadmap

All `v0.4.0` release-cut steps (merge to `main`, 3-OS required CI green including physical `windows-latest` MSVC, live GitHub Pages deployment, and GitHub Release `v0.4.0` with both `< 10 MB` kits + `SHA256SUMS.txt`) are complete. Open post-`v0.4.0` external/hardware follow-ups (full list in [docs/v0.4-remaining.md](docs/v0.4-remaining.md)):
1. Pin LLVM `23.x` in release CI for cross-OS bit-identical `.wasm` builds from GitHub Actions.
2. Hardware discrete Vulkan/D3D12 GPUs, bare-metal Linux PipeWire/ALSA & Windows audio, audible speaker & DAW testing, Apple mobile + second Mac.
3. Held-out benchmark draw custody (`formal_claims: false`), upstream Blood `v0.0.22` Linux `W7` crash report, external human `W8` + clean-host install studies.
4. Multi-hour W5 endurance / V8 heap snapshot, 30-min Studio soak (`DURATION=1800`), `CVDisplayLink` pacing (`4.641%` jitter vs `0` GPU overruns), and closing remaining ~2–4% `W4`/`W10` gaps.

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
