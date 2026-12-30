# H08 evidence — Split the checker so eight tracks can work

## Revision and host

- Base: `v0.1.0/integration` at `4cc90f0be8d6851fd5decbd9e62a69d388bea7fd`, then
  merged `277f87ad33db70de63874a77c860d5663b1f65c0` in merge commit `db42b23a`,
  then merged `3d0dca12b504af23994f5f674a8b4f2900856fd9` in merge commit
  `7cb729d7`. The later integration delta touches only `bench/v008/ci/audit.py`,
  `bench/v03/w7/public-pin.json`, R19 evidence,
  `runtime/slime-rt-tasks/slime_tasks.c` and a tools test; it does not change
  any `slime-check`, lowering or diagnostics source, so the parity diagnostics,
  MIR and performance measurements below remain applicable.
- Code commit under test: `34a8d1e1975d992aca9c1364a9199777ff5428a9` (unchanged
  by the merges).
- Submitted `HEAD` adds the two integration merges and only this updated evidence
  record plus `probe.rs` under `docs/v0.1.0/evidence/orders/H08/`.
- Work branch: `v0.1.0/work/H08-split-the-checker-so-eight-tracks-can-wo`.
- Owned paths changed: `crates/slime-check/` only.
- Host: `BGM-D9NM7V4QQX`, Darwin 27.3.0 arm64, macOS 27.3.1, Apple M5 Max,
  18 logical cores, 128 GiB RAM.
- Tools: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`,
  Homebrew clang/LLVM 23.1.8, Node v26.15.1, Python 3.15.3, Git 2.56.1.

## What changed

- `crates/slime-check/src/checker.rs` went from 11,697 lines to 565 lines. Its code
  moved without logic edits into the required folders:
  `traits/`, `generics/`, `effects/`, `numeric/`, `errors/`, `iteration/`,
  `closures/`, `layout/` and `calls/`. Only visibility (`pub(crate)`/`pub(super)`),
  module paths and imports changed; moved bodies are otherwise verbatim.
- Each required folder exposes one entry file (`mod.rs`) and has its own test file
  (`tests.rs`). The new `crates/slime-check/tests/h08_module_layout.rs` guard
  asserts that layout and the 1,500-line ceiling.
- `t11.rs` moved to `effects/inference.rs`; `layout_cycles.rs` moved to
  `layout/cycles.rs`. `views.rs` (3,894 lines) was split mechanically into
  `views/{mod,return_loans,storage,loans,analyzer,walk}.rs`; `linear.rs`
  (1,607 lines) moved its state/frame helpers to `linear_state.rs`; `ty.rs`
  (1,539 lines) moved generic substitution into `generics/`.
- `tests/borrowed_storage.rs` (3,034 lines) was split mechanically into
  `tests/borrowed_storage/main.rs` and four part files; all 12 tests remain.
- No check, test, limit or diagnostic was weakened, skipped or deleted. Original
  function-name inventory is preserved (1,501 functions before; no missing names),
  and all 12 borrowed-storage tests remain.
- Largest file after the split: `src/linear.rs` at 1,449 lines. No `.rs` file in
  `crates/slime-check` exceeds 1,500 lines (guarded by test).

## Proof: the full suite

All commands used `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`.

```sh
cd "$REPO"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-check --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --workspace --all-targets -- -D warnings
```

Results on commit `34a8d1e1`:

After merging `277f87ad` and then `3d0dca12` (integration deltas outside `slime-check`), `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-check --no-fail-fast` was rerun after each merge: **164 passed, 0 failed** both times.


- `slime-check`: **164 passed, 0 failed, 0 ignored** (23 unit tests including the
  18 new per-folder tests, plus 141 integration tests including the split
  `borrowed_storage` target and `h08_module_layout`). Log hash
  `a56b380c70f8c0dd9901aa87137146a729fe057555fa449fea3904a9abf56341`.
- Workspace: **1,597 passed, 1 failed, 10 ignored** across 328 test targets. The
  one failure was the wall-clock-budget test
  `slime-cli --test ticket13_context_builtins`
  (`context_cli_answers_every_builtin_fast_and_under_300_tokens`:
  `Array.iter` took 208.8 ms against a 150 ms debug budget while the host load
  average was 37–50 from concurrent builders). The exact target rerun in
  isolation passed: `2 passed; 0 failed` (`ticket13-isolated.log`, hash
  `32f9718078b2ad34773038d06e40d8b30b434a8eff46a70e2aad03ac61c19328`).
  Workspace log (kept out of Git) hash
  `c7b73c62b710332cc25c3948f8264583c86958b5b4f53ce534d29a006938806b`.
- `slime-wasm` manifest: **10 passed, 0 failed**. Log hash
  `0451ce5c877af91623dd30d20d329adcacae00d028bd71fc5486569200c60bd2`.
- Workspace clippy with `-D warnings`: exit 0. Log hash
  `7484e88ebb9789984494d926ebb459b65c16c480e89a0bf36c90f37faf15e984`.

## Proof: byte-for-byte diagnostics and MIR

Baseline and candidate release CLI binaries were built from `4cc90f0b` and
`34a8d1e1` with the same locked release command:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --release -p slime-cli
```

### Diagnostics, every Slime file

Corpus: 1,169 `.slime` files under the repository (excluding `target/` and `.git/`),
enumerated with:

```sh
find . -name '*.slime' -not -path './target/*' -not -path './.git/*' | sed 's|^\./||' | sort > files.txt
```

Each file was checked with the base and candidate `slime check --json <relative-file>`
and the exit status plus stdout/stderr were serialized canonically per path.

- Base JSONL: 731,957 bytes, SHA-256
  `5890cbc7f240e1962c7e500b586763ede12050e5af9a1601ed469adc18b4ee0a`.
- Candidate JSONL: 731,957 bytes, same SHA-256.
- 191 nonzero checks in both runs; byte-for-byte identical JSON/text output.

### Diagnostics and MIR, every Slime file

`probe.rs` (committed beside this record) parses and lowers each file with the
manifest edition, renders diagnostics, and emits the MIR debug form when checking
succeeds. One non-semantic field is stripped: `SpecializationCost { lowering:
Duration }` is a wall-time measurement embedded in the Debug print and varies
between runs of the same binary; the probe drops only lines starting with
`lowering:`.

```sh
# In a temp directory, with $BASE pointing at a checkout of 4cc90f0b and
# $CAND at the candidate checkout:
mkdir -p "$WORK/probe/src"
cp docs/v0.1.0/evidence/orders/H08/probe.rs "$WORK/probe/src/main.rs"
# Cargo.toml uses path dependencies on slime-check, slime-diagnostics, slime-hir,
# slime-lower, slime-pkg and slime-syntax from the checkout being measured.
CARGO_TARGET_DIR="$REPO/target" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo build --release --manifest-path "$WORK/probe/Cargo.toml"
"$BASE/target/release/h08-probe" emit "$BASE" $(cat files.txt) > base-emit.txt
"$CAND/target/release/h08-probe" emit "$CAND" $(cat files.txt) > cand-emit.txt
cmp base-emit.txt cand-emit.txt
shasum -a 256 base-emit.txt cand-emit.txt
```

Results:

- Corpus: 1,169 files; 903 emitted MIR and 266 emitted diagnostics only
  (parse/HIR/check errors).
- Both outputs: **811,727,597 bytes**, SHA-256
  `c6eb8b11f1c4efeed28e838cacaf79571f1a5fee6dd80749bec314d48a1279e8`.
- `cmp` exit 0; normalized diagnostics and MIR are byte-identical on every file.

## Proof: no more than 2% slower, size cost

Alternating base/candidate runs of `probe bench` on the same 1,169-file corpus,
three repetitions per process, six process pairs (order reversed every pair),
using `/usr/bin/time -l` to read retired instructions and cycles in addition to
probe wall timings. Example invocation:

```sh
/usr/bin/time -l "$CAND/target/release/h08-probe" bench "$CAND" 3 $(cat files.txt)
```

The full sample is in `bench-cycles.jsonl` (outside Git; hash
`a77f07e5d332d137a68bd90aa81879bbe4155b2282a23126366c024e8d4771e2`).
Candidate/base ratios:

| Measure | Median | Mean | Min | Max |
| --- | --- | --- | --- | --- |
| Instructions retired | 0.999445 | 0.999008 | 0.994338 | 1.001247 |
| Cycles elapsed | 0.977049 | 0.990109 | 0.893793 | 1.147863 |
| Wall total | 0.939713 | 0.942088 | 0.475711 | 1.272115 |
| Wall check only | 0.936135 | 0.938808 | 0.437818 | 1.305494 |

A second eight-pair run (five repetitions per process) gave process CPU-time
ratio median 0.999066, mean 1.001579, trimmed mean 1.000351 (`bench-5x8.jsonl`,
hash `7bcab1e1dd14aaeb3f7d92a4bf8090426c9c7a6ed92dd6f07d7ba6c4b67cfdb9`).
The host was shared with up to six concurrent builders (load average 16–50), so
wall and cycle samples include scheduler noise; retired instructions stayed
within +0.13% worst case and -0.57% best case, with all central estimates below
1.00. Nothing is more than 2% slower on the measured workload.

Release binary size: base `26,521,184` bytes, candidate `26,526,704` bytes,
delta `+5,520` bytes (**+0.021%**, under the 1% guard).

## Cost, limits and remaining risks

- Diff cost: 52 files changed, +18,974/-18,382 lines (net +592, mostly the 18 new
  per-folder unit tests and the 54-line structural guard); crate file count
  39 → 82; crate lines (all files) 32,688 → 33,280. Largest file 11,697 → 1,449
  lines.
- Build cost: clean release `slime-cli` build at base 106 s; candidate rebuild
  after the split 73 s under concurrent load. Full workspace test run took about
  26 minutes on the heavily loaded host.
- `bash tools/ci.sh` was not run locally; workspace tests, `slime-wasm` tests
  and workspace clippy were run. Hosted Linux/Windows and full gate results on
  the draft PR remain open.
- The workspace run's one load-sensitive timing failure was rerun green in
  isolation; rerun the full workspace suite on a quiet host before accepting.
- Raw MIR Debug includes non-semantic `SpecializationCost.lowering` durations;
  the byte-for-byte proof strips only those lines and leaves diagnostics and MIR
  structure untouched.
- The nine required feature folders and `views/` each have one `mod.rs` entry
  and `tests.rs`; `checker.rs` pairs with `checker/` for core submodules to stay
  under 1,500 lines. `views/`, `linear_state.rs` and `ty.rs` reductions are
  mechanical splits for the line ceiling, not behavior changes.
- A01: covered by full suite + exact parity on all repository `.slime` files.
  A17: protected regression check above; the full F100/100k-line p95 budgets
  remain governed by the existing A17/V05 work and were not re-run by H08.
