# Slime v0.4 handoff

**Resume on `codex/v0.4` · Final RC code commit `de99af0` (`de99af03dcffd15a73b165b63289f6631dafa2fa`) · Branched from v0.3 `9daef68` (45 commits)**

**Current state** — Slime v0.4 engineering and release-candidate qualification across Linux x86-64 and macOS ARM64 are complete at `de99af0`, and all Boat.dev Linux VMs (`bx_s4tazdzk`, `bx_6fthkgg3`) are deleted (`boat list --json = []`).

- **[v0.4 RC report](docs/v0.4-report.md)** — Ticket 01–14 + WASM Playground evidence index, exact commit traceability (`6483059`, `f768ab5`, `647a125`, `6e256ae`, `de99af0`), `22/22` Linux CI, 6/6 cross-OS bit-identical `.wasm` SHA-256 table, 3-way `Slime` vs `Rust 1.100.1` vs `Blood v0.0.22` tables (wins and losses), W5 `order_service`, `slime-db` 50k/100k, separated GPU/Audio matrix, Slime Studio, Playground, blind 10-task agent eval, and honest claim boundaries (`public_development`, `formal_claims: false`).
- **[v0.4 remaining checklist](docs/v0.4-remaining.md)** — Checked ONLY where verified evidence closes the scope stated; open residuals, external draw custody, human studies, Windows MSVC runner, hardware Vulkan/D3D12, audible/non-macOS audio, and housekeeping remain explicitly unchecked.
- **[v0.4 roadmap](docs/v0.4-roadmap.md)** · **[Ticket 04 opt report](docs/v0.4-opt-ticket-04.md)** · **[Blood v0.0.22 status](docs/v0.4-blood-status.md)** · **[Frozen v0.4 spec](docs/spec/00-overview.md)** (`975` lines, `7,701` words, ~15.4 pages) · **[Agent skill](skills/slime/SKILL.md)**.
- **Preserved v0.3 references** — [v0.3 RC report](docs/v0.3-report.md), [v0.3 remaining checklist](docs/v0.3-remaining.md), [v0.3 compat](docs/v0.3-compat.md), [v0.3 platforms](docs/v0.3-platforms.md).

## Start from GitHub

Use a fresh directory and verify commit IDs and toolchain versions before editing. **Pin LLVM/Clang/LLD `23.x`** (tested `23.1.8`) and `rustc 1.100.1` for cross-OS bit-identical `.wasm` builds (Ubuntu 24.04 default LLVM `18.1.3` produces different `.wasm` hashes).

```sh
git clone --branch codex/v0.4 https://github.com/robzilla1738/slime.git slime-v04
cd slime-v04
git rev-parse HEAD origin/codex/v0.4
git status --short
tools/check_env.sh --verify
cargo build --locked -p slime-cli
```

*(Note: root workspace `Cargo.toml` and `slime --help` still print `0.3.0-dev.2` until the `v0.4.0` tag bump.)*

## Ticket & qualification summary (`de99af0`)

| Area | Commit(s) | Current state | Key open item / disclosure |
| --- | --- | --- | --- |
| **Linux CI (22 gates)** | `de99af0` | **`22 passed, 0 failed`** (`172 s`, incl. `100k` fuzz `6/6+7/7`, `interop_e2e` `10/10`, `codegen_opt` `12/12`, `audio_cartridges_e2e` `2/2`, Linux ELF `clap-validator` `35/35`, `explain_codegen_e2e` `5/5`, `forall_prop_e2e` `5/5`, `gpu_lang_oracle_e2e` `5/5`, `map_explain_e2e` `3/3`, `validate_editor.mjs` `34/34`, docs `29/29`) | Archived at `/tmp/slime-v04-rc/linux/ci_22of22.log` — copy to durable storage before tagging. |
| **macOS ARM64 CI** | `f768ab5`, `647a125`, `de99af0` | `clippy` 0 warnings; 20/22 non-X11 gates PASS; `perf_gate.sh` `5/5`; `SLIME_JIT_VERIFY=1` `31/31 + 33/33`; `de99af0` 5 targeted suites PASS | `X11/Xlib.h` & `xvfb-run` are Linux-only. |
| **01 `columns<T>`** | `116f488`, `6483059` | Linux `0.3904x`/`0.8001x` (all 17 strata beat Rust); ASan+LSan `7/7` (`+1` ignored, 0 leaks) | macOS `647a125` `combined_ratio=0.9002` (`+0.0002` above `0.9000`). |
| **02 `[T; N]` / rec / captures** | `35cd372`, `e505b62`, `f768ab5` | ASan+LSan `expressive_v04` `5/5` (0 leaks); VM `retain_mut` & `E0401` indexing fixed | None. |
| **03 `@linear`** | `3384951`, `321c164` | `E_LINEAR_UNCONSUMED` verified across early exits | Full `order_service`/`slime-rt-native` transaction refactor not separately reported in RC logs. |
| **04 `--target-cpu` / SROA** | `4657a72`, `8b080df`, `6a2ba02`, `de99af0` | `codegen_opt` `12/12`; [v0.4-opt-ticket-04.md](docs/v0.4-opt-ticket-04.md) | `W4 parse_and_decide` (`1.15–1.17x` Linux / `1.01–1.04x` macOS vs Rust) and `W6 overflow_edge` miss `<= 0.90x`. |
| **05 `slime-db` 50k/100k** | `9d7162d`, `3384951`, `ebb69da` | Linux `100k` multi-pkg `core_leaf=4.41 ms`, `app_leaf=5.64 ms`, `body=5.38 ms`, `1,000/1,000` parity | Linux single-file `100k sig=151.30 ms`, `used_sig=71.94 ms`, `field_add=350.90 ms`. |
| **06 `forall` & `std.verify`** | `6efdab5`, `fa1f60b`, `f768ab5` | `forall_prop_e2e` `5/5`, `keep --replay`, `explain std.verify` | Concatenating `std/verify.slime` runs its 6 embedded tests. |
| **07 `--jit-verify` / `explain`** | `cabb5d0`, `bc6e544`, `de99af0` | `SLIME_JIT_VERIFY=1` `32/32` Linux / `31/31` macOS; ELF reloc fix (`de99af0`) | None. |
| **08 `@gpu(compute)` / 120 Hz** | `87f8aa9`, `b3969cc`, `6483059` | Oracle `5/5`, `spirv-val` `4/4`, Lavapipe (`CPU`), 10-min Metal 3 (`gpu_over_8_33ms=0`, `119.99 fps`) | Metal `CVDisplayLink` jitter `4.641%` (`> 0.5%`); no hardware Vulkan/D3D12 GPU yet. |
| **09 `web-worklet` / `clap`** | `61677b2`, `cad1d43`, `de99af0` | macOS & Linux `clap-validator 0.4.1` `35/35`, THD+N `-97.93/-98.06 dB`, quiet CoreAudio `78,759` callbacks `0` misses/allocs | Silent `--output-gain 0.0` (3 × 60 s); bare-metal Linux/Windows audio & DAW sessions open. |
| **10 Cartridges** | `a407bf5`, `72290e4`, `de99af0` | Web/C/C++/Swift `.xcframework`/Safe Rust `interop_e2e` `10/10` | Physical Windows x86-64 MSVC runner open. |
| **11 Kits, WASM & W5** | `6483059`, `6e256ae`, `de99af0` | 6/6 bit-identical `.wasm` (LLVM `23.1.8`); Linux `7,803,970 B` & macOS `6,541,854 B` kits PASS `env -i`; W5 `40/40` eligible | 5-min W5 `writerHeapKiB` `+72.85 B/req` (`rssKiB` `+84.85 B/req`); `mainWasmKiB` `0.00 B/req`. |
| **12 3-way vs Rust & Blood** | `048adf3`, `6483059`, `647a125` | 30-block Linux & 10-block macOS complete (`public_development`, `formal_claims: false`) | Sealed draw custody open (`35b72202…` unopened); Blood Linux `W7` `blood load` crash; `W5`/`W8`/`W9` gaps. |
| **13 `SKILL.md` / blind eval** | `65b907c`, `509b7d5`, `f768ab5` | Blind 10-task agent eval **`10/10 PASS`** (8/10 first try); `f768ab5` polished rough edges | External human studies (`W8` + 2 clean-host devs) open. |
| **14 Slime Studio** | `f5cf1db`, `72290e4`, `509b7d5` | Single `slime.lock` (`4dff408b…`): `126,224 B` HTML / `20,688 B` Swift `.o` / `52,848 B` CLAP, `MAE=0.0000`, `0 ULP` Swift==CLAP | 30-min Studio soak (`DURATION=1800`) open. |
| **WASM Playground** | `4087c96`, `e33ba81`, `509b7d5` | `slime_wasm.wasm` `3,882,727 B` raw (`1,132,280 B` gz-9); 10 examples + live demos; `node_smoke` `12/12`; Chrome `0` errors; `.github/workflows/pages.yml` | Not yet pushed to `main` to deploy GitHub Pages. |

## Next actions before tagging `v0.4.0`

1. Archive `/tmp/slime-v04-rc/{macos,linux,blind-eval}/` and both `< 10 MB` offline kit tarballs (`e125b695…` Linux, `8cff9949…` macOS) to durable release storage.
2. Decide which open gates from [docs/v0.4-remaining.md](docs/v0.4-remaining.md) block `v0.4.0` vs stay disclosed (held-out draw custody, Windows MSVC runner, audible/Linux/Windows audio, hardware Vulkan/D3D12, W8/Ticket 19 human studies, W5 multi-hour V8 heap snapshot, 30-min Studio soak).
3. Bump workspace `Cargo.toml` / CLI version banner from `0.3.0-dev.2` to `0.4.0`, merge/push `codex/v0.4` to `main` (activating `.github/workflows/pages.yml`), and verify the deployed Pages URL.

## Verification commands

```sh
# Full deterministic CI (22 gates; pass xvfb-run on headless Linux)
env RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 xvfb-run -a bash tools/ci.sh

# Release perf gate, JIT memory verifier, docs codeblock verification
bash tools/perf_gate.sh
env SLIME_ENFORCE_TIMING=0 SLIME_JIT_VERIFY=1 cargo test --locked -p slime-cranelift
bash tools/check_docs_codeblocks.sh

# Offline Linux kit & macOS kit (both < 10 MB; pin LLVM 23.x for bit-identical .wasm)
bash tools/dist/package-linux.sh
bash tools/dist/package-kit.sh

# Slime Studio 3-face build & verify (DURATION=1800 for full 30-min soak)
DURATION=30 bash apps/slime_studio/verify_all.sh

# Browser WASM playground build & smoke check
bash tools/build_playground.sh /tmp/slime-site
```

## Historical v0.3 reference

<a id="ticket-status"></a><a id="ticket-status-f194a48--f88b811"></a>

v0.3 RC code revision was `f194a48` (docs base `f88b811`, branch point `9daef68`), archived in [docs/v0.3-report.md](docs/v0.3-report.md) and [docs/v0.3-remaining.md](docs/v0.3-remaining.md) (17/19 Linux CI gates, two-way Slime vs Rust `0dc706d` schema 5, 30m01s silent CoreAudio soak, `7,117,960 B` v0.3 Linux kit). The v0.2.0 comparison reference remains `70c5170`.
