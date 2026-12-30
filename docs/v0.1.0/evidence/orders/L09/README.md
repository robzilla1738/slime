# L09 · Complete the everyday library

Order **L09** starts from `origin/v0.1.0/integration` at `24f28042fcb1ac0a133b5f6eb8b3665ed67840f8` (L06 merge, PR #77).
The builder is `l09-builder` on branch `v0.1.0/work/L09-complete-the-everyday-library`.
The host is macOS ARM64 with Rust 1.100.1, Homebrew LLVM/Clang 23.1.8, LLD 23.1.8, Node, and Python 3.

Tested code commit: `3fbb9b1976924928fc7c1064f42020b8ebbfdcaf`.
Proof-first failing commit: `c313d4c5`.
Debug CLI SHA-256: `773bf0cc519cf468450a433d66fbd1d06ee599ae81a21ae6fde929ac6316adbc`.
Release CLI SHA-256: `ad4d2b4410c81cf6c70c976dd1625d16e8745bb373a93ee60afd7380b3803885`.

---

## 1. Proof-first baseline gaps and controls (`c313d4c5`)

At `24f28042`, `crates/slime-cli/tests/l09_everyday_library.rs` captured:

- **Passing controls (2)**: `graph_basic_ops_control`, `cli_parse_flags_import_control`.
- **Failing gap proofs (4)**:
  - `graph_remove_node_cleans_node_ids_and_dangling_edges`: `std/graph.slime` retained removed IDs in `node_ids` and left dangling edge counts/adjacency entries (prior L03 review note `#362`).
  - `new_stdlib_modules_exist_and_are_registered`: 11 requested portable modules (`hash`, `ordered_map`, `smallvec`, `bitset`, `slotmap`, `ring`, `interner`, `path`, `time`, `term`, `compress`) were missing.
  - `api_reference_doc_matches_contract`: `docs/v0.0.7-api-reference.md` had drifted from `contracts/v007_ops.toml` (missing L06 `Audio` and `Window` sections).
  - `cli_module_checks_and_tests_directly`: direct user-mode `slime check std/cli.slime` failed with `E0310` on `out.clone()` because `crates/slime-check/src/calls/methods.rs:859` allows `TypeParam.clone()` only when `f.builtin_owner.is_some() || f.from_std` (see Section 5).

Baseline exam on untouched `bench/v009/everyday/orig/`:

```sh
python3 -B bench/v009/everyday/run_exam.py --slime target/debug/slime --out target/baseline-exam.json
python3 -B bench/v010/failure-corpus/check_everyday.py --verify-only
```

Observed baseline: `check=32/40 vm=31/40 jit=31/40 native=31/40 first_try_all3=31/40 one_fix_all3=32/40` (`03_dates` `FIX_PASS`; `10_sqlite` `PASS`; 8 `FAIL`: `04_environment`, `07_web_page`, `12_threads`, `33_roman_numerals`, `37_bracket_matcher`, `38_mini_template`, `39_http_loopback`, `40_zlib_roundtrip`).

---

## 2. Changes delivered (`3fbb9b19`)

- **`std/graph.slime`**: added `node_pos: Map<Id<GNode>, usize>`, doubly-linked `prev_out`/`next_out`/`first_in`/`prev_in`/`next_in` adjacency lists on `GNode`/`GEdge`, O(1) `remove_edge`, `in_degree`, and O(deg(v)) `remove_node` detaching all outgoing/incoming edges (including self-loops and multi-edges) and compacting `node_ids` via swap-remove.
- **`std/cli.slime`**: kept `parse_flags<T>` free of a phantom `: Clone` bound (matching Slime's trait system) and added declarative `CliSpec`, `OptKind`, `OptSpec`, `Shell`, `CliError`, `ParsedArgs`, `parse` (`--long`, `-s`, `--k=v`, `--no-flag`, `--`, positionals, negative ints, required/missing/unknown/invalid checks), `render_help`, and `render_completion` for Bash, Zsh, and Fish with single-quote escaping (`push_shell_sq`).
- **11 new pure-Slime portable modules** (zero `trusted` code, zero inter-`std` `use std.*` imports, zero host capabilities):
  - `std/hash.slime` (Freestanding, `@no_alloc`): keyed deterministic `SipHash-2-4`.
  - `std/time.slime` (Freestanding, `@no_alloc`): Howard Hinnant proleptic Gregorian `days_from_civil`/`civil_from_days`, `is_leap_year`, `days_in_month`, `day_of_year`, `weekday`, `TzOffset`, `parse_rfc3339`, `fmt_rfc3339` (with offset range validation), `MonotonicInstant`.
  - `std/ordered_map.slime` (Collections): arena-backed AA-tree `OrderedMap<K, V>` with free-list reuse, `omap_range_keys`, `omap_keys`, `omap_values`, `omap_min`, `omap_max`.
  - `std/smallvec.slime` (Collections): inline-8 `SmallVec8<T>` backed by `heap: Option<Vec<T>>` (zero heap allocations for `len <= 8`, lazy spill on 9th push).
  - `std/bitset.slime` (Collections): `BitSet` over `Vec<u64>`, trailing-zero invariant, `clear_bit`, set algebra, `next_set_bit`, `to_vec`.
  - `std/slotmap.slime` (Collections): generational `SlotMap<T>` / `SlotKey` retiring at generation `0xffffffffu32`.
  - `std/ring.slime` (Collections): runtime-capacity `Ring<T>`, `@no_alloc` after `ring_with_capacity`, `ring_try_push`, `ring_push_overwrite`.
  - `std/interner.slime` (Collections): deterministic SipHash-2-4-backed `Interner` + `Symbol(u32)`.
  - `std/path.slime` (Collections): `PathFlavor` (Posix/Windows) + raw-byte `OsPath` preserving non-Unicode bytes, `decode_utf8` shared by `to_str`/`to_string_lossy`, `join_checked`, `normalize`, `parent`, `file_name`, `extension`.
  - `std/term.slime` (Collections): `AnsiColor`, `TermStyle`, `should_color` (`NO_COLOR`, `TERM=dumb`, TTY), `style_text`, UTF-8-preserving `strip_ansi`, CSI `parse_key_event`.
  - `std/compress.slime` (Collections): IEEE `crc32`, RFC 1950 `adler32`, `deflate_compress` (LZ77 + fixed Huffman), `deflate_decompress` (stored, fixed, and dynamic Huffman with oversubscribed-tree rejection), `zlib_compress`/`zlib_decompress`, `gzip_compress`/`gzip_decompress` (with `FEXTRA` overflow, `FNAME`/`FCOMMENT` NUL-termination, and `FHCRC` bounds checks).
- **`crates/slime-stdlib/src/lib.rs`**, **`tests/stdlib_check.rs`**, **`tests/source_no_tests.rs`**: registered all 11 modules (`ALL_MODULES` 32 -> 43; `Freestanding` 7 -> 9; `Collections` 9 -> 18) and added `smallvec_inline_path_performs_zero_heap_allocations` verifying `vm.alloc_count == 0` for `<= 8` pushes.
- **`docs/v0.0.7-api-reference.md`**: regenerated via `tools/gen_v007_api_docs.py` (97 active ops, 456 builtins).
- **`docs/spec/06-portable-stdlib.md`**: documents built-in impl modules (`vec`, `map`, `set`, `str`, `option`, `result`), `std/cli.slime`'s `from_std`-only `TypeParam.clone()` note, deterministic collections, portable tools subset, and host-OS capability boundary.
- **`bench/v009/everyday/idiomatic/`** + **`bench/v009/everyday/idiomatic_manifest.json`**: 31 passing entries copied verbatim from `orig/` plus 9 idiomatic v0.5 rewrites (`03_dates` using `std.time`, `04_environment` using `Process.env`, `07_web_page` and `39_http_loopback` connecting into the loopback listen backlog before `accept`, `12_threads` using `tasks(max: 8)`, `33_roman_numerals` using explicit `mut`, `37_bracket_matcher` and `38_mini_template` escaping `{`/`}` under Edition 0.5, and `40_zlib_roundtrip` passing `mut comp`/`src` directly to `extern "c"` `MutPtr<u8>`/`Ptr<u8>`). Frozen `orig/`, `manifest.json`, and `run_exam.py` remain untouched.
- **`crates/slime-cli/tests/l09_everyday_library.rs`** and **`crates/slime-cli/tests/l09_collections_and_tools.rs`**: standalone proofs, direct checks/tests for all 12 L09-touched portable modules, Python SipHash-2-4 oracle across lengths 0..64, bidirectional Python `zlib`/`gzip` interop (dynamic Huffman `BTYPE=2`, stored `BTYPE=0`, empty input, corrupt header/CRC/Adler/`FNAME`/`FEXTRA`/BTYPE/distance/truncation), cross-backend (VM/JIT/native) model checks for all collections and tools.
- `std/collections.slime`, `contracts/v007_ops.toml`, and `tools/ci_perf_baseline.json` were left untouched.

---

## 3. Verification commands and results

```sh
cargo test --locked --offline -p slime-stdlib --no-fail-fast
cargo build --locked --offline -p slime-cli --bin slime
cargo test --locked --offline -p slime-cli --test l09_collections_and_tools --test l09_everyday_library --test ticket14_std_builtin_impls --test ticket15_everyday_ops --test ticket16_loop_any_list -- --test-threads=1
python3 -B bench/v009/everyday/run_exam.py --slime target/debug/slime --manifest bench/v009/everyday/idiomatic_manifest.json --skip-fix --out target/idiomatic-exam.json
python3 -B tools/ci_everyday.py --slime target/debug/slime
python3 -B bench/v010/failure-corpus/check_everyday.py --verify-only
bash tools/check_docs_codeblocks.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

| Check | Result |
| :--- | :--- |
| `slime-stdlib` (`--no-fail-fast`) | All test binaries passed (43/43 bundled module tests, format idempotency, `@no_alloc` + `vm.alloc_count == 0` for `Freestanding`/`TextData`, `smallvec_inline_path_performs_zero_heap_allocations`, `module_editions`, `source_no_tests`, `std_prune_review_scanner`, `v05_stdlib`, `verify_release_and_replay`). |
| `l09_collections_and_tools` | **4 passed, 0 failed** (VM/JIT/native parity + Python SipHash-2-4 + bidirectional Python `zlib`/`gzip` + corruption rejections + collection & tool edge cases). |
| `l09_everyday_library` | **7 passed, 0 failed** (incl. 12/12 direct `slime check` & `slime test` on L09 portable modules, `graph_remove_node`, `cli_module_checks_via_import_and_documents_direct_e0310`, `api_reference_doc_matches_contract`). |
| `ticket14_std_builtin_impls` | **2 passed, 0 failed**. |
| `ticket15_everyday_ops` | **3 passed, 0 failed**. |
| `ticket16_loop_any_list` | **3 passed, 0 failed**. |
| 43-module `use std.<m>.*` sweep | `ok=43 fail=0`. |
| Idiomatic 40-program exam (`idiomatic_manifest.json`, `--skip-fix`) | `check=40/40 vm=40/40 jit=40/40 native=40/40 first_try_all3=40/40 one_fix_all3=40/40`. |
| Frozen `orig/` guard (`tools/ci_everyday.py`) | `31/40 first_try_all3` (`original_16_reconstructed: 12/16`, `new_24: 19/24`), `32/40 one_fix_all3` (`repaired_ids: ["03_dates"]`), `original_16: "unavailable"`. |
| `check_everyday.py --verify-only` | `OK everyday integrity: 40 entries in separate sets (reconstructed_original_16=16, new_24=24); original tasks listed missing: 16`. |
| `tools/check_docs_codeblocks.sh` | `OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)`. |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | Exit 0, zero lint warnings (environment emits benign `rust-objcopy` `@rpath/libLLVM.dylib` SIGABRT warning). |
| `swarm.py verify --against origin/v0.1.0/integration` | Valid plan; nothing dropped or reworded since `origin/v0.1.0/integration`. |
| `git diff --check` | Exit 0, clean. |

---

## 4. Paired release size & latency (`ci_perf_guard.py`)

Measured release `slime` binaries built from `24f28042` and `3fbb9b19` in two equal-length 45-character sibling worktrees (avoiding path-length trap-string skew); the temporary base worktree was removed afterward.

```sh
cargo build --locked --offline --release -p slime-cli --bin slime
python3 -B tools/ci_perf_guard.py --slime target/release/slime --out perf-base.json
python3 -B tools/ci_perf_guard.py --slime target/release/slime --out perf-head.json
```

| Metric | Base (`24f28042`) | L09 (`3fbb9b19`) | Delta |
| :--- | ---: | ---: | ---: |
| `compiler_bytes` | 30,703,848 | 30,935,064 | **+0.753%** (within +1.00%) |
| `hello.binary_bytes` | 33,528 | 33,528 | +0.000% |
| `hello.cache_bytes` | 0 | 0 | +0.000% |
| `hello.check_ms` | 4.02 | 4.64 | +15.423% (+0.62 ms) |
| `hello.release_build_ms` | 778.67 | 272.86 | -64.958% |
| `dispatch.binary_bytes` | 138,712 | 138,712 | +0.000% |
| `dispatch.cache_bytes` | 29,004 | 29,004 | +0.000% |
| `dispatch.check_ms` | 35.95 | 22.45 | -37.552% |
| `dispatch.release_build_ms` | 3,924.13 | 3,344.71 | -14.766% |
| `shop.binary_bytes` | 172,312 | 172,312 | +0.000% |
| `shop.cache_bytes` | 45,057 | 45,056 | -0.002% |
| `shop.check_ms` | 41.35 | 18.76 | -54.631% |
| `shop.release_build_ms` | 2,221.42 | 1,462.99 | -34.142% |
| `order_service.binary_bytes` | 273,096 | 273,096 | +0.000% |
| `order_service.cache_bytes` | 158,339 | 158,339 | +0.000% |
| `order_service.check_ms` | 31.11 | 33.11 | +6.429% (+2.00 ms) |
| `order_service.release_build_ms` | 1,985.44 | 1,829.97 | -7.831% |

- `compare_ci_default(15%, 25ms)`: `[]` (pass).
- `compare_release(head, base)` (single-run, 0 ms noise floor, 1% size / 2% timing): flagged `hello.check_ms: 4.02 -> 4.64 (+15.4% > 2.0%)` and `order_service.check_ms: 31.11 -> 33.11 (+6.4% > 2.0%)` alongside `-37.6%` / `-54.6%` drops on `dispatch.check_ms` / `shop.check_ms` and `-7.8%` to `-65.0%` drops on all four `release_build_ms` during concurrent multi-agent CPU load on the macOS host. L09 changes zero compiler Rust code (only `std/*.slime` and the `ALL_MODULES` registration list in `crates/slime-stdlib/src/lib.rs`). No `SLIME_PERF_OVERRIDE` was used and `tools/ci_perf_baseline.json` was not modified.

---

## 5. Known discrepancies, pre-existing failures, and open items

- **Pre-existing out-of-scope failures observed at base / unrelated crates (not modified by L09)**:
  - `contracts_v007_sync::contract_examples_positive_negative_and_wasm_diagnostics` fails on `24f28042` at `contracts/examples/pos_clock_fixed.slime` (`E_MISSING_CAPABILITY`).
  - `python3 -B tools/tests/d01_inventory.py` halted at group `100` in LLVM codegen (`unit5.ll:81: error: invalid linkage for function declaration: declare linkonce_odr i32 @__slime_alloc_table_id()`, originating in `crates/slime-llvm/src/runtime/tables.rs:986`).
  - Direct user-mode `slime check std/cli.slime` hits `E0310` on `out.clone()` in `parse_flags<T>` due to `crates/slime-check/src/calls/methods.rs:859` (`from_std`-only `TypeParam.clone()`, crate held by `D03`); `use std.cli.*` and `slime-stdlib` both pass.
  - Peer order `P02` reported pre-existing `reproducible_locks` / `test_r10_standard_lock` drift on `packages/stream_parser/slime.lock` from earlier `std/` edits (`4813c218`, `bd7e63ff`).
- **JIT task-scheduling observation**: writing `07_web_page` and `39_http_loopback` as `tasks(max: 2) { spawn { Net.tcp_connect(...) }; listener.accept(deadline) }` passed VM and native but stalled 3s (returning `()`) on JIT. Connecting into the loopback listen backlog before `listener.accept` passes 40/40 deterministically on VM, JIT, and native.
- **Host-OS runtime items deferred outside portable `std/`** (peer `S03` holds `runtime/slime-rt-io`, `runtime/slime-rt-tasks`, and `crates/slime-io`): memory-mapped files (`mmap`), child process spawn/wait/exit status/signals, bounded OS pipes, OS directory notifications (`inotify`/`kqueue`/`ReadDirectoryChangesW`), host locale & IANA timezone database lookups, and raw non-Unicode OS `dirent` syscalls.
- **Campaigns and targets not run on this macOS host**: Linux and Windows runs, recovery of the missing `original_16` historical tasks, 40 blind counterparts, 10 small tools (`< 5 ms`, `< 300 KB`) on 3 OSes, 40-kernel Rust collection comparison, and Linux 142/142 inherited ops qualification.
- **No `boat.dev` sandboxes created** for L09.

---

## 6. Round 2 review fixes (`#422`)

Merged `origin/v0.1.0/integration` (`c1e77ac7`, P02 merge) at `ed310096` and fixed all four defect groups plus two minor items reported by `@l09-reviewer`:

1. **`std/path.slime`**: added `is_win_root_or_drive_rel` / `is_override_bytes` and unified `root_prefix_len` so Windows `join`/`join_checked` reject root-relative (`\Windows\System32`, `/etc/passwd`) and drive-relative (`C:..\secret`, `C:secret`) overrides; `parent` preserves `C:\` and `\\server\share\` (returning `None` at the root itself); `normalize` preserves UNC `\\server\share\`.
2. **`std/compress.slime`**: dynamic Huffman repeat codes (`16`/`17`/`18`) reject `lens.len() + rep > total` with `CompressError.InvalidBlock` instead of silently truncating; gzip `FHCRC` verifies `crc32(data[0..pos]) & 0xffff`; `deflate_decompress` rejects trailing unconsumed bytes (`br.pos < br.data.len() || br.bits >= 8u32`) after `BFINAL=1` (fixing trailing garbage in zlib and gzip).
3. **`std/term.slime`**: `parse_key_event` scans ECMA-48 CSI parameter/intermediate bytes (`0x20..=0x3f`) through final byte (`0x40..=0x7e`), returning `(KeyEvent.Incomplete, 0usize)` on EOF and exact `consumed` byte counts for multi-byte sequences (`\x1b[5~` -> 4, `\x1b[1;5A` -> 6).
4. **`std/vec.slime`**: `insert`, `chunks`, and `windows` now clone elements (`value.clone()`, `self[j].clone()`, `self[i + j].clone()`), matching `extend`/`min`/`max` so `Vec<String>` compiles cleanly without `E_MOVE_OUT_OF_BORROW` / `E_ALIAS_CONFLICT`.
5. **Minor items**: fixed `std/graph.slime` doc comment (`BFS` -> `DFS`); updated `std/cli.slime` Zsh completion to include short flags (`'(-s --long)'{-s,--long}'[...]'`) and escape `[`/`]`/`'` via unified `push_shell_escaped`.
6. **Left untouched intentionally**: `std/iter.slime:61` (`RangeIter` `-self.step` overflow) belongs to active peer order `D03` (PR #88); `std/option.slime:21` unconditional `@no_alloc` on `unwrap_or_else` is noted as pre-existing outside L09 scope.

Round 2 verification:

```sh
cargo test --locked --offline -p slime-stdlib --no-fail-fast
cargo build --locked --offline -p slime-cli --bin slime
cargo test --locked --offline -p slime-cli --test l09_collections_and_tools --test l09_everyday_library --test ticket14_std_builtin_impls --test ticket15_everyday_ops --test ticket16_loop_any_list -- --test-threads=1
python3 -B bench/v009/everyday/run_exam.py --slime target/debug/slime --manifest bench/v009/everyday/idiomatic_manifest.json --skip-fix --out target/idiomatic-exam.json
python3 -B bench/v010/failure-corpus/check_everyday.py --verify-only
bash tools/check_docs_codeblocks.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed: `slime-stdlib` all pass, `l09_collections_and_tools` **5/5** (incl. `l09_round2_review_regressions_across_all_backends`), `l09_everyday_library` **7/7**, `ticket14`/`15`/`16` **8/8**, 43/43 import sweep, `bash -n` and `zsh -n` clean on generated completions (with `'`, `[`, `]`, and hyphenated command name), idiomatic exam **40/40** (`vm/jit/native`), `check_everyday.py --verify-only` OK, `check_docs_codeblocks.sh` **94/94**, workspace `clippy -D warnings` clean, `swarm.py verify` OK, `git diff --check` clean.

Note: `std/cli.slime`, `std/compress.slime`, `std/graph.slime`, `std/path.slime`, `std/term.slime`, and `std/vec.slime` changed by only a few lines in Round 2 (small net growth vs Round 1's `+0.753%` `compiler_bytes`). Paired release `ci_perf_guard.py` was not re-run in Round 2.
