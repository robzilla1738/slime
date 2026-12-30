# H11 · Split the VM and JIT

## Result

Split `crates/slime-vm/` and `crates/slime-cranelift/` into the same seven
operation groups used by H09: `calls/`, `iter/`, `text/`, `numeric/`,
`conc/`, `gpu/` and `patterns/`. No file under either crate is over 1,500
lines, all generated-corpus results and traps match the base build, and
`git diff --check origin/v0.1.0/integration...HEAD` exits 0.

## Revisions and build identity

- Base: `3d0dca12b504af23994f5f674a8b4f2900856fd9` (`origin/v0.1.0/integration`,
  R19 final re-accepted base), merged into this branch at
  `e05078d6c0940b210ecd386472a43567969cb2c9`.
- Operation split implementation: `1b83a0dbf53bcb3891e7b49eba971d9971eaf41c`.
- Whitespace-only fix: `e1483f56c7b703585a9880762fea677f1a39b8ff`.
- Build source commit for every release-binary, corpus, guard and focused
  measurement below: `e5b00f603de55ae0719ac916eb94ba64fa410774` (source
  identical to `e05078d6` outside the previous evidence README). The final
  submitted commit adds only this evidence README on top of that source
  commit (the compiler source tree is identical).
- Machine: macOS 27.3.1 (Darwin 27.3.0 arm64, 18 logical CPUs), shared Apple
  silicon host.
- Tools: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1
  (3acc79c0c 2026-11-05)`, Homebrew clang/LLD 23.1.8, Node v26.15.1,
  Python 3.15.3. `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0` was set for
  all builds and tests.

The base refresh `277f87ad..3d0dca12` changed only
`runtime/slime-rt-tasks/slime_tasks.c`, `bench/v008/ci/audit.py`,
`bench/v03/w7/public-pin.json`, R19 evidence and a Node test; no file under
`crates/slime-vm/` or `crates/slime-cranelift/` changed.

## Layout, line limits and whitespace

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
the Cranelift GPU folder owns the verification gate on the compile path.

Files over 1,500 lines at base `3d0dca12`:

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

After `e5b00f60`, the largest `.rs` file in either owned crate is
`crates/slime-cranelift/src/lower.rs` at 1,478 lines; no file exceeds 1,500
lines (largest VM file: `crates/slime-vm/src/vm.rs`, 1,269 lines). Owned
Rust sources changed from 37,403 lines in 48 files to 38,567 lines in 109
files, from module headers and visibility changes only. All 15 differential
tests remain (7 in `tests_a.rs`, 8 in `tests_b.rs`, included into `main.rs`
so their exact top-level test names are unchanged).

```sh
find crates/slime-vm crates/slime-cranelift -name '*.rs' -print0 \
  | xargs -0 wc -l | sort -n
find crates/slime-vm crates/slime-cranelift -name '*.rs' -print0 \
  | xargs -0 wc -l | awk '$1 > 1500 && $2 != "total"'
# expected and observed: no output (awk exits 1 because no rows matched)

git diff --check origin/v0.1.0/integration...HEAD
# expected and observed: no output, exit 0
```

## Proof tied to submitted build `e5b00f60`

Release binaries were built with `cargo build --locked --offline --release -p
slime-cli` on the same host: base binary from `3d0dca12`, after binary from
`e5b00f60`.

- Base binary (`3d0dca12`, clean release build from scratch): 26,521,184 B,
  SHA-256 `ae0074cfe990b0e63768e66ff43258baa2de0da5e29aff0a5968713b46e2de4a`
  (150.51 s).
- After binary (`e5b00f60` source, identical code to `e05078d6`; clean release
  build from scratch): 26,529,904 B, SHA-256
  `c42d3853b060e3b0acfe95f24ab31802aa3be945169f70a6b2e838a3c152dc46`
  (94.89 s). Delta +8,720 B (+0.033%, under the 1% growth limit). A second
  independent clean-target build produced the same 26,529,904 B size and
  SHA-256 `5fc00b33ffa35f310d6050e135416cc4851e0615181360ff5c76c1a66b8fb5f0`;
  the binary size and delta are stable, while the exact binary hash varies
  across independent clean build directories.

```sh
cargo build --locked --offline --release -p slime-cli
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked --offline -p slime-vm -p slime-cranelift --no-fail-fast
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo clippy --locked --offline -p slime-vm -p slime-cranelift --all-targets -- -D warnings
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
SLIME_ENFORCE_TIMING=1 RUST_TEST_THREADS=1 \
  cargo test --locked --offline --release -p slime-cranelift --test differential \
  diff_table_ops_extended_and_callback_hot_swap -- --exact --nocapture
node --test tools/tests/r19_cedar_fiber_recording_flush.test.mjs
```

Observed on `e5b00f60`:

- `slime-vm` and `slime-cranelift` tests: passed (44.52 s).
- Strict Clippy for both owned crates: passed, zero warnings (35.53 s).
- `slime-wasm` standalone tests: 10 passed, 0 failed (5.60 s).
- JIT performance guard: 1 passed, 0 failed; callback hot-swap
  `total=318.209µs` (20 ms limit) (28.17 s including release test compile).
- R19 fiber-recording Node regression: 2 passed, 0 failed.

Generator corpus proof, run with both exact release binaries (H07
`slime-fuzz` crate from `v0.1.0/next`):

```sh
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

Both exact binaries passed every check: 4/4 positive programs for each of
four seeds on VM and JIT; 1/1 trap; 11/11 ownership rejections; 18/18
general rejections; and 4/4 on all five engines (VM, JIT, native, Wasm and
GPU oracle). A direct byte comparison of stdout, stderr and exit status for
the 46 generated files (16 positive on VM and JIT, 1 trap on VM and JIT, 11
ownership and 18 rejection files through `slime check`) ran 63 invocations
per binary with zero mismatches; both had 32 zero-exit and 31 nonzero-exit
runs, so expected refusals and traps are unchanged.

```sh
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

A failing control at base `3d0dca12` is the line-limit command above: it
reports 8 files over 1,500 lines (maximum 5,127). The passing control is the
same command on `e5b00f60` (no rows), `git diff --check
origin/v0.1.0/integration...HEAD` (exit 0), and the matching base/after
corpus checks. Trap and rejection controls must fail and do fail with
nonzero exit status on both builds (31 of 63 runs).

Full offline workspace suite on `e1483f56` (the split/whitespace source
immediately before the `3d0dca12` base refresh; exit 0, 0 failed targets,
1443.17 s real) passed with:

```sh
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
```

After merging `3d0dca12`, the focused tests above were rerun on `e5b00f60`;
the base refresh changed no owned crate source.

## Costs, artifacts and risks

- Wall time on the final build: base clean release build 150.51 s; after
  clean release build 94.89 s; owned crate tests 44.52 s; strict Clippy
  35.53 s; wasm tests 5.60 s; JIT guard 28.17 s. Source growth +1,164 Rust
  lines across 61 additional `.rs` files; binary growth +8,720 B (+0.033%).
- Performance guard files under `tools/` and CI workflows were not changed.
- Large logs are kept outside Git (SHA-256 recorded here):
  - `compare-corpus-final3.log`: `0cb6e34f0fac5b448cd827c6573862ae7cb4a640b36b56ae0418f85a60bcaed3`
  - `fuzzcheck-final3/*.log` combined in sorted order:
    `33d60d41c069969bc4746f41f33e1faf9457d29131ff63dbd6821382925ab6fd`
  - `crate-tests-final3.log`: `5bf2f9a55c793528fc62309a6a44352b5f004c005dec0d8d457ab2970e36391e`
  - `clippy-final3.log`: `c9d0ec22c2c9ae2451b54ad684588029d334c6b67a8bda27a0f87e01a4ff717c`
  - `perf-guard-final3.log`: `f21eb69c932ed82ba9d3ec93bf3597d61d63611e772f72459022f49c64953b58`
  - `wasm-tests-final3.log`: `394790d8889d99177df1c531c489c7422bbae7b61afd5940783d6316a2c38c56`
  - `r19-cedar-test.log`: `0f70d9e7783bcb4714c240547fc57dbb84f02e6a04531d8f80b44a6ba3ea0843`
  - `clean-base-build.log`: `feac6255f21d480abd50a278493f3bd9d1c1f85ab26b6894931d2f1b8716ea11`
  - `clean-after-build.log`: `7772353078da28ca31c22c49703ba4c9c91690020590fbee634eeca4f54a9579`
  - `clean-after-build2.log`: `321045d910dda6eb5c3ab2e6feb503f1d026781224089e427f5e141c702d1aee`
  - `line-counts-before-3d0dca12.txt`: `d4d9931cff418977e5953edd38c07be4ed8c1cf866fe6c0c9ed05313e9f26127`
  - `line-counts-after-e05078d6.txt`: `f94da047b2a89db39785df67c4cbafc82d11c05240415d301f19e3b4c1739f36`
  - `workspace-tests-final2.log`: `a7d7794383dc75850cc6c8163317efee3049e6ab77245b9b901c6f3897e1ccc9`
- Remaining risk / still not true: H09 had not yet pushed its branch when
  this order completed; the seven top-level operation directory names match
  H09.md, but intra-folder filenames are independent. Cranelift still has
  no GPU kernel lowering, so its `gpu/` entry is the `@gpu` subset verifier
  used by full JIT verification. The full `tools/ci.sh` 22-gate run was not
  repeated end-to-end on this shared host; the full offline workspace suite
  passed on `e1483f56`, and the focused tests, exact-build corpus and JIT
  guard passed on `e5b00f60`. The ledger's pre-existing open checks (R18
  timing misses, E01/E08/R02/R12/R19) are unchanged and not claimed as
  closed by H11.
