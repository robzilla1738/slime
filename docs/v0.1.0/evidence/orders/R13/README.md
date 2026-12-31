# R13 · Repair editor identity after a move

## Queue rehearsal e14 on the 961-file corpus

The independent review `bae3b4af` included the equal-length trust
header test `64d7e02b`. The merged tree of `526e9d9d` has exactly the
same tree ID as the failed rehearsal,
`cf7573c2f4dd496da9fe8019c8265a144ab88170`. Two additional files from
R11 and a changed standard library altered the seeded edit stream.

| Failure | Cause | Correction | Proof |
| --- | --- | --- | --- |
| Removing `slab_axis` changed the hover at byte 1511 in `packages/geom_3d/src/lib.slime` | A broken sibling branch stopped contributing type constraints, so the checker gave the final `None` a fresh type variable even though the enclosing function declared an option return type | `fd8517be` uses the expected option when checking the builtin and keeps inference for an unconstrained `None` | `493c5b5a`, with the expression location corrected in `46c3a524`, checks the hover and the full index before, during and after deletion |

The failure occurred on this file's second edit with decimal seed
`4815162342`. The focused control produced `Option<_3>` in the live
session and `Option<_7>` after a fresh check. The test requires
`Option<f32>` in all four generations, including the one with the
deleted helper. It still compares every diagnostic and navigation
row. The fix changes type checking and preserves the normal type
formatter and full equality checks.

Run on `46c3a524` for the focused failure and
`fd8517beaabc413936986118a13c29cbafb9ea54` for the repaired version.
The environment is the same as in the earlier local measurements.

```sh
cargo test --release --locked --offline -p slime-db --test editor_identity removed_geometry_helper
cargo test --release --locked --offline -p slime-db --test editor_identity
cargo test --release --locked --offline -p slime-db --test r13_repo_attack -- --nocapture
R13_ATTACK_EDITS=100000 R13_ATTACK_SEED=4815162342 \
    cargo test --release --locked --offline -p slime-db --test r13_repo_attack -- --nocapture
```

Both 100,000-edit repository trials passed in parallel on all 961 files,
59.11 s with seed `0x123456789abcdef0` and 59.29 s with
`0x11f018be6`. The editor suite passed all 19 cases in 13.58 s including
the 10,000 mixed edits. No ignored or filtered cases in those three
runs. SHA-256 digests of the local logs follow.

```text
5c8e76b5867e803497ec1e23f451bfc4fa81933181ba700e7df37ada45255fce  geom-before.log
b88477d3b7a3583e0b165ea8003beae3e7c4337733d32bc5d9cc5bea2193cb60  geom-original.log
4c0bddc67ce2873b110600fc3ba00a59c300f68b3495ee5fb8c3922f42174cf5  geom-merge-control.log
a5f450815bb22ebecfb643782517310ea16c7231e2fd5cc33924c3bc01c7318e  geom-after.log
dd2bd58219e9fb1f041979373ce7240bccebd46d261635d0c61f4eac7efe7834  geom-seed1.log
56d38f80d71566c189a152d93522073ba97e13a500c2cfc2d186f43e82e5cd73  geom-seed2.log
c41d7d28f01b2deed0ef07b3d2c2f7514b590b9179b19f96ddc91beae0cd9cd2  geom-edits.log
```

## Second return, preserving module trust across recovery

Cypress ran a second seed (`4815162342`) against `86fea2be` and found
a difference on `apps/slimegrep/native.slime` step 2. The callback
regression with an invalid field was already green. It is included
from `8927fef467ef95cecb3d030821d0e1ca5bd2d9b4`.

| Failure | Cause | Fix | Regression |
| --- | --- | --- | --- |
| An edit dropped all 18 E0221 messages, leaving just three E0211 messages | The module comparison and incremental configuration hash omitted trust, allowing reuse of the last valid trusted snapshot after invalid intermediate generations | `dfbe9f8b` | `66da33a0` verifies all 18 diagnostics and exact ordered JSON and index equality, including recovery |

The failing script rotates the first line `@!trusted` to the end,
swaps two function blocks, then removes the annotation and `send`
together. A smaller first experiment (`e31cfe3b`) started with a
missing name. That control passed because the initial snapshot already
had errors. Replaying the actual valid-to-invalid transition reproduces
the failure. The untrusted version of every extern now has the same
diagnostics as a clean check. No foreign code is invoked.

The first fix `dfbe9f8b` restored the exact original 18 messages.
The final test generation also removed trust from the restored source.
That produced 20 E0221 messages in a clean check, including the two calls
inside `send`. `3101de18` asserts both counts separately and compares
the full responses for every generation.

The HIR edit path compares the complete validated attribute set.
The configuration and declaration hashes include all validated
attribute values, including budget operators. Source positions are
kept out of the fingerprints.

Reproduce the control on `66da33a0` and the following trials on
`3101de180bf0663cdc30bead69a786dfc9c34d6d`, with the same host,
toolchain and 959-file corpus as below.

```sh
cargo test --locked --offline --release -p slime-db --test editor_identity moving_module_trust
cargo test --locked --offline --release -p slime-db --test r13_repo_attack -- --nocapture
R13_ATTACK_EDITS=100000 R13_ATTACK_SEED=4815162342 \
    cargo test --locked --offline --release -p slime-db --test r13_repo_attack -- --nocapture
cargo test --locked --offline --release -p slime-db \
    --test editor_identity --test db_suite --lib --no-fail-fast
```

Both sequences ran in parallel with no subset filters. All 100,000 edits
passed in 57.04 s with seed `0x123456789abcdef0` and 58.53 s with
`0x11f018be6` (decimal `4815162342`). The 17 editor cases including
10,000 mixed edits passed in 12.71 s. The database tests passed 10/10
and 39/39. No ignored or filtered cases in these full test binaries.
LSP and lint measurements below belong to the previous revision.

SHA-256 fingerprints of the local controls and trials follow.

```text
b7e6cb26d5db4d30fa60d56195da7138c8a9490dfe2faf737c0ce61831fc398d  reviewer-100k.log
f7d54c3ef0630a7a609d2fc8ab8f4b5d926fe5fea4bb0b97e3618a996cae7b0b  trust-before.log
7b8a1a908a2faaebca56432f2d38634921bbe2b8400367d6b8e847d90001401f  trust-before2.log
3aa159b008ef90a0b525a2adb11c6b8e75a80a7a607627db5c61c1a6ff371802  trust-before3.log
93cbed27e70063c49fd9311017f21362a9323b7243c25c8c36c6058699d59305  trust-build.log
1c1bac291339270f4f4b616f74a33232febd86cc4f2c53132f8cc33ba44a742f  trust-after.log
43e26cbc280ff11a8fd11f538ee6faeb0445991ad154f5aeb377d59cd27539c4  trust-after2.log
6cd0796a913bb645c1e10835320fc57621846cb1ff53a8d4fdca74cc611d9785  trust-seed1.log
0577663eb2da8ac77dfb5ace3f47137acb3123b7111632f7f08ff346b54e7389  trust-seed2.log
fc0505ffe3d9cba2b794b70bf5d2b1de106f9991bd4484b62f5f8b30fcf57b3c  trust-edits.log
```

## Review return after integration

Elmwood resumed the previous submission `59bfab3d` and included cypress's
independent callback-swap regression `7ec1d27a`. The current base is
`7c1b20dbc344bcf83938d05952d3c832dd69fb87`, merged at `0ba43837`.
The following measurements use
`8016f14fb5f5697ec4ee779457a8a88a1746ad29` on Apple M5 Max, macOS 27.3.1
ARM64, Rust and Cargo 1.100.1, Clang/LLVM/LLD 23.1.8, Python 3.15.3
and Node 26.15.1. One local Cargo build job.

### What changed

| Problem | Cause | Fix | Regression |
| --- | --- | --- | --- |
| A move rewrote absolute positions | The first solution only computed relative offsets transiently | `c79236ab` | `1b2467bc` requires the same allocation for the moved declaration and tests relative rows against the new absolute answers |
| An inserted comment still replaced unchanged rows | The parser edit included the neighboring declaration | `c79236ab` | The same storage test failed at revision three before the neighbor correction |
| Both large trials were ignored | Neither was a required release check | `7191dac7` | Both run as normal tests and in a release gate in `tools/ci.sh`, with developer subset options cleared in the gate |
| Removing `String` from `seen.insert(String.from("tag"))` caused an unreachable-buffer panic | The type checker approved a leading-dot constructor for a non-enum | `8016f14f` | `2d9527f5` verifies rejection, recovery, valid input and cold/warm agreement |
| Renaming `Utf8Decoder.has_pending` left five missing diagnostics | Updating hashes retained the obsolete field key, masking its removal | `8016f14f` | `2d9527f5` renames the field in `std/utf8.slime`, checks every diagnostic and navigation row and restores the field |

`FileIndex` stores navigation under the declaration that produced it. The
immutable rows hold byte offsets relative to that declaration, local
ordinals and target slots. Relocating a declaration changes its base,
with local and definition mappings updated for the new HIR generation.
The compiler checks offsets and bounds before reuse. A missing mapping
drops the affected declaration from reuse. The same-bindings path rebuilds
the index if an inconsistent range prevents a safe update. Synthetic
ranges outside an owner keep their original coordinates for this generation
and are ineligible for relocation.

An individual hover or definition lookup projects the containing
declarations. A reader requesting all rows materializes the sorted file view
on demand. This preserves reads of `index.hovers`, `index.occurrences` and
`index.scopes` through `Deref`. These views are read-only, and bulk readers
pay the additional cost of a projected copy. The storage test retains
an `Arc` before moving a function and checks pointer identity after a
swap, a multibyte prefix edit and a move back. The initial test could
not compile against the old absolute-only index (E0609), while the
independent callback-swap control already passed.

The first expanded repository trial (`7191dac7`, 958 files) stopped after
31.91 s on `bench/v009/everyday/orig/20_unique_tags/main.slime`. The next
trial (`0ba43837`, 959 files) exposed the field error in 45.74 s.
Changing the corpus changes the seeded sequence. The minimized tests
keep both discoveries independent of file ordering. Before the fixes
the first test panicked at `collections.rs:765` and the second reported
two diagnostics instead of seven. A cross-order mixed HTTP and vector
import case passed on both editions before and after the changes.
The repository trial invokes editor queries only. It never executes any
program from the scanned corpus.

### Reproduction

```sh
export CARGO_BUILD_JOBS=1
cargo test --locked --offline --release -p slime-db --lib \
    --test db_suite --test apps_check --test pkg_incremental \
    --test embedded_inputs --test shader_fingerprint --test t09_comptime_db_bench --no-fail-fast
cargo test --locked --offline --release -p slime-db \
    --test editor_identity --test r13_repo_attack -- --nocapture
cargo test --locked --offline --release -p slime-lsp --no-fail-fast
cargo clippy --release --locked --offline -p slime-db -p slime-lsp -p slime-check \
    --no-deps --all-targets -- -D warnings
```

The editor suite passed 15/15 in 12.98 s, including 10,000 mixed edits
with diagnostics, semantic queries, full index, MIR and VM result
comparisons. The repository trial reported
`R13_ATTACK_OK files=959 edits=100000 seed=0x123456789abcdef0`
in 56.17 s, with zero differences and zero crashes. Neither release
test binary had a filtered or ignored case. The database library,
application, core query, embedded input, package, shader and compile-time
tests passed 10, 1, 39, 2, 7, 1 and 1 respectively. That includes the
existing warm-edit guard. Additional editor checks accepted typed
`.Some(17)`, `.None`, `.Ok(17)`, `.Err(false)` and `String.from("hello")`,
rejected mismatched payloads, an unknown variant and the non-enum
`.from("hello")`, and produced verified MIR for the order service.

The complete LSP suite passed 14 tests, including the full stdio
session on the golden examples. Using the same release libraries with
the original 958-file archive, all 100,000 edits passed in 55.19 s.
To reproduce that extra run on the same Cargo layout, use Bash after
the main release build.

```sh
mkdir -p target/elmwood/first/crates/slime-db
git archive 7191dac7 -- '*.slime' | tar xf - -C target/elmwood/first
deps=()
for root in target/release/build/*/*/out; do
    deps+=(-L "dependency=$root")
done
db=(target/release/build/slime-db/*/out/libslime_db-*.rlib)
diag=(target/release/build/slime-diagnostics/*/out/libslime_diagnostics-*.rlib)
CARGO_MANIFEST_DIR="$PWD/target/elmwood/first/crates/slime-db" rustc \
    --edition=2021 --test -O "${deps[@]}" --extern slime_db="${db[0]}" \
    --extern slime_diagnostics="${diag[0]}" crates/slime-db/tests/r13_repo_attack.rs \
    -o target/elmwood/first-attack
target/elmwood/first-attack --nocapture
```

### Final single-offset check

Clippy flagged an unnecessary borrow in the new unit test. The final
revision `47778badbaf365115e80b233f8f9a012388061e6` fixes that and makes
the one-number update explicit. File and width are invariant while an
item moves. The update changes only the byte base, after checked
addition proves the destination end is valid. The intermediate
`f3852406` attempted to store a `usize` width and failed with E0308.
`47778bad` uses checked subtraction on the original `u32` coordinates.
Strict Clippy passed for all targets of the three affected crates listed
above. The test now also asserts the exact base after every move.

The final revision passed 10 library and 39 database tests, 15 editor
tests (12.35 s) and the full LSP suite (14 tests). All 100,000 edits
across 959 files again passed (50.35 s, same seed). Zero failures,
ignores or filters in those suites. These measurements cover the
editor order. Full workspace and cross-order release results are separate.

### Local run fingerprints

Run logs remain in the build output. The following SHA-256 digests
identify the local runs, including negative controls. Build paths,
toolchain output and elapsed times vary across machines.

```
4d0d2f69e92836453dd589fc5d2d88a3e36bede5fda032c9268b9e299248d395  before.log
94c4fcc0cea1ff4a724511c922fe6901322d5fedbd1ae449e27a275cc0693366  control.log
9917bdd303e29be4645a336cfa93948ed6f9ed1044d9e9d7eb6a218ccba4f053  after2.log
6dcaf84a2b0e08cd69c1a61452eb77c0eeb4d672ec0459a1317c2eb4aefc91b7  after3.log
ce02c6dcdc6d85bc8de90f77f6a3421b1f5a908f9a83bf33b0976b9fbc54934b  edits1.log
627b044b638e5f1a83c1f619ddaa6d7d209d0fd1b8328669a314d7bbe4d0f852  first-diagnostic.log
08401d898fe7c4448cc2b6c8c41fb98acb9d7a726005c16eb6d4b63b4148dbde  repro.log
037951496c4e2310a7947814b0b0e505ca6fe832f9be62e290350a429f00ff4e  cases-before.log
03b4a0d9e75fe462688a946f5544d72e50de19aa9a166678a232c26f67f71d84  edits2.log
329536ab5b7cbdfbed4cbda447ce3a2033e8d9b8e7f5fffa99b7b40f5ff5c969  builtin.log
6b986d8f019c1e4c7660546341e80ff87dece308734295da7c87e6a7e7df5a14  db.log
6b2d77fff002441e0e143e59c64f2d199858f379db79a10c16a68ce9824f158b  lsp.log
d15d15244fb1e0b7fef01912ccc492f5d8069cbe1a237f5a769974ff0af66944  archived.log
d4a7cee0e1938ec9e8d0027b052a53b58d4b6bf0ab5c0bd9d4c4147ec623f7e8  clippy.log
ccba38215fe7d0420ab83eb226fd10607f0289108ca03f30969601c3157a8b38  clippy2.log
1b8b0124b197ae1ad0d9633d66570bdc56f15e1cc22211192704711a56108aa2  clippy3.log
ee25be6336db683f3c76592e6d6fa0d0861ff44c6ada523efb7d1471add4f3fe  final2.log
b2f3a0905c4abbd51a66878f765513c9c6e18860bdcf31be029c05ed20ed720f  lsp2.log
```

## Earlier measurements by flint

## Identity

- Order: `R13` (`flint`)
- Base: `be386d0b` (`v0.1.0/integration`)
- Work branch: `v0.1.0/work/R13-repair-editor-identity-after-a-move`
- Initial failing regression test commit: `5754049c665f142136e711b2bbd69d9f57e447b3`
- Implementation commits: `280d5bf4b529716bb56786f191aecd83847e9d23`,
  `29d9330897a777e7946ecddf9a102676573b3990`,
  `2fb592cfaf81e0c656dc615bef96c5b7447d3049`,
  `a0c98bbd4096d16922c54b1625af7f43f8dceee2`
- Review regression test commit (failing first): `75968a957d8f5da641d2a50d935cbf7a3213624a`
- Final code commit: `c5a0cd3dc29a2e86d813ca60bb82a3b7882fc5b3`
- Evidence commit: branch `HEAD` after this file is committed.
- Machine: macOS 27.3 (Darwin 27.3.0 arm64), 10 CPUs, 32 GiB RAM.
- Tools: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1`, Homebrew clang 23.1.8 / LLD 23 on `PATH`.
- All commands were run from the worktree root after sourcing the swarm environment settings
  (`PATH` with LLVM 23, `CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0`). No personal paths, keys
  or secrets are included.

## What changed

- **Declaration-owned relocation.** `crates/slime-db/src/index/relocate.rs` now keeps a
  `Shift` per retained function containing its old/new declaration spans and old/new local
  ranges. Occurrence spans are rebased relative to their own declaration with checked
  `checked_sub`/`checked_add`; occurrence locals are resolved through the declaration that owns
  the `LocalId` and mapped into that declaration's new local range. Out-of-bounds, stale,
  cross-declaration-unowned, or overflowed mappings fail the preflight instead of panicking or
  editing an entry conditionally. Failed shifts are removed from `kept`, their old entries are
  dropped, and `finish_refresh` reindexes only those functions (with prefix-max dirty tracking from
  the earliest changed hover/occurrence). `restore_same_bindings` also uses checked shifts and
  falls back to a fresh index if a checked shift or local lookup fails.
- **Embedded std declarations carry real lowering provenance.** Embedded `std/` modules reuse
  the importing file's `FileId`, so their spans overlap user source offsets and even identical
  `@copy` user declarations can match the same bytes and names. `DefInfo::from_std`
  (`crates/slime-hir/src/hir.rs`) is now recorded at registration in
  `crates/slime-hir/src/lower.rs` from the actual lowering source identity:
  `LowerCtx::is_std_source` for embedded/standalone std modules, or
  `ModuleScopes::is_std_file(span.file)` for package-linked std files. `HirModule::is_std_def`
  reads that provenance instead of the removed `(span.start, span.end, name)` heuristic, so a
  user declaration copied verbatim at std/color.slime offsets stays indexed alongside a real user
  `Rgba`. The per-file index, code lenses and fix context still skip genuine std definitions,
  restoring user navigation for a standard-library source file such as `std/utf8.slime` while
  removing phantom std symbols/hovers/occurrences that shadowed user fields (including the
  `retain_mut` table completion case).
- **Block items and already-diagnostic files stay coherent.** Same-bindings HIR reuse is
  bypassed when block-local functions (`__slime_local_*`) are added or removed, so nested
  declarations and document symbols are rebuilt (the attack found a missing generated symbol after
  inserting a nested `fn`). Nested declaration shifts (outer function containing a block-local
  function) are ordered by `(old.start, Reverse(old.end))`, and span lookup walks enclosing shift
  parents instead of misattributing tail spans to the later-starting inner shift; local ownership
  similarly chooses the innermost containing local range. Moving an outer function with a nested
  `fn` now keeps tail hovers/occurrences indistinguishable from a fresh database. Incremental
  syntax splicing is bypassed and checks with existing diagnostics are fully rechecked, so
  comments that swallow or move already-invalid/duplicate declarations match a clean build instead
  of retaining stale diagnostics.
- **Deterministic / fresh semantic queries.** `FileIndex` method tables are sorted; completion
  offsets clamp to a UTF-8 char boundary; `SlimeDb::diagnostics` sorts diagnostics deterministically
  so std module load order does not change published diagnostic order; `RecoverySnapshot` reports
  `check_clean` from its actual diagnostics; rekeyed declarations with existing diagnostics are
  fully rechecked so warning/error spans follow moves; work/trivia edits over specializations with
  an overlapping byte shift rebuild specialization spans instead of retaining old offsets.

## Failing control (before the fix, base `be386d0b`)

Run before any source edit:

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --test db_suite moved_declaration_relowers_generated_table_callback -- --nocapture
# panicked at crates/slime-db/src/index/relocate.rs:225:54: attempt to subtract with overflow

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --test db_suite semantic_queries_on_golden_particle_arena_and_landing_flight -- --nocapture
# panicked at crates/slime-db/tests/db_suite.rs:432: expected retain_mut completion, got [list without retain_mut]

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lsp --test lsp_e2e full_lsp_session_over_stdio_framing_on_golden_examples -- --nocapture
# panicked at crates/slime-db/src/index/relocate.rs:225:54: attempt to subtract with overflow
```

The initial regression tests (`crates/slime-db/tests/editor_identity.rs`,
`crates/slime-db/tests/r13_repo_attack.rs`, the added assertions in `db_suite.rs`, and the LSP
move test in `lsp_e2e.rs`) are in the failing-test commit `5754049c`; the pure-test trivia hover
regression was added with the fix in `29d93308`, the std-source-file guard in `2fb592cf`, and the
nested-block-function / diagnostic-coherence regressions in `a0c98bbd`.
Review regressions in `75968a95` failed first on the returned branch:
`user_declaration_copied_at_std_module_offsets_is_still_indexed` produced only `main` in
`document_symbols` (no user `Rgba`), and
`moving_function_with_nested_block_fn_keeps_tail_navigation` lost tail hovers `108..118 "expr"`
and `116..117 "v"`. Both pass on `c5a0cd3d`, together with the stale-warning/stale-MIR/
stale-prefix-max, std-source-file, nested-symbol and existing-diagnostic cases found by the
repository attack.

## Passing control and focused verification (final code commit `c5a0cd3d`)

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-db --no-fail-fast
# lib: 9 passed; db_suite: 39 passed; editor_identity: 10 passed, 1 ignored (large trial);
# embedded_inputs: 2 passed; incremental_trials: 2 passed, 8 existing ignored;
# pkg_incremental: 7 passed; r13_repo_attack: 1 ignored (100k trial); shader_fingerprint: 1 passed;
# t09_comptime_db_bench: 1 passed. 0 failed.

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lsp --no-fail-fast
# buffer: 3 passed; lsp_e2e: 6 passed; versions: 5 passed. 0 failed.

SLIME_ENFORCE_TIMING=0 cargo clippy --locked --no-deps -p slime-db -p slime-lsp --all-targets -- -D warnings
# passed (workspace-wide strict clippy is already red on base in slime-syntax/parser.rs:2748
# and slime-hir/lower.rs:1407, untouched by this order).

SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-hir --lib
# 1 passed.

env -u SLIME_ENFORCE_TIMING cargo test --locked -p slime-db --test db_suite \
  semantic_queries_on_golden_particle_arena_and_landing_flight -- --nocapture
# 1 passed in 0.45s (existing <30 ms warm-edit guard active).

SLIME_ENFORCE_TIMING=0 cargo check --locked --workspace
# passed.
```

Logs kept outside Git:
- db tests: 8936 bytes, sha256 `0ca2a17678a2f8598ba2916d22c6f52e78cdc61957d378991c3f2103d380516c`
- lsp tests: 2389 bytes, sha256 `8358257f86bfe4b7a89fe16b27c37ce822b9bb98c24fd788772435d17b324232`
- scoped clippy: 648 bytes, sha256 `51dd7c9014e8ceeb1df65b6c3a6a6d1e46a090d5eec2120c9ed8245dbb127d96`
- warm timing guard: 368 bytes, sha256 `27d28d63d6535731297c3a251ac56ea3cb84fbf0d2d43ed1a4d5fd9501cbec14`

### 10,000 mixed edits

Command:

```sh
RUST_MIN_STACK=33554432 SLIME_ENFORCE_TIMING=0 \
  cargo test --locked --release -p slime-db --test editor_identity mixed_edits_10k -- --ignored --nocapture
```

Expected: 10,000 deterministic mixed move/delete/paste/rename/body/trivia/broken edits with
diagnostics, full `FileIndex`, verified MIR, VM output and hover/definition/references/completions
matching a clean database after every step (all byte offsets queried every 500 steps; anchor
offsets every step).

Observed: `test result: ok. 1 passed; 0 failed; ... finished in 19.03s` (seed
`0x123456789abcdef0`, 10,000 edits, zero differences or crashes). Log: 818 bytes, sha256
`07065db69dd5a356c737337ceb6aa2bbc3a7da4ee24e39562d2a5950a9e062f7`.

### 100,000-edit repository attack

Command:

```sh
R13_ATTACK_EDITS=100000 R13_ATTACK_SEED=1311768467463790320 RUST_MIN_STACK=33554432 \
  SLIME_ENFORCE_TIMING=0 cargo test --locked --release -p slime-db --test r13_repo_attack -- --ignored --nocapture
```

Expected: random edit scripts of declaration moves, deletes, renames, pastes and malformed
fragments over all 930 `.slime` files in the repository (excluding the check-only fixture
directory), comparing diagnostics, full `FileIndex`, verified MIR and sampled
hover/definition/references/completions with a clean database after every edit; zero crashes and
zero differences.

Observed: `R13_ATTACK_OK files=930 edits=100000 seed=0x123456789abcdef0`, followed by
`test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 97.10s`
(no crashes, no diagnostic/index/MIR/query differences). Log: 977 bytes, sha256
`d03ed6f6c69d1038612f3b4d9aec484196051051da81f872352d3329102c2f91`.

## Costs and limits

- Source diff: 11 files, 1,821 insertions, 271 deletions (tests included, excluding evidence);
  no runtime, std, package or binary artifacts changed; no new dependencies. Existing guarded
  builds are not changed by this order.
- One-time cost: `DefInfo` carries one `from_std: bool` recorded during lowering registration;
  `HirModule::is_std_def` is a direct field lookup with no lazy parsing or extra lookup tables.
- Verification cost: focused debug suites under 20s total; 10k release mixed-edit trial 19.03s
  test time; 100k release repository attack 97.10s test time.
- The order asks for rows A01, A02, A04, A05, A06, A08, A13, A16, A17 to be selected where
  applicable. This repair exercises editor correctness (A01/A13 semantic editor identity) and
  preserves the existing `semantic_queries_on_golden_particle_arena_and_landing_flight` warm-edit
  guard; it does not change the measured runtime/service/package budgets in A05/A06/A08/A16, and
  full A17 response percentiles on all large fixtures remain with R18/R19.

## What is still not true

- `bash tools/ci.sh` / the whole workspace gate was not run; the base is already red on unrelated
  known failures recorded in the 0.0.10 audit (including strict workspace clippy in
  `slime-syntax` and `slime-hir/lower.rs`). Focused affected-crate tests and clippy pass.
- Debug-thread stack test runs on `apps/slime_editor/highlight.slime` need a larger stack
  (`RUST_MIN_STACK=33554432`) because deep debug MIR lowering overflows the default 2 MiB Rust test
  thread stack; this predates R13 and passes with the release profile and normal main-thread stack.
- Raw `check_result.expr_types` maps are keyed by `HirId` and include loaded std-module nodes whose
  order depends on existing hash-map iteration in lowering; editor-facing diagnostics, indexes,
  queries and MIR are deterministic and compared here. Fixing that internal ID order would require
  `slime-hir/src/lower.rs`, held by another active order.
- No external/Linux/hardware checks are needed for this editor-index repair; no publication or
  release action was taken.

## Independent review by cypress, second return and follow-up

I did not author the implementation. I ran 86fea2be in a detached worktree.
The earlier callback swap and my new valid-invalid-generation check passed,
but seed 4815162342 lost 18 E0221 diagnostics on the third edit to
`apps/slimegrep/native.slime`. I returned that revision. The fix at
4a65652b9ba8574d0af5718cff529083c93f4322 checks validated module metadata
and includes changed attributes in the cache key. I also reviewed declaration
anchors, checked byte offsets and local ordinals, and the fresh-index path
for untranslatable edits.

My additional equal-length header regression toggles the trusted attribute
four times without changing any declaration bytes. Both editor generations
must agree on the entire index and E0221 must appear only without the
attribute. The following passed on the submitted code plus that test.
This was an ARM64 macOS host with Rust 1.100.1, LLVM 23.1.8 and two Cargo jobs.

- `cargo test --release --locked -p slime-db --test editor_identity -- --test-threads=2` passed 18 tests including 10,000 mixed edits in 12.83 s.
- `R13_ATTACK_EDITS=100000 R13_ATTACK_SEED=4815162342 cargo test --release --locked -p slime-db --test r13_repo_attack -- --nocapture` passed in 67.33 s. A second independent seed, `87345390873`, passed in 62.44 s. Each covered all 959 files with zero observed differences.
- `cargo test --release --locked -p slime-lsp -p slime-db --lib --test db_suite --test lsp_e2e -- --test-threads=2` passed 49 database and six end-to-end LSP cases.

| Run | Log SHA-256 |
|---|---|
| Editor | 0e2a0e983d4a771f62c4979907e38535a677033330b85bf574311cfa4cdcd018 |
| Previous failure | 3f40a39d1f3c00e0c4705852946d7f4b6b133f8c1638c63a55324783c92cbe8b |
| New seed | 712130e9365999d548264cc4ec6416a3a8e397244020d9c43b49bafb1400cee8 |
| Database and LSP | a986ca27470f3cf05ec72d39dd0056fc1c7a6c34be278c9b0022a5c11375d7dc |

## Repository replay after diagnostic and parser repairs (31 December 2026)

The previous 930-file run predates the larger corpus. At `7e9a20e1` the
incremental and clean diagnostics still diverged on step 3 of
`tools/slimefall/cases/00_method_mut.slime` (edit 93,430, zero-based index 93,429). An
unfinished call could consume the next declaration. The diagnostic ended
at byte 286 in one result and 322 in the other. The minimized regression
compares diagnostics, definition and hover before damage, after the edit
and after repair.

[The repair](https://github.com/robzilla1738/slime/pull/386) uses the
parser's tokens to check recovery boundaries. Independent controls cover
carriage returns, comments, interpolation and inserting a declaration.
The replay uses one random stream over sorted files. Adding
`crates/slime-cli/tests/fixtures/borrowed_extend.slime` changes the edit
sequence, so the original corpus and the combined tree both matter.

| Revision and Git tree | Files | Edits | Result on macOS arm64 |
| --- | ---: | ---: | --- |
| `7e9a20e1` · `aa64ea5ca084ea361b4979fd393ff687a2fe3f63` | 2,630 | 93,430 | Debug failed on the diagnostic comparison |
| `7e9a20e1` merged with `c78e2f3a` · `a4d052187bec39449f991d2736daa14171488d84` | 2,630 | 100,000 | Release passed all three tests in 380.41 s |
| `3487965b` · `17aa7e014e3c399b748e0775ec00696a41a8c9ac` | 2,631 | 100,000 | Release passed all three tests in 356.16 s |

The corpus comparison concerns correctness. The profiles differ, so these
times cannot establish a speedup. All runs used the default seed
`0x123456789abcdef0` without a file limit. The replay source has SHA-256
`ed5c24f224f370c4f286ad45016d86db83110ad0bbfc3b6ea11311cd432b9040`.

### Reproduce in separate checkouts

Use the first checkout for the failing control. The second builds the
exact two-parent source tree and checks that no Slime fixture changed.
The third uses the combined revision from the Candidate 10 history.

```sh
git worktree add --detach ../r13-before 7e9a20e1
cd ../r13-before
cargo test --offline --locked -p slime-db --test r13_repo_attack -- --nocapture --test-threads=1
```

```sh
git worktree add --detach ../r13-same 7e9a20e1
cd ../r13-same
git merge --no-ff --no-commit c78e2f3a
git write-tree
git diff --exit-code 7e9a20e1 -- '*.slime'
cargo test --release --offline --locked -p slime-db --test r13_repo_attack -- --nocapture --test-threads=1
```

```sh
git worktree add --detach ../r13-combined 3487965b
cd ../r13-combined
git rev-parse 'HEAD^{tree}'
cargo test --release --offline --locked -p slime-db --test r13_repo_attack -- --nocapture --test-threads=1
```

| Captured log | SHA-256 |
| --- | --- |
| Failing control | `7bee5412dd3a52c2148340f9447ae8f2b5683524c1a7b85960be53e6d4c684aa` |
| Original corpus after repair | `d1716fcf0c02ff8151d6c98ec847db09ce1c0bfa2f6d344cf5939222b428588b` |
| Combined corpus | `6d59ce4b1b4fc4f020f71bf5ef024de60df8527e11695e6d2b694dd4fb18ccc8` |
