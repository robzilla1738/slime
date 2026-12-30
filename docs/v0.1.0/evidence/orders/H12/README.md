# H12 evidence — Split the parser and name resolution

## Revision and host

- Before base: `279ba0aeb9bb461408acb07e11bd06f0d552888d` (integration before
  the R19 reopen; before measurements were made on this tree).
- H12 controls commit: `9e04aeb3` (layout control, corpus tools, fuzz tools).
- H12 implementation commit: `8dab9354` (split parser, formatter, HIR data and
  name resolution by language form).
- Merged integration: `4cc90f0be8d6851fd5decbd9e62a69d388bea7fd` merged into the
  work branch as `09b601c8`; that merge changed only R19 files
  (`crates/slime-llvm/src/driver.rs`, `runtime/*`, R19 evidence and
  `tools/tests/r19_review_mingw_compat.test.mjs`), none under
  `crates/slime-syntax/` or `crates/slime-hir/`.
- R19 reopen re-merge: `277f87ad33db70de63874a77c860d5663b1f65c0` merged into
  the work branch as `ff3e0892`; that merge changed only
  `crates/slime-cli/tests/owner_moves.rs`,
  `crates/slime-llvm/tests/t18_asin_acos_parity.rs`, R19 evidence and
  `tools/tests/r19_review_harness_fixes.test.mjs`, none under
  `crates/slime-syntax/` or `crates/slime-hir/`. Re-merge validation reran
  syntax+hir tests (all passed, `remerge-targeted-tests.log` SHA-256
  `154e6b34a60d9ad5dc36267b77c817707765f781dee8958593ed54089392aa61`) and
  both corpus digests (identical hashes below).
- R19 qualification re-merge: `3d0dca12b504af23994f5f674a8b4f2900856fd9` merged into
  the work branch as `35c047fb`; that merge changed only
  `bench/v008/ci/audit.py`, `bench/v03/w7/public-pin.json`,
  `docs/v0.1.0/evidence/orders/R19/README.md`,
  `runtime/slime-rt-tasks/slime_tasks.c` and
  `tools/tests/r19_cedar_fiber_recording_flush.test.mjs`, none under
  `crates/slime-syntax/` or `crates/slime-hir/`. Re-merge validation reran
  syntax+hir tests (all passed, `remerge2-targeted-tests.log` SHA-256
  `7f23b75e207b0501dcf620b102a79813ed3bea057f37af4e172b7870fec3561b`) and
  both corpus digests (identical hashes below).
- Submitted HEAD is the evidence commit above `35c047fb` on branch
  `v0.1.0/work/H12-split-the-parser-and-name-resolution` (earlier submissions
  were `ba6bfdd3` and `173def6d`; the reviewer's EOF-blank-line nit in
  `crates/slime-syntax/tests/parser_fuzz.rs` was fixed without changing any
  test expectation).
- Host: macOS 27.3.1 arm64 (Mac17,6, Apple silicon, 18 cores), Darwin 27.3.0,
  hostname `BGM-D9NM7V4QQX`.
- Toolchain: rustc/cargo 1.100.1 (`20ddd0171`, `3acc79c0c`), Homebrew clang
  23.1.8, git 2.56.1, Python 3.15.3, Node v26.15.1. All builds used
  `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`; cargo ran `--locked --offline`.
- Raw logs were kept outside Git during the run; the hashes below bind every
  result to its exact file.

## Deliverable

- `crates/slime-syntax/src/` now has one folder per language form under
  `forms/`: `item/` (10 files), `type/` (2), `pattern/` (1), `statement/` (1),
  `expression/` (8), plus `forms/mod.rs`. The old 4,717-line `parser.rs` is
  now 576 lines plus form modules (largest form file 481 lines).
- `crates/slime-hir/src/` now has the same five language-form folders under
  `forms/`: `item/` (5 files), `type/` (2), `pattern/` (1), `statement/` (2),
  `expression/` (2), plus `forms/mod.rs`. The old 4,355-line `lower.rs` is now
  349 lines plus form modules and a 928-line `relower.rs`; its 1,728-line
  `hir.rs` and the 1,759-line `format.rs` were split under `hir/` and
  `format/` so no file under either owned crate exceeds 1,500 lines.
- Before largest files in owned crates: `parser.rs` 4,717, `lower.rs` 4,355,
  `format.rs` 1,759, `hir.rs` 1,728. After: largest file is the unchanged
  `ast.rs` at 1,345 lines; largest new split file is `relower.rs` at 928 lines.
- `crates/slime-syntax/src/token.rs` remains the single keyword/token table
  and now states its standing owner explicitly; no parser or HIR module has a
  second token table. `tests/form_layout.rs` enforces both the 1,500-line
  limit, the five `forms/` folders in both crates, and the single keyword
  table definition.
- Code movement was verbatim apart from module declarations, shared imports,
  internal `pub(crate)`/`pub(super)` visibility, the token-table doc comment,
  and `aliases.rs` visibility (`pub(super)` to `pub(crate)`). No parsing,
  name-resolution, hashing, diagnostic or formatting expression was changed.

## Proof commands

Run from a clean checkout of the submitted branch (and the same commands on
`279ba0ae` in a separate clone for the before side):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-syntax --test form_layout -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-syntax -p slime-hir
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo run --locked --offline -p slime-syntax --example parser_corpus
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo run --locked --offline -p slime-hir --example hir_corpus
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-syntax --test repo_corpus_roundtrip
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-syntax --test parser_fuzz
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --offline -p slime-syntax -p slime-hir --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --offline --release -p slime-syntax --example parser_fuzz
# Baseline and submitted binaries run separately with identical arguments:
./target/release/examples/parser_fuzz --iterations 1000000000 --threads 8 --seed 20261229
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline --workspace --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 cargo test --locked --offline -p slime-cli --test watch_repair
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-syntax -p slime-hir -p slime-stdlib
python3 -B tools/ci_perf_guard.py --slime target/release/slime --out target/h12/perf-after.json
```

The before/after corpus comparison is:

```sh
cmp target/h12/corpus-baseline.tsv target/h12/corpus-final.tsv
cmp target/h12/hir-baseline.tsv target/h12/hir-final.tsv
shasum -a 256 target/h12/corpus-baseline.tsv target/h12/corpus-final.tsv \
  target/h12/hir-baseline.tsv target/h12/hir-final.tsv
```

## Failing control and passing controls

- Failing control on `279ba0ae`: `form_layout` exited 101 with 1 passed and
  2 failed: `no_owned_file_exceeds_1500_lines` listed `format.rs: 1759`,
  `parser.rs: 4717`, `hir.rs: 1728`, `lower.rs: 4355`; the form-folder test
  reported `missing language form folder crates/slime-syntax/src/forms/item`.
  Output hash `23627aa459ee6a0c8cc6da4112110d6ca0896c2d8fa3e005fb36fbe6de5702a7`.
- Passing control on the submitted tree: `form_layout` 3/3 passed
  (`fd60b8271fb19624c99634be1423e139992ecae5efea8ea64e4a075fe5af2485`), and
  `keyword_token_table_has_one_definition` confirms the single `token.rs`
  keyword table. Existing parser/formatter/HIR tests all pass.

## Round trip every file and identical trees/diagnostics

- `parser_corpus` parses every repository `.slime` file (1,169 files) under
  both editions (2,338 file-editions), hashes the AST, token stream and
  diagnostics, and for every clean parse formats, reparses and checks
  formatter idempotence. Before and after output are byte-identical:
  SHA-256 `bf265beebefebd7efb9445905f81db921f91e77b04512a8f3f9ee0f0847ab7a0`
  for both files. Summary: `files=1169 editions=2338 ok=2325 dirty=13
  reparse=0 nonidempotent=0 error=0` (the 13 dirty file-editions are existing
  invalid/checker-only fixtures; they still format without panic).
- `hir_corpus` lowers all 1,169 files under both editions and both pointer
  widths (4,676 lowerings), hashing every `HirModule` field with sorted map
  entries plus diagnostics. Before and after output are byte-identical:
  SHA-256 `1371c96a03f2c738956f13e508a8a44890462bd016ad654d806f66de4c603f98`
  for both files.
- `repo_corpus_roundtrip` (1 test) passes on the submitted tree in the final
  targeted run; it asserts every cleanly parsing repository file in both
  editions round-trips with zero diagnostics and idempotent output, and every
  invalid fixture formats safely.

## Parser fuzz run

- Deterministic token-soup/raw-character fuzzer, fixed seed `20261229`, both
  editions. A paired 10M-execution run gave identical checksums
  (`000000000bb0858e`) for baseline and submitted binaries; paired 5-sample
  CPU medians were 33.980 s baseline vs 34.081 s after (+0.30%), wall medians
  from the same five paired runs 4.603 s vs 4.637 s (+0.74%) on a shared host;
  a separate 9-sample wall-only pairing measured 4.571 s vs 4.372 s.
- One billion execution run on the submitted build:
  `parser_fuzz iterations=1000000000 threads=8 seed=20261229
  checksum=0000000490b6cc81 seconds=409.118` with exit code 0; `/usr/bin/time
  -p`: `real 409.12 user 3106.80 sys 16.33`. No panic, crash, or hang.
  Hashes: output `c60a98b8478c3cdcbde5f4812618b4e124c4ed1a5d26a8055652f799db09fd95`,
  timing `3cdc336317566895cce3cd3511cdf204b61c4dfb333e1735e90c9dc386661546`.
- The committed 100k deterministic token-soup regression test
  (`tests/parser_fuzz.rs`) also passes.

## Workspace tests, clippy and the one flaky target

- Targeted final tree (`-p slime-syntax -p slime-hir -p slime-stdlib`): all
  test binaries passed; the earlier syntax+hir run was 42/42 passed
  (`targeted-tests-after.log` SHA-256
  `42f4bacd933f1245b549fc154c4febfbded10fd070eeb6b9194624f33f41bf7a`).
- Strict Clippy on both owned crates (all targets, `-D warnings`) exited 0
  with no warnings (`clippy-after.log` SHA-256
  `3350c249e83f7e162986bbff990f946ecaabc719df13457ff18809dbca848bf7`).
- Full workspace test run on the pre-merge implementation commit
  `8dab9354` (owned source identical to final merge):
  `327` test targets reported `ok`, `1,577` tests passed, `10` existing tests
  ignored, and one target failed: `-p slime-cli --test watch_repair`, test
  `staggered_whole_file_repairs_and_undo_publish_one_generation_each`
  (`workspace-tests-after.log` SHA-256
  `e924d75c29022748b6b85ab2fd363173e88fd9a0f1cacffcd0262e064390d236`).
  The failure was a timing/coalescing mismatch while eight other agents were
  compiling and testing on the same 18-core host (watch monitor observed a
  partial batch); it is outside H12's owned paths. On the merged tree
  the full target passed 6/6 (`watch-repair-full-rerun.log` SHA-256
  `15bed618743a5cf512c7e043c507923e05208d245342ddad29e015dbfc1bcd6a`); an
  isolated single-test rerun before that merge also passed.
- Final merged tree targeted syntax+hir+stdlib tests passed
  (`b40689391a3dc8e9543f74b9d7aba1df79e0f485c87636feff11fb0c461fbc8d`).

## Performance, size and cost

- Guarded compiler binary size (`slime-cli` release, same flags): 26,504,432
  bytes before (`566e76d6a9dce2b751171c0cee805f74baa91b0834f124244021c4c9420e0452`)
  to 26,530,320 bytes after
  (`cdeaef9670689d8c1bc1d9bd2822076f5992bece4658a77342ab876069e9f96e`),
  +25,888 B (+0.098%, within the 1% binary guard).
- `ci_perf_guard.py` compiled-target outputs were identical before/after:
  dispatch 356,568 B, shop 390,168 B, order_service 490,680 B, hello 33,528 B;
  cache bytes identical (dispatch 28,965; shop 45,448; order_service 157,650;
  hello 0). `check_ms` wall samples were noisy on the shared host (for
  example hello 5.03 vs 12.96 ms, dispatch 31.52 vs 23.71 ms, shop 30.05 vs
  23.15 ms, order_service 31.91 vs 29.18 ms); raw JSON hashes:
  baseline `05deb303a2663aa3c6966cae6fe807b6be78fcba5ecd4d41932e7e91a63d95d3`,
  after `da518e84d75c55a8dc1d0f20c935492282652be9519a786c0865ac1a5cfee997`.
- Paired alternating-process CPU-time medians (3–5 pairs, same release
  binaries) showed no regression above the 2% guard: parser+formatter corpus
  +0.80% (1.091 s to 1.100 s CPU), HIR lowering corpus +0.49% (3.333 s to
  3.349 s CPU), 10M fuzz +0.30% CPU. This is the relevant performance guard
  for the moved parser/HIR code; full A17 100k-line p95 budgets remain owned
  by the A17/R18/R19 evidence.
- Cost of the change: 66 changed paths under owned crates relative to
  `4cc90f0b` (12,838 insertions, 11,846 deletions, mostly verbatim moves);
  +1,124 new test/tool lines; no new dependencies; no generated artifacts
  committed. Release compiler build took 70.74 s (incremental after the
  baseline build's 110.50 s); 1B fuzz run cost 409 s wall / 3,107 s user CPU;
  full workspace test build/run took about 21 minutes under shared host load.

## Remaining risks and open checks

- H12 owns only `crates/slime-syntax/` and `crates/slime-hir/`; other crates
  still contain files over 1,500 lines and were intentionally untouched.
- Proof ran on macOS arm64 only; Linux/Windows execution is left to hosted CI
  and the independent reviewer.
- One full-workspace target (`slime-cli --test watch_repair`) flaked once
  under heavy concurrent host load and passed on rerun; it is timing-sensitive
  and outside owned paths.
- The 1B fuzz run is deterministic token-soup/raw-character generation at one
  fixed seed, not coverage-guided fuzzing; it found no crash or hang in
  1,000,000,000 executions. Baseline and submitted 10M runs agreed on
  checksum, and all 1,169 repository files agreed on parser and HIR digests.
- Full A17 compiler-feedback percentile measurements on 100k-line fixtures are
  not repeated here; H12 changes no query/incremental algorithm and the
  parser/HIR microbenchmarks stay within the 2% guard.
- No reviewer acceptance yet; independent review is requested on the draft PR.
