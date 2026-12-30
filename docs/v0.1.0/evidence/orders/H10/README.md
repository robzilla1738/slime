# H10 evidence — Split the native backend

## Result

The LLVM native backend in `crates/slime-llvm/` is split into the six
ownership directories `ops/`, `facts/`, `simd/`, `profile/`, `calls/` and
`runtime/`, each with its own `mod.rs` entry, and no file in the crate is over
1,500 lines. The change moves code, visibility markers and imports; it adds no
stub, fallback, weakened check or behavior change.

- Object-comparison base revision: `origin/v0.1.0/integration`
  `4cc90f0be8d6851fd5decbd9e62a69d388bea7fd` (merged into the work branch at
  `85eb311f`).
- Submitted merge revision: `origin/v0.1.0/integration`
  `3d0dca12b504af23994f5f674a8b4f2900856fd9` (merged at `fae7fd45`). Between
  `277f87ad` and `3d0dca12` there are no changes under `crates/slime-llvm/src`
  or `crates/slime-llvm/tests`; the runtime change is
  `runtime/slime-rt-tasks/slime_tasks.c` (fiber-swap recording flush) plus its
  node test. After the merge the focused reruns passed:
  `h10_split_layout` 1/1, `differential` 15/15, `t12b_concurrency_llvm` 3/3,
  and the R19 fiber-flush node test 2/2. The earlier `4cc90f0b..277f87ad`
  merge had passed `t18_asin_acos_parity` 2/2, `h10_split_layout` 1/1, and the
  R19 MinGW + harness node tests 4/4. Review nit fix: removed the three
  trailing blank lines at EOF in `tests/differential/{modules,tests_a,tests_b}.rs`
  so `git diff --check 3d0dca12...HEAD` is clean; no assertions changed.
- Code commit: `83cffd73a2983936c9517028ad7b22776d986884`
  (`H10: split the native backend into ops, facts, simd, profile, calls and runtime`).
- Work branch: `v0.1.0/work/H10-split-the-native-backend`.
- The submitted commit is the evidence commit on top of the merge of
  `3d0dca12` (recorded by `swarm.py submit` and the draft PR). It contains only
  the evidence files.

## Machine and tools

- Host: `BGM-D9NM7V4QQX`, macOS 27.3.1, arm64, 18 logical CPUs.
- `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`.
- Homebrew `clang 23.1.8`, `LLVM 23.1.8` (`wasm-ld`, `llc`, `opt`),
  `wasm-objdump 1.0.42`, `wat2wasm 1.0.42`.
- Node `v26.15.1`, Python `3.15.3`, Git `2.56.1`.

All cargo commands used `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`.

## Failing control (before) and structural check (after)

Before the split, five files exceeded the 1,500-line limit on the base
revision:

| File | Lines before | Lines after |
| --- | ---: | ---: |
| `src/emit.rs` | 9,744 | 388 |
| `tests/differential.rs` | 3,003 | split into 5 files (max 904) |
| `src/slice_dom.rs` | 2,124 | split into 3 files (max 1,039) |
| `src/cap_emit.rs` | 2,086 | split into 3 files (max 1,180) |
| `src/driver.rs` | 2,043 | 1,066, with helpers under `runtime/driver/` |

After the split, the largest file in the crate is
`src/runtime/table_retain.rs` at 1,471 lines; the largest source file is
1,471 lines and the largest test file is `tests/codegen_opt.rs` at 1,416
lines. The six directories contain: `ops/` 12 files / 7,182 lines,
`facts/` 8 / 3,299, `simd/` 2 / 407, `profile/` 3 / 264, `calls/` 11 /
4,160, `runtime/` 16 / 8,070. `slime_llvm::{calls,facts,ops,profile,runtime,simd}`
are reachable from the crate root and existing public paths
(`slime_llvm::emit::*`, `slime_llvm::driver::*`, `slime_llvm::result_main::*`,
`slime_llvm::cgu`, `slime_llvm::target`) are preserved.

```sh
find crates/slime-llvm -type f -not -path '*/target/*' -print0 | xargs -0 wc -l | awk '$1>1500 {print}'
cargo test --locked -p slime-llvm --test h10_split_layout
```

Before output (base clone): the five rows above. After output: none; the test
passed (`1 passed; 0 failed`), checking all six directory entries and every
file's line count. `tools/tests/r19_review_mingw_compat.test.mjs` still reads
`crates/slime-llvm/src/driver.rs` and passed 2/2.

## Proof: object files are identical

Two release compilers were built from the base and the code commit using the
same toolchain and checkout-relative runtime sources. `compare_objects.py`
runs every `.slime` file in the repository (1,169 files, excluding `target/`
and `.git/`) through `slime build --lib --target native|web --release
--emit-llvm --out DIR` and compares exit status, the emitted object hash
(native `.o` or web `.wasm`) and the emitted LLVM IR hash (`.ll`).

```sh
# Base compiler, from a clean clone checked out at 4cc90f0b:
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --release -p slime-cli
# Head compiler, from the work branch at 83cffd73:
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --release -p slime-cli
python3 docs/v0.1.0/evidence/orders/H10/compare_objects.py \
  "$BASE_SLIME" "$HEAD_SLIME" "$PWD" native /tmp/h10-native-compare.json
python3 docs/v0.1.0/evidence/orders/H10/compare_objects.py \
  "$BASE_SLIME" "$HEAD_SLIME" "$PWD" web /tmp/h10-web-compare.json
shasum -a 256 /tmp/h10-native-compare.json /tmp/h10-web-compare.json
```

Results:

- Native: `target=native files=1169 produced=871 failed=298 mismatches=0`.
  Every produced `.o` and `.ll` is byte-identical between base and head; the
  298 files that do not build as native libraries fail identically with the
  same exit status.
- Web/Wasm: `target=web files=1169 produced=929 failed=240 mismatches=0`.
  Every produced `.wasm` and `.ll` is byte-identical; failures match.
- Full result logs (kept out of Git):
  - `/tmp/h10-native-compare.json` SHA-256
    `495dc86c6bd25454aa500f03446030285f5e1255ffd725a28dca824c7661f461`
  - `/tmp/h10-web-compare.json` SHA-256
    `e60c1971d9f4b09c0f379ba28e18ce061aa159fddec8ce93248ef3b60c9beba5`

## Guarded artifacts and size

Guarded native executables built by the base and head compilers (with the
same checkout-relative `crates/slime-net/ffi` source location so embedded
source paths match) are byte-identical:

| Program | Size | SHA-256 |
| --- | ---: | --- |
| `apps/dispatch/server/dispatch.slime` | 356,568 B | `ae26d466b6e5b4d43e16ce7c9fe216817d6f04cc08c6d792e0d4c560f943c345` |
| `apps/slime_shop/server/main.slime` | 390,168 B | `56f8a1307d8ac4d08f452a2c930a17f50b59999fa5bc8e968a9198345d341a23` |
| `apps/order_service/slime_native/src/main.slime` | 490,680 B | `e4486847b3890453aa4dc14329813b4d6f03dab2e07d26717020e66db62a48f1` |

Because the guarded binaries are byte-identical, their runtime performance
and size are unchanged. The release compiler binary changed from 26,521,184 B
(base, SHA-256 `98b9aa30a47bd52c08d113b49bf4436e2415a9e4d8f69ffe3d88bfbf8b45cbde`)
to 26,526,048 B (head, SHA-256
`79d337eefa832b23e0e815c15aeb49a9f6d428fad0e59e40ef1187737d2f5308`), a
growth of 4,864 B (0.0183%), below the 1% size cap. No
`SLIME_PERF_OVERRIDE` or `Perf-Override` was used.

## Tests and lint

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast
cargo test --locked -p slime-llvm --test h10_split_layout
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
cargo clippy --locked --workspace --all-targets -- -D warnings
node --test tools/tests/*.test.mjs
./tools/check_env.sh --verify
node tools/validate_editor.mjs
bash tools/check_docs_codeblocks.sh
```

Results on this host:

- Workspace tests: all 327 reported test results passed with zero failures
  (325 cargo target results plus two custom test summaries; no `FAILED` or
  `error: test failed`). The 100,000-edit `r13_repo_attack` repository check
  passed in 334.04 s. Log SHA-256
  `f3e8b29a933b7af1683a510921761002a434e2076c0626d263fc4e969a283f6d`.
- `h10_split_layout`: 1 passed, 0 failed.
- `crates/slime-wasm`: 10 passed, 0 failed; log SHA-256
  `0ab08cb09c21974dfbde1ef7bac2379061b1731835c94e44e74cef493a05a3a1`.
- Workspace Clippy all targets `-D warnings`: passed; log SHA-256
  `839f829b46222762ef160e34bfb010e632ea24c83e963d49e6e78da9ddf293e8`.
- Node tool tests: 36 passed, 0 failed (including the R19 MinGW review test);
  log SHA-256 `c4bcc5dafefad193e014505a1de1b8b4d9e99bf291f157c9c33546f43d787e91`.
- `check_env.sh --verify`, `validate_editor.mjs` (46 regexes, 34/34
  keywords) and `check_docs_codeblocks.sh` (71 blocks) passed.

## Costs

- Source movement: 29 new files split from the five over-limit files and the
  six folder entries; no generated artifacts or logs are committed.
- Release compiler builds: base 1m45s, head 1m06s on this host.
- Object comparison sweeps: native 4m13s, web 3m38s (4 workers).
- Full workspace test run: dominated by the 100,000-edit repository check
  (334 s); no timing override or skipped test.

## Remaining risks and open checks

- `bash tools/ci.sh` was not run end-to-end locally; the gates touching this
  crate (workspace tests, strict Clippy, wasm crate tests, docs codeblocks,
  editor validation, tool tests) were run individually and passed. Hosted
  Linux/Windows CI on the PR remains the independent platform check.
- No hosted Linux or Windows object comparison was run in this local session;
  all comparison evidence is from macOS ARM64. The moved code is
  target-independent and both native and wasm outputs were compared here.
- H10 is a refactor; behavior is proven unchanged by identical objects/IR,
  unchanged test expectations, and byte-identical guarded binaries. It adds
  no new feature behavior and claims no acceptance row by itself.
- `src/runtime/table_retain.rs` (1,471 lines) is the closest file to the
  limit; future feature orders must split it further before adding lines, and
  the new layout test enforces the 1,500-line cap.
- `profile/` currently holds recording and recorded-heap code, `simd/` holds
  the existing compute SIMD maps, `facts/` holds layout/type/slice facts and
  `calls/`/`ops/`/`runtime/` hold ABI, operation and runtime emission; V01-V04
  can now work in their owned directories without touching the others.
- Independent review is still required; no merge, tag, release, publish or
  push to a shared branch was done.
