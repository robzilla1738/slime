# H11 · Split the VM and JIT

## Result

Split `crates/slime-vm/` and `crates/slime-cranelift/` into the same seven
operation groups used by H09: `calls/`, `iter/`, `text/`, `numeric/`,
`conc/`, `gpu/` and `patterns/`. No file under either crate is over 1,500
lines, and VM/JIT results and traps are unchanged.

- Initial base: `4cc90f0be8d6851fd5decbd9e62a69d388bea7fd`
  (`origin/v0.1.0/integration`).
- Re-accepted R19 base: `277f87ad33db70de63874a77c860d5663b1f65c0`
  (`origin/v0.1.0/integration`), merged into the work branch at
  `e7e39fd9a8055414d572ce2e2f8992288a11bbc7`. That merge changed only
  R19 test-harness/docs files (`crates/slime-cli/tests/owner_moves.rs`,
  `crates/slime-llvm/tests/t18_asin_acos_parity.rs`,
  `docs/v0.1.0/evidence/orders/R19/README.md` and
  `tools/tests/r19_review_harness_fixes.test.mjs`); no file under
  `crates/slime-vm/` or `crates/slime-cranelift/` changed.
- Implementation commit: `1b83a0dbf53bcb3891e7b49eba971d9971eaf41c`
  (`v0.1.0/work/H11-split-the-vm-and-jit`). The branch also contains merge
  commit `e7e39fd9a8055414d572ce2e2f8992288a11bbc7` and this evidence
  update; the submitted HEAD includes all of them.
- Machine: macOS 27.3.1 (Darwin 27.3.0 arm64, 18 logical CPUs), shared Apple
  silicon host.
- Tools: `rustc 1.100.1 (20ddd0177 2026-11-25)`, `cargo 1.100.1
  (3acc79c0c 2026-11-05)`, Homebrew clang/LLD 23.1.8, Node v26.15.1,
  Python 3.15.3. `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0` was set for
  all builds and tests.

## Re-acceptance merge check (277f87ad)

After the R19 harness fixes re-accepted integration at `277f87ad`, that base
was merged into the work branch at `e7e39fd9`. The merge did not touch any
file in either owned crate, so the compiler-source corpus proof above is
unchanged. Focused proof was rerun on the merged tree:

```sh
git merge --no-edit origin/v0.1.0/integration
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked -p slime-vm -p slime-cranelift --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo clippy --locked -p slime-vm -p slime-cranelift --all-targets -- -D warnings
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked -p slime-cli --test owner_moves
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked -p slime-llvm --test t18_asin_acos_parity
```

Results on `e7e39fd9`: crate tests passed in 33.36s; strict Clippy passed;
`owner_moves` 3 passed, 0 failed; `t18_asin_acos_parity` 2 passed, 0 failed.
`swarm.py verify --source "$PWD"` also passed with all 427 source items
traced.

## Layout and line limits

The seven operation directories exist at the source root of both crates:

| Group | `slime-vm/src/` | `slime-cranelift/src/` |
| --- | --- | --- |
| `calls/` | invoke, FFI/extern, shared/fat pointers, capability statements, intrinsic dispatch | call terminator, capability statements, extern/FFI, shared/fat runtime, intrinsic stubs |
| `iter/` | table/columns/slice statements and rvalues, collection helpers | table/columns/slice statements and rvalues, table/columns/buffer runtime |
| `text/` | string bytes and print statements | print lowering and print runtime hooks |
| `numeric/` | numeric ops, casts, math intrinsics | numeric ops, casts, math intrinsics and math runtime hooks |
| `conc/` | task scheduling, atomics, channels, locks, reactor waits, ParForReduce | atomics, channels, locks, task scopes, reactor waits, ParForReduce |
| `gpu/` | GPU reference oracle implementation | `@gpu` subset validation on the JIT compile path |
| `patterns/` | places, references, aggregate/value helpers | places, aggregates, drops, allocation/table-action runtime |

`gpu_oracle.rs` remains the public VM path as a thin re-export into `gpu/`;
the Cranelift GPU folder owns the verification gate because this JIT has no
GPU kernel execution lowering.

Files over 1,500 lines before the split (base `4cc90f0b`):

```text
5127 crates/slime-vm/src/vm.rs
2137 crates/slime-vm/src/gpu_oracle.rs
4493 crates/slime-cranelift/src/lower.rs
3322 crates/slime-cranelift/src/runtime.rs
2390 crates/slime-cranelift/src/conc.rs
2212 crates/slime-cranelift/src/session.rs
1783 crates/slime-cranelift/src/trampoline.rs
2096 crates/slime-cranelift/tests/differential.rs
```

After the split, the largest `.rs` file in either owned crate is
`crates/slime-cranelift/src/lower.rs` at 1,478 lines; no file exceeds 1,500
lines (largest VM file: `crates/slime-vm/src/vm.rs`, 1,269 lines). Total
owned Rust sources grew from 37,403 lines in 48 files to 38,572 lines in
109 files, from module headers and visibility changes only. The split kept
all 15 differential tests (7 in `tests_a.rs`, 8 in `tests_b.rs`, included
into `main.rs` so their exact top-level test names are unchanged).

```sh
find crates/slime-vm crates/slime-cranelift -name '*.rs' -print0 \
  | xargs -0 wc -l | sort -n
find crates/slime-vm crates/slime-cranelift -name '*.rs' -print0 \
  | xargs -0 wc -l | awk '$1 > 1500 && $2 != "total"'
# expected and observed: no output (awk exits 1 because no rows matched)
```

## Proof: tests, clippy, corpus parity

The generator corpus came from the accepted H07 `slime-fuzz` crate on
`v0.1.0/next`; base and after `slime-cli` release binaries were built from
`4cc90f0b` and `017a973b` on the same host. Base binary size
26,521,184 B (SHA-256 `8328a7ab2bc7c528f856493b04cd399e2286d3b6c36a623e95579ec649037407`);
after binary size 26,529,904 B (SHA-256
`824d05d23227e590037faa8bc94bf6ff5b965e8c96ed66491e7af509b061e931`),
+8,720 B (+0.033%, under the 1% guarded binary growth limit).

```sh
# From the work branch:
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked -p slime-vm -p slime-cranelift --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo clippy --locked -p slime-vm -p slime-cranelift --all-targets -- -D warnings
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked --workspace --no-fail-fast
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --manifest-path crates/slime-wasm/Cargo.toml --all-targets -- -D warnings
cargo build --locked --release -p slime-cli
```

Results on the final tree:

- `slime-vm` and `slime-cranelift` crate tests: all passed (VM library and
  integration tests including 5 GPU-oracle integration tests; Cranelift all
  integration tests including 15 differential tests, 5 inline buffer tests,
  6 net-park tests, 2 concurrency tests, 5 session tests and 1 trampoline
  test). Log: 40.18s.
- Strict Clippy for both crates and for the whole workspace and standalone
  `slime-wasm`: passed, zero warnings (workspace clippy 45.63s; wasm clippy
  16.29s).
- `slime-wasm` standalone tests: 10 passed, 0 failed (41.52s).
- Full workspace tests (`SLIME_ENFORCE_TIMING=0`): 323 targets passed, and
  2 `slime-cli` targets failed under shared-host interference: `ticket13_context_builtins`
  (`slime context .hypot` took 1.139 s against a 150 ms debug budget while
  other agents were running full suites on the same host) and
  `ticket15_everyday_ops` (two tests use fixed temporary directory names
  `slime_t15_gpu` / `slime_t15_flat_map_neg`; concurrent agent suites
  removed each other's files: "No such file or directory"). Both targets
  were rerun individually and passed: `ticket13_context_builtins` 1 passed,
  `ticket15_everyday_ops` 3 passed. The workspace log wall time was
  1704.32s. The workspace run started before the final path-only restore of
  `crates/slime-cranelift/src/conc.rs` and differential-test `include!`
  layout; the final tree was then revalidated with the crate tests, strict
  Clippy, wasm tests, release build, generator corpus and JIT guard all
  passing.
- `target/release/slime test examples/01_hello_math.slime`: 3 passed,
  0 failed.

Generator corpus proof (H07 generator, independent Rust oracles):

```sh
# On both base and after release binaries:
for seed in 42 7 123 20261228; do
  slime-fuzz check --slime "$BIN" --dir "target/h11/pos-$seed" --seed "$seed" \
    --count 4 --engines vm,jit
done
slime-fuzz check --slime "$BIN" --dir target/h11/trap --seed 1 --mode trap \
  --engines vm,jit
slime-fuzz check --slime "$BIN" --dir target/h11/own --seed 1 --mode ownership \
  --count 11 --engines check
slime-fuzz check --slime "$BIN" --dir target/h11/rej --seed 1 --mode reject \
  --count 18 --engines check
slime-fuzz check --slime "$BIN" --dir target/h11/all --seed 42 --count 4 \
  --engines vm,jit,native,wasm,gpu-oracle
```

Both binaries passed every check: 4/4 positive programs for each of four
seeds on VM and JIT; 1/1 trap; 11/11 ownership rejections; 18/18 general
rejections; and 4/4 on all five engines (VM, JIT, native, Wasm and GPU
oracle). A direct byte comparison of stdout, stderr and exit status for the
46 generated files (16 positive run on VM and JIT, 1 trap run on VM and JIT,
11 ownership and 18 rejection files through `slime check`) executed 63 runs
per binary with zero mismatches; both had 32 zero-exit and 31 nonzero-exit
runs, so expected refusals and traps remained unchanged.

```sh
# Direct comparison command shape used for the 46-file corpus:
for f in target/h11/corpus/*/*.slime; do
  case "$f" in
    *positive-*|*trap-1*)
      for backend in vm jit; do
        diff <("$BASE" run "$f" --backend "$backend" --no-record 2>&1; echo rc=$?) \
             <("$AFTER" run "$f" --backend "$backend" --no-record 2>&1; echo rc=$?)
      done ;;
    *)
      diff <("$BASE" check "$f" 2>&1; echo rc=$?) \
           <("$AFTER" check "$f" 2>&1; echo rc=$?) ;;
  esac
done
```

A failing control at the base is the line-limit command above: it reports
8 files over 1,500 lines (maximum 5,127). The passing control is the same
command on `017a973b` (no rows) together with the passing base/after
corpus checks. Trap and rejection controls must fail and do fail with
nonzero exit status on both builds (31 of 63 runs).

JIT performance guard (same command as `tools/perf_gate.sh`, run with
`SLIME_ENFORCE_TIMING=1 RUST_TEST_THREADS=1` and release build):

```sh
SLIME_ENFORCE_TIMING=1 RUST_TEST_THREADS=1 \
  cargo test --locked --release -p slime-cranelift --test differential \
  diff_table_ops_extended_and_callback_hot_swap -- --exact --nocapture
```

Observed `test result: ok. 1 passed; 0 failed`; callback swap generated+verified+compiled+published
in `total=373.375µs` (portable limit 20 ms). Release build 62.65s; guard
test 31.29s including release test compile.

## Costs, artifacts and risks

- Wall time: workspace test run 1704.32s real; final crate tests 40.18s;
  wasm tests 41.52s; workspace clippy 45.63s; wasm clippy 16.29s; final
  release rebuild 62.65s; JIT guard 31.29s.
- Source growth: +1,169 Rust lines across 61 additional `.rs` files
  (headers and visibility only); binary growth +8,720 B (+0.033%).
- Performance guard files under `tools/` and CI workflows were not changed.
- Large logs are kept outside Git (hashes recorded here):
  - `workspace-tests-after.log`: `1429609766d1bd198048e9d9fcc8da81cb2d698e9c7aa5c36f73081fb87d5167`
  - `crate-tests-final.log`: `053de826c3fd28704472f72f4028377475ef2de610f3738d83ee2fab378a48e2`
  - `wasm-tests.log`: `fdd75933746a7e30ff15893185d7310c710813758bf2ed619c0598a86e9ea5ec`
  - `workspace-clippy.log`: `a6dbf1fa2dec68651417e19dd776bd44a6e18f1f96f8843917239e882c69750f`
  - `wasm-clippy.log`: `259814566c619d4cc1b03d64093eb05a543ff46929f8eb98bb63268141ea7b5c`
  - `perf-guard-jit.log`: `3bfc96ff26fb21177f16d2ddd60b22d3198862dd049fd95c3b09d39eca5ba2d2`
  - `compare-corpus.log`: `0cb6e34f0fac5b448cd827c6573862ae7cb4a640b36b56ae0418f85a60bcaed3`
  - `rerun-ticket13.log`: `bb8c4abdc8df7ee948e8189b954f7cf7674d988ca12440e5cef7c5f48971548d`
  - `rerun-ticket15.log`: `97fef564f0c6a519e41fd1366cdfcdcb2d9726fdb6d6d277f531d8159126f36e`
  - `line-counts-before.txt`: `d4d9931cff418977e5953edd38c07be4ed8c1cf866fe6c0c9ed05313e9f26127`
  - `line-counts-after.txt`: `dce3ec7b4f2929d9e740c1f61257efd321934e493fd29e2af9d19dba5dd0f682`
  - combined `fuzzcheck/*.log` (sorted file order):
    `f6ca770d4edbf61d1cfd40a0997ec7bd9485657da78f55b3ec78cf2d24f02034`
  - `crate-tests-merged.log`: `c81f8af00590c11f6a5384a16f3d3bb935b81df282e1184b35813839e4da9a9a`
  - `clippy-merged.log`: `4f455ede7a17f61a387946cc8af8d504bc01afec2c97fd44c81a66629674a66b`
  - `owner-moves-merged.log`: `55e5a374339cf72e4752d84a69185067fcf0aa224ba8bc05c5d4649c86c8c95f`
  - `t18-merged.log`: `f4c522c0a8b7771a699c2f5edf9018b26239fa13e1faefabbb7a5569f6a0b55a`
- Remaining risk / still not true: H09 had not yet pushed its branch when
  this order completed; the seven top-level operation directory names match
  H09.md, but intra-folder filenames are independent. Cranelift still has
  no GPU kernel lowering, so its `gpu/` entry is the `@gpu` subset verifier
  used by full JIT verification. The full `tools/ci.sh` 22-gate run was not
  repeated end-to-end on this shared host; the workspace suite, strict
  Clippy, standalone Wasm tests and relevant JIT guard were run. The
  ledger's pre-existing open checks (R18 timing misses, E01/E08/R02/R12/R19)
  are unchanged and not claimed as closed by H11.
