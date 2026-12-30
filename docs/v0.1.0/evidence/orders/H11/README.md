# H11 · Split the VM and JIT

## Result

Split `crates/slime-vm/` and `crates/slime-cranelift/` into the same seven
operation groups used by H09: `calls/`, `iter/`, `text/`, `numeric/`,
`conc/`, `gpu/` and `patterns/`. No file under either crate is over 1,500
lines, all generated-corpus results and traps match the base build, and
`git diff --check origin/v0.1.0/integration...HEAD` exits 0.

## Revisions and build identity

- Base: `277f87ad33db70de63874a77c860d5663b1f65c0` (`origin/v0.1.0/integration`,
  R19 repaired base with qualification test-harness fixes), merged into this
  branch at `e7e39fd9a8055414d572ce2e2f8992288a11bbc7`.
- Operation split implementation: `1b83a0dbf53bcb3891e7b49eba971d9971eaf41c`.
- Whitespace-only fix: `e1483f56c7b703585a9880762fea677f1a39b8ff`.
- Build source commit for every release-binary, corpus, guard and focused
  measurement below: `e1483f56c7b703585a9880762fea677f1a39b8ff`. The final
  submitted commit adds only this evidence README on top of that source
  commit (the compiler source tree is identical).
- Machine: macOS 27.3.1 (Darwin 27.3.0 arm64, 18 logical CPUs), shared Apple
  silicon host.
- Tools: `rustc 1.100.1 (20ddd0177 2026-11-25)`, `cargo 1.100.1
  (3acc79c0c 2026-11-05)`, Homebrew clang/LLD 23.1.8, Node v26.15.1,
  Python 3.15.3. `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0` was set for
  all builds and tests.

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

Files over 1,500 lines at base `277f87ad`:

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

After `e1483f56`, the largest `.rs` file in either owned crate is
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

## Proof tied to build `e1483f56`

Release binaries were built with `cargo build --locked --offline --release -p
slime-cli` on the same host: base binary from `277f87ad`, after binary from
`e1483f56`.

- Base binary: 26,521,184 B, SHA-256
  `71d8f6ddee750a93d020c8761aa0df4a37455d7057635c12382ca16816d4ec7a`
  (release build 113.46 s).
- After binary (`e1483f56`): 26,521,936 B, SHA-256
  `8d2879e74cc62fb8f27bbc7cb684c0a7b5a08614d886638357931df3bbc4939d`
  (release build 69.22 s). Delta +752 B (+0.003%, under the 1% growth limit).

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
```

Observed on `e1483f56`:

- `slime-vm` and `slime-cranelift` tests: passed (22.75 s).
- Strict Clippy for both owned crates: passed, zero warnings (7.97 s).
- `slime-wasm` standalone tests: 10 passed, 0 failed (5.17 s).
- JIT performance guard: 1 passed, 0 failed; callback hot-swap
  `total=284.416µs` (20 ms limit) (19.28 s including release test compile).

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

A failing control at base `277f87ad` is the line-limit command above: it
reports 8 files over 1,500 lines (maximum 5,127). The passing control is the
same command on `e1483f56` (no rows), `git diff --check
origin/v0.1.0/integration...HEAD` (exit 0), and the matching base/after
corpus checks. Trap and rejection controls must fail and do fail with
nonzero exit status on both builds (31 of 63 runs).

Full offline workspace suite on the exact build source `e1483f56`:

```sh
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
```

Observed: exit 0, 0 failed targets, 1443.17 s real.

## Costs, artifacts and risks

- Wall time on the final build: base release build 113.46 s; after release
  build 69.22 s; owned crate tests 22.75 s; strict Clippy 7.97 s; wasm tests
  5.17 s; JIT guard 19.28 s. Source growth +1,164 Rust lines across 61
  additional `.rs` files; binary growth +752 B (+0.003%).
- Performance guard files under `tools/` and CI workflows were not changed.
- Large logs are kept outside Git (SHA-256 recorded here):
  - `compare-corpus-final.log`: `0cb6e34f0fac5b448cd827c6573862ae7cb4a640b36b56ae0418f85a60bcaed3`
  - `fuzzcheck-final/*.log` combined in sorted order:
    `f149ddf0ff7cf8777594b4c57d5a1a9fd1aa3e81768518cc026b5096f064ffa0`
  - `crate-tests-final2.log`: `696357a5a416a67a4727526f01b87911737a99b779ea6a966ee2f4bff5974fac`
  - `clippy-final2.log`: `50a6f6f51f8433e304394daabc95109286028f476e00704c00f9117fc4e4bb71`
  - `perf-guard-final2.log`: `a9ccc04023be74c139f06e3094de194a33b0bac72f1f6261b8940a5fd64969f8`
  - `wasm-tests-final2.log`: `b9828782f65403829b9c7adce17c00616ab2266a8e6329332b37cea79ef85ab9`
  - `base-277f87ad-build.log`: `6d9395ebb33e5d8121d5737d5658b5acf9d6ca4d6a1ec4c6cd1824fd682316c5`
  - `after-e1483f56-build.log`: `a444569dab59143deb52664f37cddb7eb8309e33960abb841c7d9a5ba543dfaf`
  - `line-counts-before-277f87ad.txt`: `d4d9931cff418977e5953edd38c07be4ed8c1cf866fe6c0c9ed05313e9f26127`
  - `line-counts-after-e1483f56.txt`: `f94da047b2a89db39785df67c4cbafc82d11c05240415d301f19e3b4c1739f36`
  - `workspace-tests-final2.log`: a7d7794383dc75850cc6c8163317efee3049e6ab77245b9b901c6f3897e1ccc9
- Remaining risk / still not true: H09 had not yet pushed its branch when
  this order completed; the seven top-level operation directory names match
  H09.md, but intra-folder filenames are independent. Cranelift still has
  no GPU kernel lowering, so its `gpu/` entry is the `@gpu` subset verifier
  used by full JIT verification. The full `tools/ci.sh` 22-gate run was not
  repeated end-to-end on this shared host; the full offline workspace suite
  passed on `e1483f56` (1443.17 s, exit 0), with strict Clippy, standalone
  Wasm tests and the JIT guard also passing on that source. The ledger's
  pre-existing open checks (R18 timing misses, E01/E08/R02/R12/R19) are
  unchanged and not claimed as closed by H11.
