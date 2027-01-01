# P08 Evidence · Build for the Machine the User Names

- **Order:** `P08` (unblocks `D06`, `P09`, `X02`, `L12`, `Y05`, `Z04`)
- **Branch:** `v0.1.0/work/P08-build-for-the-machine-the-user-names`
- **Base revision:** `3d95e7e8dfe5f7b96f0f4694e4e22a91d7f9e92b` (`origin/v0.1.0/integration`)
- **Verification host:** macOS ARM64 (`Darwin 27.3.0 arm64`, `rustc 1.100.1`, Homebrew `clang 23.1.8`, Homebrew `LLD 23.1.8`, `CARGO_BUILD_JOBS=2 nice -n 10`, `92%` free RAM, `5.28 GB` swap)

## Deliverables

1. **Target descriptor matrix (`crates/slime-llvm/src/targets/` & `docs/v0.1.0/evidence/orders/P08/target-matrix.json`):**
   - `29` registered target descriptors covering x86-64, ARM64, RISC-V 64/32, ARM32/Thumb, Wasm32/WASI/Wasm64, Linux glibc/musl, Windows MSVC/MinGW, macOS, iOS, Android, FreeBSD, and planned Xtensa (`xtensa-esp32-none-elf`, `xtensa-esp32s3-none-elf`).
   - Support tiers: `tier1=6`, `tier2=7`, `tier3=14`, `planned=2`.
   - `usize` rules: `W32=12` (`slime-usize-w32-v1`), `W64=17` (`slime-usize-w64-v1`).
   - Fields per descriptor: `id`, `triple`, `aliases`, `arch`, `os`, `env`, `tier`, `data_layout`, `runtime_id`, `linker`, `sdk_hint`, `cpu_feature_min`, `debug_format`, `profiler`, `usize_rule`, `default_link_mode`, `supports_static_exe`, `supports_dynamic_exe`, `exe_ext`, `shared_lib_ext`, `static_lib_ext`, `pic_default`, `emulated_tls`, `capabilities` (13 flags), and `backend_plan_doc`.
2. **Written specifications:**
   - [usize-width-rule.md](usize-width-rule.md) — normative `usize` rule per target width (`slime-usize-w32-v1` / `slime-usize-w64-v1`).
   - [xtensa-backend-plan.md](xtensa-backend-plan.md) — explicit backend plan for ESP32 (LX6) and ESP32-S3 (LX7) kept at `tier: "planned"`.
3. **Static/dynamic linking, cross-target diagnostics, and reproducibility wiring:**
   - `crates/slime-llvm/src/targets/diagnostics.rs`: structured diagnostics (`P08_UNKNOWN_TARGET`, `P08_PLANNED_TARGET`, `P08_STATIC_LINK_UNSUPPORTED`, `P08_DYNAMIC_LINK_UNSUPPORTED`, `P08_CAPABILITY_UNSUPPORTED`, `P08_CROSS_HTTP_FFI_UNSUPPORTED`, `P08_MISSING_TOOLCHAIN`).
   - `crates/slime-llvm/src/targets/repro.rs`: `-fno-ident`, `-ffile-prefix-map`/`-fdebug-prefix-map`, ELF `-Wl,--build-id=none`, `-static`, Windows MSVC `-Wl,/Brepro`, MinGW `-Wl,--no-insert-timestamp`, macOS release `-Wl,-S` (retaining `LC_UUID` because modern macOS `dyld` rejects executables without it), `sanitize_env_for_repro()` (`ZERO_AR_DATE=1`, `LC_ALL=C`, `TZ=UTC`, `SOURCE_DATE_EPOCH=0`), and `check_path_leak()`.
   - `crates/slime-llvm/src/driver.rs`, `discovery.rs`, `wasm.rs`, and `crates/slime-cli/src/commands/build/mod.rs`: `compile_native_with_link_mode`, expanded cross-GCC/cross-strip lookup (`musl`, `riscv64/32`, `armv7`, `aarch64-w64-mingw32`), fixed cross `--lib` math triple bug (`None` -> `is_cross_target.then_some(...)`), sanitized trap-message source paths (`sanitize_trap_sources`), and immediate `resolve_target` check on `--target-triple`.
   - Note on macOS `LC_UUID`: an initial draft added `-Wl,-no_uuid` on macOS release builds; `recorded_heap` caught `dyld: missing LC_UUID load command`. Removed `-Wl,-no_uuid`; `ld64` computes `LC_UUID` deterministically from the linked output, proven below by byte-identical rebuilds.
   - Note on RISC-V triples & Windows ARM64 datalayout: empirical Clang 23 cross-checking caught `DL_AARCH64_COFF` drift and confirmed Clang 23 expects `riscv64-unknown-linux-gnu` / `riscv64-unknown-linux-musl` / `riscv32-unknown-linux-gnu` / `riscv32-unknown-none-elf` (kept `riscv64gc-*` / `riscv32imac-*` as aliases). Re-checked: `27/27` non-planned triples match Clang 23 byte-for-byte.
4. **Reproducible provenance & declared build graph (`crates/slime-cli/src/native_output/{provenance,build_graph}.rs`):**
   - Writes leak-checked `.slime-native/<stem>.provenance.json` on every `slime build` (inside `.slime-native/`, zero extra shipped files or `B05` sidecar impact, zero `golden/commands/build/json.txt` changes).
   - Separates `signing_variance` from `unsigned_payload`.
   - Validates optional `slime.graph.json` (non-empty `nodes`, additive-only features case-insensitively, cycle detection, normalized relative POSIX paths, registered enabled targets + `validate_link_mode`, canonical deduplicated triples, and host-independent **SHA-256** cache keys matching `tools/dist/build_graph.py` byte-for-byte).
   - Note: `graph_digest` currently seeds `env!("CARGO_PKG_VERSION")` (`"0.0.10"`) rather than a git/binary content fingerprint.
   - Note: `crates/slime-llvm/src/facts/target.rs:298` (`canonical_datalayout`, owned by `V02`) still returns `None` for `aarch64-pc-windows-msvc`, `freebsd`, `android`, `riscv32`, `armv7`, `thumb`, and `wasm64` until wired from `targets::lookup_target`.
   - Note: `crates/slime-cli/src/native_reuse.rs` still hashes `current_dir()` and `env::vars_os()` as a local-shell safety guard for `slime build --reuse`; left unchanged to preserve `B02` reuse soundness tests and tracked for Q09.
5. **Offline distribution tooling (`tools/dist/`):**
   - `tools/dist/target_descriptors.py` (single-source-of-truth emitter/validator, `check-repro` leak scanner, `signing-variance` recorder).
   - `tools/dist/build_graph.py` (standalone workspace DAG validator, digest, and `compare-roots` helper).
   - `tools/dist/package_toolchain.sh` now stages `share/slime/targets.json` inside offline toolchain archives.
   - `tools/dist/test_p08_dist.py` (`5/5 OK`).

## Real Bugs Caught & Fixed During Verification

1. **macOS `dyld` rejection with `-Wl,-no_uuid`:** caught by `driver::recorded_heap_test`; fixed by keeping `LC_UUID` while stripping `N_OSO` via `-Wl,-S`.
2. **`aarch64-pc-windows-msvc` datalayout drift:** caught by Clang 23 cross-check; aligned `DL_AARCH64_COFF` to `e-m:w-p270:32:32-p271:32:32-p272:64:64-p:64:64-i32:32-i64:64-i128:128-n32:64-S128-Fn32`.
3. **RISC-V canonical triple mismatch with Clang 23:** switched canonical triples to `riscv64-unknown-linux-{gnu,musl}` and `riscv32-unknown-{linux-gnu,none-elf}` (keeping `riscv64gc-*` / `riscv32imac-*` as aliases). Result: `27/27` non-planned triples match Clang 23.
4. **Cross `--lib` math object triple bug (`commands/build/mod.rs:829`):** passed `None` instead of `is_cross_target.then_some(opts.native_triple.as_str())`.
5. **Absolute host path leak inside release trap messages & C static libraries:** `commands/build/mod.rs` passed raw host `sources` into `trap_sources`, embedding `trap IntegerOverflow (1): /tmp/.../c_only.slime:1:37` inside `.o`/`.a` and non-constant release executables, plus omitted `repro_c_flags` on C library `clang_cmd`. Fixed via `sanitize_trap_sources` + `repro_c_flags` + `sanitize_env_for_repro`.
6. **Round 2 review fixes (`#1437`):** resolved Xtensa aliases (`esp32`, `xtensa-esp32`, `esp32s3`, `xtensa-esp32s3`) and unregistered triples (`P08_UNKNOWN_TARGET`) before `validate_for_triple`; fixed `canonical_arch_os_env` returning `"unknown"` for `wasm32-unknown-unknown`/`wasm64-unknown-unknown`; enforced `validate_link_mode` on `slime.graph.json` in both Rust & Python; unified Rust/Python `build_graph` on SHA-256 + non-empty `nodes` + case-insensitive non-additive check + canonical deduplicated triples; caught JSON-escaped `C:\\Users\\` leaks in `provenance.rs` & `target_descriptors.py`; forwarded `clang.get_envs()` in `runtime_objects.rs`; applied `sanitize_env_for_repro()` in `native_output.rs::archive()` and `commands/build/mod.rs` (`cli_main`/`window`); made `strip_native_binary` respect `musl` env; cleaned stale `-Wl,-no_uuid` comment in `driver.rs`.

## Verification Commands & Observed Results

```text
python3 -B tools/dist/target_descriptors.py verify docs/v0.1.0/evidence/orders/P08/target-matrix.json
  -> OK: 29 target descriptors verified
python3 -B tools/dist/test_p08_dist.py -v
  -> Ran 5 tests in 0.029s — OK
cargo test --locked --offline -p slime-llvm --lib --test p08_targets
  -> slime-llvm lib: 26 passed; 0 failed
  -> p08_targets:    5 passed; 0 failed
cargo test --locked --offline -p slime-lower --test pointer_width
  -> pointer_width:  4 passed; 0 failed
cargo test --locked --offline -p slime-cli --bin slime native_output
  -> native_output:  5 passed; 0 failed
cargo test --locked --offline -p slime-cli --test ticket24_cross_compile --test b02_review_reuse_adversarial --test b05_size_attribution
  -> ticket24_cross_compile:       6 passed; 0 failed
  -> b02_review_reuse_adversarial: 5 passed; 0 failed
  -> b05_size_attribution:         6 passed; 0 failed
cargo test --locked --offline -p slime-cli --test cli_command_goldens
  -> global_help_and_version_match_goldens: ok
  -> every_command_has_golden_help_and_output: FAILED (pre-existing untouched expand golden: memory_bytes 25192 vs 10084)
cargo clippy --locked --offline -p slime-llvm --no-deps --all-targets -- -D warnings
  -> 0 warnings, 0 errors
cargo clippy --locked --offline -p slime-cli --no-deps --all-targets -- -D warnings
  -> 0 warnings in all P08 files (1 pre-existing untouched lint: crates/slime-cli/src/v05_cli.rs:416 collapsible_match on rustc 1.100.1)
clang -target <triple> -S -emit-llvm -x c - -o - (27 non-planned triples)
  -> DATALAYOUT_ALL_MATCH=27/27
bash tools/check_docs_codeblocks.sh
  -> OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

### Twice-Identical Unsigned Rebuild Proof (Two Temp Roots, Distinct `HOME`, `TMPDIR`, `TZ=America/Chicago` vs `TZ=Asia/Tokyo`, `sleep 1`)

| Artifact | Size (bytes) | Build A == Build B SHA-256 | Ambient Path Leaks |
| --- | ---: | --- | --- |
| Native release executable (`arm64-apple-darwin`, live `trap IntegerOverflow (1): main.slime:1:37`) | `33,496` | `d8e9712320e6a67f3e487f757e062387c01dd2963ed77e970b7f28a31baaae3c` | `[]` |
| Web release `.wasm` (`wasm32-unknown-unknown`) | `113` | `4ce8843d62b983b6025e554ddf659882e6bf3a75a42b185aeea872108353706d` | `[]` |
| C static library object `libc_only.o` (`trap IntegerOverflow (1): c_only.slime:1:37`) | `776` | `df2c8311bd382ca1548dd7a062cae88dd6cfa8bd4d8928e5bc302a8f94647f55` | `[]` |
| C static library archive `libc_only.a` | `992` | `a8d656245dc2381e7db44393d1890aef2a90cf80e6979c6ac81d8153fabe93e8e` | `[]` |
| Provenance JSON (`main`, `c_only` C, `c_only` web, `p08_demo` w/ `slime.graph.json`) | — | `PROV_NAT_IDENTICAL=OK`, `PROV_C_IDENTICAL=OK`, `PROV_WEB_IDENTICAL=OK`, `PROV_PKG_IDENTICAL=OK` | `[]` |

Sample workspace provenance receipt (`p08_demo.provenance.json`):

```json
{
  "schema_version": 1,
  "recipe_sha256": "b5add64449bb6d35b06c4b559255ed35a583bda8e3e0b1c4fc39f44f50c15c0f",
  "graph_digest": "4b197112bc837bcf59a4fcb7ac91dbad22084dc4cf6781a0fcb91db0191a607e",
  "recipe": {"compiler_version":"0.0.10","cpu_feature_min":"apple-m1","data_layout":"e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-n32:64-S128-Fn32","debug_format":"dwarf4","features":[],"link_mode":"dynamic","linker":"ld64","opt_level":"-O3","profile":"release","runtime_id":"slime-rt-native+apple","source_tree_sha256":"725c63f48c0ea96ae6f82299f810b6c26740fc2de5da26a4ae3c43502d534af5","support_tier":"tier1","target_cpu":"generic","target_id":"macos-arm64","target_triple":"arm64-apple-darwin","usize_rule_id":"slime-usize-w64-v1","usize_width_bits":64},
  "unsigned_payload": {"name":"p08_demo","bytes":33496,"sha256":"1f0afa8154d4160b86461f1b8b0367ea940d647967e08150f4b7cdd64d6f3c9c"},
  "signing_variance": {"platform":"macos","signed":false,"identity_owner":"project-owner","algorithm":null,"signed_bytes":null,"signed_sha256":null,"notes":"unsigned payload; signing identity belongs to project owner"}
}
```

### Passing & Failing Controls

- **Passing control:** Native release (`argc=1 -> 1+41=42 -> exit 0`), unsigned rebuilds identical across distinct dirs/timezones, DWARF line table verified in `dwarfdump --debug-line main.dSYM` (`DWARF32` v4 referencing `main.slime`) and `nm` (`_add`, `_main`).
- **Signing variance control:** Unsigned `main` (`33,528 B`, `f4862efa...`) vs ad-hoc `codesign --force --sign -` copy (`33,488 B`, `accc1f0e...`, `delta_bytes: -40`) recorded separately via `tools/dist/target_descriptors.py signing-variance`.
- **Failing control (planned target):** `slime build ... --target native --target-triple xtensa-esp32-none-elf` fails immediately with:
  ```text
  error: [P08_PLANNED_TARGET] target `xtensa-esp32-none-elf`: backend is planned and not enabled in this compiler build
  hint: see backend plan at docs/v0.1.0/evidence/orders/P08/xtensa-backend-plan.md
  ```
- **Failing control (non-additive feature):** `slime.graph.json` containing `"!tls"` fails immediately with:
  ```text
  error: feature `!tls` violates additive-only rule (cannot negate or remove features)
  ```

## Applicable Scorecard Rows

| Row | Status for P08 | Notes |
| --- | --- | --- |
| A01 | Partial | Zero P08 defects; macOS ARM64 + Clang 23 datalayouts `27/27`; cross-OS runs remain open below. |
| A02 | Inherited | Ownership checker untouched. |
| A03 | Partial | `usize` W32/W64 rule enforced across descriptors and `pointer_width` `4/4`; per-target emulator/hardware conformance sweeps remain open. |
| A15 | Preserved | Provenance lives in `.slime-native/` (`0 B` shipped payload delta); `B05` `6/6` passed. |
| A16 | Preserved | `targets.json` adds ~2 KB gzip to toolchain archives (`< 15 MiB` / `< 10 MB`). |
| A19 | Inherited | No runtime perf regression; no changes to `facts/` or `emit.rs`. |
| A21 | Open | Physical machines & clean offline cross-host installs for every promised target remain open. |
| A24 | Partial | Target matrix, diagnostics, and declared graph ready; full multi-host offline clean-install campaign pending. |
| A25 | Inherited | Reproducible unsigned builds verified on macOS ARM64 + Wasm32 + C static library. |
| A26 | Partial | Unsupported targets (`xtensa`) and signing variance are explicit in diagnostics and provenance. |

## Open External Checks & Honest Unrun Gaps

- **Open external checks (`--open`):** `hardware: one real machine for each promised target; people: signing identities for Mac and Windows, which belong to the project owner`.
- **Unrun / raised-bar gaps (for `--missed` / owner decision):**
  - Only macOS ARM64 (`arm64-apple-darwin`), freestanding `wasm32-unknown-unknown`, and C static library (`.o`/`.a`) were built and executed end-to-end on this host; Linux GNU/musl (x86-64/ARM64), Windows MSVC/MinGW (x86-64/ARM64), macOS x86-64, iOS, Android, FreeBSD, RISC-V 64/32, ARM32/Thumb, WASI (`wasm32-wasip1`/`wasip2`), and `wasm64-unknown-unknown` were not executed on real hosts or emulators (no cross-sysroots/QEMU/SDKs installed; Boat banned and no cross-OS CI run for this branch yet).
  - One-download bundled cross-sysroots/linkers ("cross build needs no other installed tool") are not yet vendored; offline toolchains ship `targets.json` + runtime sources and report actionable SDK/sysroot hints (`P08_MISSING_TOOLCHAIN`).
  - Full Q09 bar ("every app built twice on different machines, folders and users; clean checkout with warm shared cache in < 5 s") was not run across separate machines; `crates/slime-cli/src/native_reuse.rs` still hashes `current_dir()` and `env::vars_os()` for local `--reuse` soundness.
  - Full `slime-cli` release archive build (`package_toolchain.sh --verify`) and Linux/Windows symbol-tool checks (`readelf`, `llvm-dwarfdump`, `objdump`, CodeView/PDB) were not executed locally on this macOS-only slot.
  - Pre-existing untouched `cli_command_goldens` `expand` mismatch (`memory_bytes: 25192 vs 10084`) and `v05_cli.rs:416` `collapsible_match` (`rustc 1.100.1`) remain outside P08 scope.

## Candidate #3 Offline Kit Byte Breakdown (`10,000,000 B` Decimal Budget Proof)

Measured on E2B `slime-linux-x64-v2` (`iowngtmr11sp5tn4oa7rd`, `E2B_EXIT=0`, auto-killed) for the compact Linux `x86_64` kit at `f646d649` (identical kit payload to Candidate #3 `f5646d35`) alongside Candidate #2 `macos-arm64` GH log `163753840364`. Zero waivers, zero edits to `pack_archive.py`, `package-kit.sh`, or `Cargo.toml`.

### Archive Totals vs `10,000,000 B` (`tools/dist/pack_archive.py:83`)

| Kit / Encoder | Exact Bytes | Delta vs `10 MB` |
| --- | ---: | ---: |
| Linux `x86_64` `gzip -9` (`f646d649`) | `14,159,304 B` | `+4,159,304 B` |
| Linux `x86_64` `libdeflate -12` (`f646d649`, shipped `kit-gzip.c`) | `13,707,015 B` | `+3,707,015 B` *(Cand #2 `dcf92ece`: `13,620,962 B`, `+86 KB` across 46 PRs)* |
| Linux `x86_64` `xz -9e` (reference only; breaks `.tar.gz` format) | `10,659,840 B` | `+659,840 B` |
| `macos-arm64` `libdeflate -12` (Cand #2 `dcf92ece`, no `lens`) | `11,395,625 B` | `+1,395,625 B` |

### Linux `x86_64` Component Breakdown (`35,175,149 B` raw / `14,144,550 B` summed `gzip -9`)

| Component | Raw Bytes | `gzip -9` Bytes | Share |
| --- | ---: | ---: | ---: |
| `bin/slime` (stripped, `lto=fat`, `cgu=1`, `opt-level=z` w/ `vm/tasks/math=3`, `syntax/check/lower/mir/db=s`) | `27,173,616` | `12,085,592` | `85.4%` |
| `share/lib` (`libslime_net_ffi.a`) | `2,606,044` | `540,149` | `3.8%` |
| `share/std` | `1,712,557` | `418,683` | `3.0%` |
| `share/runtime/DejaVuSans` (`DejaVuSans.ttf` + license) | `763,579` | `384,031` | `2.7%` |
| `share/runtime/slime-rt-clap` | `311,808` | `82,709` | `0.6%` |
| `share/lens` (`lens-embed.tar.gz` `61,343 B` + scripts; Linux-only) | `87,092` | `72,963` | `0.5%` |
| `share/runtime/{web,tasks,io,record,desktop,store,c,native,tls,checkpoint,app}` | `1,754,792` | `383,193` | `2.7%` |
| `share/{apps,contracts,packages,tools,examples,onboarding,bench,skills}` | `705,477` | `148,805` | `1.1%` |
| Top-level docs + `bin/slime-*` + `LICENSE` + `revision` | `60,184` | `28,425` | `0.2%` |

### Stripped `bin/slime` ELF Sections

| Section | Raw Bytes | `gzip -9` Bytes | Share of `bin/slime` |
| --- | ---: | ---: | ---: |
| `.text` | `19,916,501` | `9,081,431` | `75.1%` |
| `.rodata` *(upper-bounds all embedded `.gz`/LZSS blobs)* | `2,421,840` | `1,368,010` | `11.3%` |
| `.gcc_except_table` *(unwind)* | `959,404` | `678,442` | `5.6%` |
| `.eh_frame` + `.eh_frame_hdr` *(unwind)* | `2,424,524` | `765,957` | `6.3%` |
| `.rela.dyn` | `739,536` | `120,481` | `1.0%` |
| `.data.rel.ro` | `689,776` | `65,367` | `0.5%` |

*(Note: the `OUT_DIR` glob used depth 3 instead of Cargo 1.98's nested `build/<crate>/<hash>/out/` layout and printed `0 B`, so individual embedded blobs were not split out; `.rodata` total `gzip -9` is `1,368,010 B`.)*

### Owner Escalation Summary

- Deleting 100% of `share/`, `docs/`, `lens`, `DejaVuSans.ttf`, `std/`, and `libslime_net_ffi.a` still leaves `bin/slime` alone at `12.09 MB` `gzip -9` (`~11.7 MB` `libdeflate -12`), `+1.7–2.1 MB` over `10.00 MB`.
- Switching `linux-x86-kit.toml` `syntax/check/lower/mir/db` from `"s"` to `"z"` (matching `macos-kit.toml`) cannot bridge `-3.71 MB`.
- Even `xz -9e` (non-gzip) is `10,659,840 B` (`+660 KB` over `10.00 MB`).
- Even `panic="abort"` (which violates `tools/dist/package-kit.sh:42`'s unwind contract) removes at most `~1.44 MB` `gzip -9` (`13.71 -> ~12.27 MB` Linux; `11.40 -> ~9.96 MB` `macos-arm64`).
- Decision required: raise the compact SDK decimal budget (e.g. `15 MB` matching `standard`'s `15 MiB` in `tools/dist/compare_toolchains.py:13`) or split backends (`cranelift`/`naga`/etc.) into optional downloads.

## Addendum — Real Multi-Node `slime.graph.json` Execution & Shared Warm Cache

**Base:** `v0.1.0/integration` (`4f53d7fa530bb4370cc6019ffc4c313c5e7d0684`, merged with latest `origin/v0.1.0/integration` before PR). **Host:** macOS `arm64` (`Darwin arm64`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, LLVM/Clang `23.1.8`, Python `3.15.3`, Node `v26.15.1`.

### Changes

- **`crates/slime-cli/src/native_output/build_graph.rs`:** upgraded `slime.graph.json` from validate/digest-only to real topological execution via `execute_graph` and `cmd_build_graph`, honoring `SLIME_BUILD_CACHE` or `<workspace>/.slime-cache/graph-v1`:
  - Verifies declared `input_sha256` against deterministic tree SHA-256 (`workspace_node_sha256`) before running any node.
  - Rejects path-traversal `node.id` values (`validate_node_id`), unsafe `rel_path`, cycles, missing deps, non-additive features, and unsupported target/link-mode combinations.
  - Executes `foreign_lib` (compiles all `.c` files in the node dir with sanitized reproducible env and deterministic archiver), `package` (dispatches `current_exe() build` with target triple, profile, link mode, expanded features, `--offline`/`--locked`, and restores/cleans any auto-generated `slime.lock` so declared source trees remain read-only across repeated builds), `test` (dispatches `current_exe() test`), and `bundle` (writes deterministic JSON manifest of dependency cache keys, SHA-256 digests, and byte sizes).
  - Resolves `default_artifact_name` from `TargetDescriptor::os` (`Os::Browser | Os::Wasi` -> `.wasm`, `Os::Windows` -> `.exe`) so `wasm32-unknown-unknown` packages emit `<id>.wasm`.
  - Validates cached `payload` bytes against stored `sha256` on every hit and fails closed on corruption.
- **`crates/slime-cli/src/commands/build/mod.rs`:** dispatches `slime build <dir>/slime.graph.json [--out DIR] [--json] [--offline] [--locked]` to `cmd_build_graph` without modifying `COMMAND.help`, `COMMAND.options`, or `crates/slime-cli/tests/golden/`.
- **`crates/slime-cli/tests/p08_d06_graph_and_solver.rs`:** end-to-end 5-node workspace test (`codec`, `sibling`, `demo-app` wasm32, `demo-test`, `demo-bundle`) proving cold build (`0/5` hits), clean second checkout warm cache (`5/5` hits, byte-identical `.wasm` and bundle manifest), stale `input_sha256` rejection, single-input invalidation (`sibling` hit, 4 dependents rebuilt), cycle rejection, and deterministic active-entry cache-payload tamper rejection.

### Measured Commands & Results

```sh
cargo test --locked --offline -p slime-cli --bin slime -- build_graph
# 2 passed; 0 failed (0.00s)

cargo test --locked --offline -p slime-cli --test p08_d06_graph_and_solver
# 2 passed; 0 failed (6.36s incl. D06 active mod/when_expr ledger test)

cargo test --locked --offline -p slime-cli --test p08_review_adversarial
# 6 passed; 0 failed (41.53s)

cargo test --locked --offline -p slime-llvm --test p08_targets --test p08_review_adversarial --no-fail-fast
# p08_review_adversarial: 4 passed; 0 failed (1.27s); p08_targets: 5 passed; 0 failed (0.00s)

cargo test --locked --offline -p slime-cli --test cli_command_goldens
# 2 passed; 0 failed (6.89s)

cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test p08_d06_graph_and_solver --test d06_cli_and_size_ledger --test p08_review_adversarial --test d06_review_adversarial -- -D warnings
# 0 warnings, 0 errors (zero runtime/ or golden/ edits)
```

5-node `slime build slime.graph.json --json` timings (`graph_digest=89dee154996f41a4c0886242fd57b2d7b401e1d8c71a40c0618c8f913544f212`, `codec=728 B`, `demo-app=141 B`, `demo-test=81 B`, `sibling=736 B`, `demo-bundle=1,012 B`):

| Run | Cache Hits / Misses | Total Time | Notes |
| --- | --- | ---: | --- |
| Cold (`ws1`) | `0 / 5` | `392 ms` | Builds all 5 nodes from scratch |
| Warm clean checkout (`ws2`) | `5 / 5` | `23 ms` | Byte-identical `sha256` & `cache_key` for every node |
| Warm repeat (`ws1`) | `5 / 5` | `6 ms` | Proves `slime.lock` restore preserves `input_sha256` |

### Still Open

- Cross-OS native linking/execution across non-macOS hosts, bundled cross-sysroots, cross-machine remote cache sharing, and owner Mac/Windows signing identities remain open as recorded above.

## Addendum — Wave 1D (`v0.1.0/feat/w1d-backend-m02-v04-t07-v02-b05`)

- **Confirmed complete on `origin/v0.1.0/integration`:** `canonical_datalayout` (`crates/slime-llvm/src/facts/target.rs:298-345`) already covers all **27/27 enabled target descriptors** (including `aarch64-pc-windows-msvc`, `freebsd`, `android`, `riscv32`, `armv7`, `thumb`, `wasm64`), while the 2 `Planned` Xtensa descriptors intentionally return `None`.
- **Verified (`Darwin arm64`):** `cargo test --locked --offline -p slime-llvm --test p08_targets` **5/5 ok** (`0.00s`).
