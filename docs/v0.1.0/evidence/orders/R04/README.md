# R04 · Repair reborrows and overlapping places — evidence

## Resumed against the accepted R03 changes

Cypress merged integration `93de8585` into the preserved R04 branch at
`79bf8cd5`. The checker and view files now match integration byte for
byte. R03 supplies the loop origins. The remaining production diff covers
MIR ownership and move state. The former claim conflict is resolved.

On macOS 27.3.1 arm64, Rust 1.100.1, Clang and LLD 23.1.8, Node 24.24.0,
strict MIR Clippy flagged the boxed path map, an explicit lifetime and
an indexed block loop. The regression at `e23feb3e` proved that moving
an unrelated local duplicated the partial paths of a retained loan.
`37cf402e1862a902a9500d2afd01d7fb66c72e8e` shares the sparse map across
successors until mutation, retaining a single pointer in each word.
The regression also verifies the original paths survive restoration in
the successor. No diagnostic or lint suppression was added.

I ran the following commands before and after the move-state change.

```sh
export CARGO_BUILD_JOBS=2 SLIME_ENFORCE_TIMING=0
cargo clippy --locked --no-deps -p slime-mir --all-targets -- -D warnings
cargo test --locked -p slime-mir -p slime-check --no-fail-fast
cargo test --locked -p slime-lower --test r04_generated --test r04_sort_reborrows --test t06_repo_bench --test lists_maps_closures --no-fail-fast
cargo test --locked -p slime-cli --test owner_moves --test ticket16_loop_any_list --test borrowed_storage --no-fail-fast
```

Strict MIR Clippy passed after the change. Before, 175 checker and MIR
tests passed. After, 176 passed. All 11 lower and nine CLI tests passed
on both builds. No tests were ignored in these runs. The suites include
R03's borrowed storage, adversarial cases and 1,400 generated programs,
R04's 200 valid variants and 80 invalid twins, both supplied sorts and the
unchanged repository and collections tests. R02 still tracks the unavailable
original historical inputs separately. The resumed host was shared, so
these results make no timing qualification claim.

Final test log SHA-256 hashes in command order after Clippy follow.

```text
d38ec43694990b2d526cc29f028fca0f37b46eb9b6cb83431d535d867ae54a85  check-after.log
5279a84b46b3b5a809887c2e31291712e5bd4552f47a8f0b33d84a3738b20d65  lower-after.log
aa86911726d393e30654256a3429890f8dd147517d38104a9f32a54f67ed310b  cli-after.log
```

## Original revision, host and tools

- Order: R04, builder `maple`
- Base: `be386d0b9dade3ce6c16d885163c08ee14a66008` (`v0.1.0/integration`)
- Work branch: `v0.1.0/work/R04-repair-reborrows-and-overlapping-places`
- Proof-test commit first: `a2b1bcdb` (failing tests added before the fix)
- Implementation commit: `428a4377d447f43e04b809ce0eab969504da3a8a`
- Host: macOS 27.3 on arm64 (Apple silicon), isolated worktree target directory outside the repository
- Toolchain: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`, Homebrew Clang/LLVM/LLD 23.1.8, Node v25.6.1, Python 3.14.6
- `tools/check_env.sh --verify` passes (all required checks, native and wasm smoke checks)
- Build/test environment: `CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0`, isolated target directory on the scratch volume. The repository was not modified outside this order's branch.

## What changed and why

### MIR loan origins (`crates/slime-mir/src/ownership.rs`)

Generated MIR for `sort_by` makes two shared borrows of elements through the same
mutable slice view, then passes both to the comparator. The old checker copied
every inherited root loan with the ancestor's `mutable` flag, so two shared
reborrows through one exclusive view both looked like mutable writers of the
owner. `FlowState::inherit_loans` now follows inherited origins to the root and
records the new borrow's own mutability on every inherited obligation. The
same provenance is carried through `Borrow`, `BufferView`, `TableGetMut` and
`ColumnsProject`; call-result loan masks now
distinguish a shared returned view from an exclusive returned view instead of
treating an exclusive argument loan as mutable access through a shared result.

Existing guarantees remain: disjoint fields/paths still pass, two live
independent mutable reborrows conflict, owner writes/moves while a derived view
is live conflict, and every owner stays live until the derived view's last use.

### Loop `break` loan origins (`crates/slime-check/src/views.rs`, `checker.rs`)

`views::for_each_loop_break_value` walks a loop body for `break` values that
exit that loop, stopping at nested loops and closures. View-origin collection,
static-view detection, mutable return-slot checks, view-result collection, and
NLL loan collection now carry loans through those break values exactly as a
plain move does. `fn first(o: str) -> str { let r = loop { break o } r }` and
generated valid variants are accepted; views derived from an owned local still
fail with `E0409`, and an unknown/unlisted `from` source is still rejected.

### Tests added

- `crates/slime-mir/tests/passes.rs`
  - `shared_reborrows_through_exclusive_reference_authorize_sibling_arguments`
    (failing before the fix; passing after)
  - `independent_mutable_reborrows_and_owner_writes_still_conflict` (negative control)
  - `table_get_mut_inherits_root_origin_through_a_borrowed_reference`
  - `shared_call_result_does_not_inherit_exclusive_access_from_its_argument`
- `crates/slime-lower/tests/r04_sort_reborrows.rs`
  - supplied `sort.slime` and `sort-team.slime` pass check, lower and MIR verify
  - direct indexing (static and dynamic index), `get_mut`, `first_mut`, mutable
    iteration, nested map `get_mut` (`sort.slime` shape), disjoint helper fields,
    loop-break borrowed text, and stable sort results on VM, Cranelift JIT and
    native LLVM `-O3`
  - stable sort output compared with an independent Rust stable-sort reference
  - negative overlapping mutation, overlapping mutable slices, growth under a
    shared view, and owner move while a view is live remain rejected
- `crates/slime-lower/tests/r04_generated.rs`
  - 200 deterministic valid variants (100 loop-break loan variants, 100 sort
    field/ownership variants across direct index, `get_mut`, `first_mut`,
    mutable iteration and nested map `get_mut`) all accepted with verified MIR
  - 80 generated unsafe twins (40 owned-local loop-break escapes, 40 owner
    move/shared-view or overlapping-slice controls) all rejected for `E0409`
    / `E0404`

## Proof first

Proof commit: `a2b1bcdb`.

Before the implementation fixes:

- `cargo test --locked -p slime-mir --test passes shared_reborrows_through_exclusive_reference_authorize_sibling_arguments`
  failed with `E_ALIAS_CONFLICT`: `call arguments 0 and 1 violate Law of
  Exclusivity (overlapping mutable access to owner)`.
- `cargo test --locked -p slime-lower --test t06_repo_bench`
  failed at `reorder_revisions_by_bytes` with `E_ALIAS_CONFLICT`: `call arguments
  0 and 1 violate Law of Exclusivity (overlapping mutable access to this
  temporary expression)`.
- The supplied `sort.slime`, `sort-team.slime` and the repository benchmark all
  failed MIR verification with `E_ALIAS_CONFLICT` before the fix.
- `fn first(o: str) -> str { let r = loop { break o } r }` failed check with
  `E0409`: `borrowed view derived from local r cannot escape first`.
- The passing negative control `independent_mutable_reborrows_and_owner_writes_still_conflict`
  and the negative controls in `overlapping_mutation_and_owner_move_remain_illegal`
  passed before and after the change.

## Verification after the fix (implementation commit `428a4377`)

Commands use the repository-relative workspace and the environment above.
Observed results on implementation commit `428a4377`:

```sh
cargo test --locked -p slime-mir
# 15 lib unit + 18 passes.rs + 2 semantics_matrix: 35 passed, 0 failed

cargo test --locked -p slime-check
# 121 passed across the crate's unit and integration tests, 0 failed

cargo test --locked -p slime-lower --test r04_sort_reborrows --test r04_generated
# r04_generated: 2 passed (200 valid variants accepted, 80 unsafe twins rejected)
# r04_sort_reborrows: 5 passed (supplied sorts, all access forms, stable reference,
#   loop-break text, and negative controls on VM/JIT/native)

cargo test --locked -p slime-lower --test t06_repo_bench -- --nocapture
# 1 passed; T06_REPO_BENCH loc=493 repo_checksum=2512

cargo test --locked -p slime-lower --test lists_maps_closures
# 3 passed, 0 failed (unchanged baseline assertions)

cargo test --locked -p slime-lower --test t06_collections_parity
# 2 passed, 0 failed (includes Wasm execution)

cargo test --locked -p slime-lower --test borrow_cleanup --test slice_views \
  --test expressive_v04 --test scoped_collections --test collections \
  --test columns --test exchange --test task_borrow_failure --test generic_slices \
  --test t05_views_parity --test typed_resources --test aggregate_drop \
  --test ranges --test control_patterns --test t07_zero_copy_parity
# all targets passed, 0 failed (96 tests plus 1 ignored benchmark in columns)

cargo test --locked -p slime-cli --test owner_moves --test ticket16_loop_any_list
# owner_moves: 3 passed; ticket16_loop_any_list: 3 passed

cargo test --locked -p slime-mir --test passes ownership_check_scales_near_linearly
# repeated isolated runs passed after the fix (last 3 runs: 0.09-0.11 s each;
# initial runs while other agents were compiling exceeded the 5x timing gate)

cargo test --locked -p slime-lower --test ticket04_differential_fuzz
# 20 passed, 0 failed

cargo test --locked -p slime-lower --test e2e --test t10_dyn_closures_shared_parity
# e2e: 17 passed; t10_dyn_closures_shared_parity: 3 passed
```

The pre-fix proof commit fails the new tests as recorded above; the negative
controls pass in both states.

Supplied fixture CLI checks (files copied to a temporary directory, checked
without executing the invalid fixture):

```sh
slime check sort.slime       # exit 0, 0 errors
slime check sort-team.slime  # exit 0, 0 errors
slime check first.slime      # exit 0, 0 errors (loop-break borrowed text)
slime check move.slime       # exit 1, E0404 at :6:17
slime run sort-team.slime --backend vm|jit|native --no-record     # prints bo on all three
slime run first.slime --backend vm|jit|native --no-record         # prints 8 on all three
```

The same four `slime check` cases and three-backend runs were repeated with the
`cargo build --locked --release -p slime-cli` binary from commit `428a4377`
with identical results (`sort.slime`, `sort-team.slime`, `first.slime` exit 0;
`move.slime` exits non-zero with `E0404` at `:6:17`; `sort-team` prints `bo`
and `first` prints `8` on VM, JIT and native).

### Engine coverage

- VM, Cranelift JIT and native LLVM `-O3`: new sort/reborrow tests in
  `r04_sort_reborrows.rs` compare exact results against Rust references.
- Wasm: the shared MIR verifier/ownership pass is exercised before lowering, and
  `t06_collections_parity` runs its sort/collection program on CRANELIFT, native
  and freestanding Wasm; that suite passed unchanged.
- GPU: R04 changes are CPU ownership/checker rules and do not alter GPU
  lowering or shader generation; no GPU test is claimed by this order.

## Costs

- Production change is localized to MIR loan origin propagation and checker
  loop-origin traversal (6 files, 657 insertions / 42 deletions including all
  new tests).
- `ownership_check_scales_near_linearly_4x_size_within_5x_time` remains within
  the existing 5× bound when run without competing host load; the shared build
  host caused an isolated timing failure when several agents were compiling
  concurrently, and repeated isolated reruns passed.
- No compiled artifact size or package measurement is claimed by R04; A16 and
  final release-size checks remain with their owning orders/R19.

## Scorecard rows applicable to this order

- **A01 Correctness:** targeted R04, MIR, lower and CLI suites pass on the
  implementation commit; no new diagnostics tests fail.
- **A02 Ownership:** valid supplied sorts, direct indexing, `get_mut`,
  `first_mut`, mutable iteration, nested map `get_mut`, disjoint fields and
  loop-break borrowed text pass; overlapping mutation, owner moves and generated
  unsafe twins remain rejected. `owner_moves.rs` (144 paired cases) and the
  existing ownership corpus tests pass unchanged. The full 1,167-case Linux
  corpus referenced by R03 is not present in this base and is an open
  cross-order check.
- **A04 Everyday use:** `ticket16_loop_any_list.rs`, `t06_repo_bench.rs`,
  `lists_maps_closures.rs` and `t06_collections_parity.rs` pass unchanged;
  stable sorted contents match an independent reference across VM/JIT/native
  and Wasm through the existing parity suite.
- **A17 Compiler feedback:** ownership fixture/scaling test remains within its
  existing 5× scaling gate on an isolated run; no new compiler responder
  budget is claimed here.

Rows A05, A06, A08, A13 and A16 are not specific to this MIR/reborrow change;
their measurements remain with their owning orders and R19.

## Limits at the original submission

- The full R03 1,167-case unsafe corpus is not available on this base; only the
  144 paired `owner_moves.rs` cases, the slime-check tests and 80 generated
  unsafe twins were rerun here.
- R03 still held the checker and view files when the first submission
  stopped. The resumed run above supersedes that conflict.
- Full workspace `bash tools/ci.sh`, strict workspace clippy and Linux/Windows
  qualification were not run in this order; strict clippy has pre-existing base
  failures in `slime-syntax`, `slime-mir/src/move_states.rs`, and
  `slime-lower` unrelated to this change. `cargo clippy --no-deps` for the
  changed crates reported no new warnings from this change once pre-existing
  base lints are allowed.
- Linux x86-64 execution and external A17/A16 measurements remain open.

## Reproduction

From a clean checkout of the work branch with the pinned toolchain:

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-mir
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-check
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lower --test r04_sort_reborrows --test r04_generated
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lower --test t06_repo_bench -- --nocapture
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lower --test lists_maps_closures
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli --test owner_moves --test ticket16_loop_any_list
```

For the supplied fixtures, copy `docs/v0.1.0/evidence/0.0.10/sort.slime`,
`sort-team.slime` and `move.slime` into a temporary directory and run
`slime check` on each: `sort.slime` and `sort-team.slime` exit 0;
`move.slime` exits 1 with `E0404` at `:6:17`. Running `sort-team.slime` on
`--backend vm`, `jit` and `native --no-record` prints `bo` on each backend.

## Disjoint collections after review

Reviewer alder added `2a2c7880a399ec1a884ab0b023c29973bab2080d` after
reproducing two E0404 false rejections on the submitted revision. The
independent test changes only the selected field in each pair. The
`first_mut` sibling sort and `get_mut` sibling clear failed. The break
pair passed. At `1f66d2b6bccf9324b922a5d1679f3fa27fbeca4a`, alias loans
retain field prefixes up to collection storage. Overlapping writes,
including operations able to move the borrowed element, remain errors.
All three valid programs pass and all three overlapping twins fail.

The unchanged 400 to 1,600 block ownership test failed at 5.04x during
concurrent builds. Two of five isolated invocations also missed the 5x
limit at 5.03x and 5.20x. Even functions with no owned values scanned
changed move-state words at each outgoing edge. At
`e7350769ad542c5f52441958efa0f4a8243344bd` the verifier checks for types
requiring destruction once per function and for raw allocations at each
edge source. Either kind still gets the full drop calculation. No
additional per-block storage is retained. The five subsequent isolated
invocations passed, as did the full checker and MIR suite. Shared Apple
silicon host, Rust 1.100.1. R18 retains the controlled timing requirement.

```sh
export CARGO_BUILD_JOBS=2 SLIME_ENFORCE_TIMING=0
cargo test --locked -p slime-mir --test passes ownership_check_scales_near_linearly -- --test-threads=1
cargo test --locked -p slime-mir -p slime-check --no-fail-fast -- --test-threads=1
cargo test --locked -p slime-lower --test r04_disjoint_collections --test r04_sort_reborrows --test r04_generated --test t06_repo_bench --test lists_maps_closures --test t06_collections_parity --no-fail-fast
cargo test --locked -p slime-cli --test owner_moves --test ticket16_loop_any_list --test borrowed_storage --no-fail-fast
cargo clippy --locked -p slime-mir --all-targets --no-deps -- -D warnings
```

| Suite | Result | Log SHA-256 |
| --- | --- | --- |
| Isolated ownership | 5/5 | 6b813a8772a9db418b1355204a5a83985e348c7cdb4179b640c2eecc0b1f95ec |
| MIR and checker including R03 | 176/176 | 8b2a9a714e454e4bd8d0c6e87ab4f7b661512ff1deded24a038832f3cdb9fd74 |
| Lowering, unchanged repository benchmark in 10.36 s | 16/16 | 94d5b560cbf73032fb23229567d493b44e68317566f912431fb245a0f61a62e4 |
| CLI | 9/9 | d9fa8b528bd1d719ab6036a7c8fd3aa97ee8d1f4eeb76e91024f01781e3fab80 |
| MIR strict Clippy | clean | d52090161c115ca8299b9e20a7b84511e1c764ea1398b08dc2cf5b081dc639c3 |

The earlier full local `bash tools/ci.sh` at `f6772790` reported 18
green and 4 red gates. The workspace failed on the R06 executable
fixture, stale package hash, context timing under load, database and
LSP cases. Strict lint flagged an unwrap in syntax. The streaming WebAssembly
build failed its lock check and the native X11 ladder failed. These remain
visible outside the 201 focused checks. This work changes compiler analysis
only. No final release size or timing qualification is claimed.

## Independent re-review by alder

I did not write the repair. I reviewed `78c6ce89896e0b9876459578b29ca1fd8101edf0`
in a separate checkout on macOS 27.3.1 arm64, Rust 1.100.1, clang/LLD
23.1.8. The first review had found two legal disjoint collections rejected.
All three original pairs pass after the fix. My new independent pair holds
`g.a[i].words.first_mut()` across a clear of either `g.a` or `g.b`. The
pre-repair compiler at `056f2164` refused both. The resubmission accepts
only the sibling, retaining the storage obligation across a dynamic index.
A second check builds a scalar-only function with one conditional raw
allocation and asserts that the verifier emits one drop, only on the
initialized edge. Both new checks passed against the release libraries.

I reran the focused commands above with `--release`. The 176 checker and
MIR cases passed, including the unchanged scaling test, as did 16 lowering
cases including both supplied sorts, generated variants, the repository
benchmark (1.57 s), and the four-backend ASan/UBSan controls.
The additional independent cases can be replayed with these commands.

```sh
cargo test --locked --release -p slime-lower --test r04_disjoint_collections
cargo test --locked --release -p slime-mir --test r04_edge_alloc
```

### Shared-host scaling observations

Five more single-thread invocations of the unchanged release
`ownership_check_scales_near_linearly` test passed 3/5. Both misses are
retained below. To distinguish the patch from the base, I also compiled
the same `93de8585:crates/slime-mir/tests/passes.rs` with `rustc -O --test
--edition=2021` against the locked release `slime_mir` libraries from
`056f2164` (MIR identical to `93de8585`) and `78c6ce89`. I ran 20 pairs
with the same test filter and `--test-threads=1`, alternating candidate
first and base first. The shared system's one-minute load average was 16.
Every ratio above 5 is listed in run order for that group.

| Group | Within 5× | Misses, 400 blocks → 1,600 blocks |
|---|---|---|
| Additional release runs | 3/5 | 289.542 µs → 1.4995 ms (5.18×), 307.167 µs → 1.578833 ms (5.14×) |
| Paired base | 17/20 | 305.75 µs → 1.691292 ms (5.53×), 321.292 µs → 1.654958 ms (5.15×), 303.875 µs → 1.546458 ms (5.09×) |
| Paired resubmission | 18/20 | 297.666 µs → 1.564625 ms (5.26×), 289.833 µs → 1.460542 ms (5.04×) |

The variance occurs on both builds. These runs do not qualify performance.
R18 retains the controlled comparison and the 5× threshold.

| Re-review log | SHA-256 |
|---|---|
| Extra release repetitions | 72a438e223b6f4b1759099c2fdbd1ea05a9bea99096e69a02dd084f0b4f66d5e |
| Twenty pairs | 6a54533b8d80a3318fcc89cd0f47e48a9cda7cb8fdd72c65694f8efec074fdab |
| MIR and checker | 5b95ea95b8ba04a503739473588fb0b7168436423aea2406a7b0f37e210cd317 |
| Lowering | 8a701dbc6928ba4f1efe3913b547ce5a0a6b14adb9ab55f9e452dfe50172b259 |
| Collections parity | d73a8b472657971a4ed818db3f8088bf235830750b4f9b9908006b9dbb76d4e9 |

### Merged scaling failure and sparse live sets

Queue entry e9 on top of a15b9a14 measured 9.079 ms versus 1.744 ms
(5.20×). The gate correctly refused the merge. Failure record SHA-256
`92f149cb2171347577d41f88dc4c8184e8def38451fda2ce6cce588a1db572ec`.
In 15 individual debug processes on dd3cdd6c, three missed (5.10,
5.14, 5.07). Halving the snapshot group alone left two misses (5.03,
5.12). The second cost was merging every local word for every CFG
successor, including words with no live locals.

At 0c2e5423addf766be7f2091c21d91af5c681f17f, detached groups cover at
most 512 locals. A summary bit per 64 locals directs unions to populated
words. This costs one additional vector per local bitset, with one u64
per 4,096 locals rounded up. The new 8,193-local regression crosses two
summary boundaries, clears and repopulates a set and checks every bit.
The existing scaling test and 5× bound are unchanged.

On the same ARM64 host with two Cargo jobs, build the passes test with
`cargo test --locked -p slime-mir --test passes --no-run` and repeat
with `--release`. Run each displayed binary 15 times with the argument
`ownership_check_scales`. Debug and release each passed 15/15. Concurrent
builds were active. The controlled performance campaign remains with R18.

With `SLIME_ENFORCE_TIMING=0` for the regular suites (the above ownership
guard always runs), these also passed on this revision.

- `cargo test --locked -p slime-mir -p slime-check -- --test-threads=1` passed 178.
  Log SHA-256 `c14f5b459e8d8c649917d102d3644f7a603dc7012fda8812a3938775f131313e`.
- `cargo test --locked -p slime-lower --test r04_disjoint_collections --test r04_sort_reborrows --test r04_generated --test t06_repo_bench --test lists_maps_closures` passed 15.
  Log SHA-256 `f06b92999d86184ca4092b71e6a6cfa9471878c729b5160f25951b776fbcc50a`.
- `cargo clippy --locked -p slime-mir --all-targets --no-deps -- -D warnings` passed.
  Log SHA-256 `4ee19c3ddb301e7b8d9226a4a8f35c8cc68bb29853bdf8c3808ff56dfa3a1e99`.

### Independent check of the merged scaling repair

I (alder) did not write the repair. I tested the resubmission
`2768dbcaca7f16ac4fd0b55cd73740c6086e983e` in my isolated worktree.
Its only difference from `0c2e5423` is evidence. Both include integration
`a15b9a14`. I read the sparse union and move snapshot changes and found
no looser bounds, changed diagnostics or removed checks.

My test uses an owner write, a jump and a branch with a single successor
reading a view. For each of view IDs 63, 64, 511, 512, 4095, 4096 and 8192,
the verifier must accept a dead view and reject a live one with exactly
one E_ALIAS_CONFLICT. This crosses a bitset word, a move group and two
summary boundaries. All 14 cases passed in debug and release. As a negative
control, I used a separate archived copy of the submitted MIR crate and
limited `other.occupied.iter()` to its first entry with `.take(1)`. The
test failed as expected because the verifier missed the loan.

On the same shared arm64 host with one Cargo job I built the unchanged
passes test as described above and ran each binary 20 times with
`ownership_check_scales_near_linearly --test-threads=1`. Debug passed
20/20. Release passed 18/20. Two ratios exceeded the 5× limit
on this host. They were 297.292 µs → 1.612625 ms (5.42×) and
312.834 µs → 1.581416 ms (5.06×). Both remain in the record.
I repeated the alternating before/after comparison described above
against `056f2164` with the same unmodified test source (also identical
at `a15b9a14`). Each group passed 20/20 at a one-minute load average of
17.8. These observations are separate from R18's controlled measurements.

The replay commands for the checks below used `CARGO_BUILD_JOBS=1` and
`SLIME_ENFORCE_TIMING=0`. The ownership guard runs unconditionally.

```sh
cargo test --locked -p slime-check -p slime-mir --no-fail-fast -- --test-threads=1
cargo test --release --locked -p slime-lower --test r04_disjoint_collections --test r04_generated --test r04_sort_reborrows --test t06_repo_bench --test lists_maps_closures --test t06_collections_parity --no-fail-fast
cargo test --release --locked -p slime-cli --test owner_moves --test ticket16_loop_any_list --test borrowed_storage --no-fail-fast
cargo test --locked -p slime-mir --test r04_sparse_cfg
cargo test --locked --release -p slime-mir --test r04_sparse_cfg
```

| Test | Result | Log SHA-256 |
|---|---|---|
| Debug timing | 20/20 | cb2b7eda7d989f2f1df1d6b580db0e2680d2c8c00673016827fa66374e2ea8b7 |
| Release timing | 18/20 | a65e9472113b942f87e0c0d3f1dc875d0770d7d99c7855633b5e10ef88ffd7de |
| Paired base and candidate | 20/20 each | 31d2ba851b9b5a95dccfaca2b46e5cf1c016649841ac87bbe4e63c2734a01c62 |
| Checker and MIR | 178/178 | 8697cfdab555e3e71fcd698b0787ef940db2038e964117a40566c7d6f035aefa |
| Lowering and backend parity | 17/17 | 57f588ff1632e83539f32a6378471d8a3f04f7c4021b3b1b207852d4bb613db1 |
| CLI | 9/9 | 2e5359067ee93f3ed66463c1d8b11a5055f57205552be77ee5dbcac865493667 |
| Sort suite with retained loop view | 6/6 | f7b11d194e7700debc34b7c0548c8ab63b97ab514a6d76189009eb35fdcbcd54 |
| Sparse CFG, debug | 1/1 | 5ef86489fca78757073c8deb75aaa737136e3dda4f99994adf22ba8d930010bb |
| Sparse CFG, release | 1/1 | 13a10a459d4ecb26a5228027a4e7b0f20598032574f8106d397f030785415c34 |
| Missing word group control | failed as intended | 1d7a781e7d1e1328ccfda4624c996db2f073619b135e05f9aac5d6a80d63e3b5 |

### Independent decision for 2768dbca

I (larch) continued the review from alder's timing, mutation control,
checker, lowering and sparse debug runs above. I repeated the sparse
release check, finished the CLI checks and added a separate regression
in `r04_sort_reborrows.rs`. The first lowering total of 17 includes
two collection parity tests. With the extra regression I reran all six
tests of the sort suite alone.

A returned `str` passes through a loop break and stays live across
`sort_by` in a mutable iteration. Borrowing the sibling vector
`row.archive` must work. Changing only that field to `row.names` must
reject because sorting the borrowed collection can move the element.

```sh
cargo build --release --locked -p slime-cli
cargo test --release --locked -p slime-lower --test r04_sort_reborrows
```

Using the two source strings from `retained_loop_view_allows_only_a_disjoint_sort`,
I ran `target/release/slime check FILE --json` for both and
`target/release/slime run FILE --no-record --backend BACKEND` on the
valid one. CLI SHA-256 was
`6679991d885fdb448877343fd1a2243b01431d7a2fb7e3451403039c8cdc01f4`.
Valid diagnostics were empty, overlap returned E0409 and E0404. VM,
JIT and native each printed `saved\nc\nee\nbb\n`, which retains
the relative order of the equal lengths. Each stdout SHA-256 was
`6327f746efff2956241164a408f728543004fe25c2e1521108a9ce6486d8859e`.

I recommend accepting R04 subject to the merged gate. The checker
stops tracking named fields at the first index or range. It still
protects the containing collection against overlapping writes. Sparse
propagation and shared snapshots preserve the boundary cases above.
The two unpaired release timing failures warrant controlled timing
coverage by R18. The paired run reproduced no scaling failure on
either revision.
