# H07 evidence — typed whole-program generator and oracle

**Status:** submitted for independent review
**Author/agent:** elm
**Order:** H07
**Base branch:** `v0.1.0/next` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
**Code commit:** `fcdbaf0a0901b78e272b8b193d72b2abc64701ac`
**Evidence commit:** the commit containing this file

## What changed

Only `crates/slime-fuzz/` plus the workspace member entry in `Cargo.toml` and
its package entry in `Cargo.lock`. No compiler crate, runtime, standard
library, contract, example or test was modified.

`crates/slime-fuzz/` adds:

- `src/generate.rs` / `src/num.rs` / `src/model.rs`: a typed whole-program
  generator. Each positive program contains `main` plus an exported `probe`
  and exercises ownership, views, closures, generics, traits, shared values,
  Vec/Map/Set/table/columns/array/range collections, text (interpolation,
  escapes, raw strings, UTF-8 slicing, parsing, format specs), tasks
  (spawn/atomics, bounded channels, `par for`, `Lock`), effects (`Clock.Fixed`
  scopes), numbers (typed scalar AST, wrapping/saturating/checked/bit/rotate,
  conversions, float bit patterns, vector math, source operators and
  precedence) and GPU kernels (`@cpu_gpu` pointwise map and `@gpu(compute)`
  storage kernel). `model.rs` declares a 76-row H04-aligned feature manifest.
- Independent per-program oracles: expected stdout lines and the exported
  probe checksum are computed in Rust from the typed model before invoking
  Slime. Positive programs are checked on VM, Cranelift JIT, native LLVM,
  freestanding Wasm (Node instantiation of the exported probe), the GPU oracle
  simulator (`slime test --gpu-oracle`) and the four-shader build
  (`.wgsl`, `.msl`, `.spv`, `.hlsl` all required non-empty).
- Rejection mode: one planted ownership error per program across eight kinds
  (`E0407`, `E0404` ×2, `E0405`, `E0409`, `E0403`, `E0421`,
  `E_LINEAR_UNCONSUMED`), checked for exact diagnostic code and line via
  `slime check --json`, and separately refused by `slime run --backend vm`.
- Planned-trap mode: a latent `BOUNDS` trap expected as `OutOfBounds` on
  VM, JIT and native.
- `src/shrink.rs`: section delta-debugging that re-renders a complete program
  with a recomputed oracle and freezes the failing engine, plus a generic
  line-level delta debugger.
- `src/faults.rs` + `tools/fault_inject.py`: runtime-selectable planted-fault
  instrumenter and campaign runner. The script patches 26 compiler source files
  with 228 hooks, builds one `slime-cli`, copies the binary, and restores all
  original sources in `finally`; each fault activates only when
  `SLIME_FUZZ_FAULT=<id>` is set.

## Host and tools

- Darwin arm64, macOS 27.3 (Apple silicon Mac)
- Rust 1.99.1 (`58cf8f9c3 2026-10-13`), Cargo 1.99.1 (`5f94df478 2026-08-27`)
- Homebrew LLVM/Clang 23.1.8, LLD 23.1.8
- Node v25.6.1, Python 3.14.6
- Commands were run under `.swarm/env-ssd.sh` (`CARGO_BUILD_JOBS=2`, target on
  `/Volumes/1TB`, `SLIME_ENFORCE_TIMING=0`). The shared host was heavily loaded
  during measurement (load average roughly 100–170); wall times below include
  that contention and are not performance claims.

## Exact commands and results

All commands are from the repository root; `$SLIME` is the built CLI path and
`$TMP` is a scratch directory outside Git.

### Unit/integration tests and lint

```sh
cargo test -p slime-fuzz --no-fail-fast
cargo clippy -p slime-fuzz --all-targets -- -D warnings
```

Results: **11 passed, 0 failed** (includes the compiler-backed positive and
reject smoke test when `target/debug/slime` is present); clippy finished clean
with `-D warnings`.

### Feature coverage

```sh
cargo run -p slime-fuzz -- features --seed 42 --count 1
```

Result: `features_total=76 covered=76 missing=0` — all 76 H04-aligned manifest
rows reached by positive + eight reject + planned-trap modes.

### Passing control: whole program on every engine

```sh
cargo run -p slime-fuzz -- check --slime "$SLIME" --dir "$TMP/gen" \
  --seed 20261228 --count 1 \
  --engines vm,jit,native,wasm,gpu-oracle --timeout 90
```

Result: `checked=1 passed=1 failed=0 elapsed_ms=36857.7`; per-engine
`vm/jit/native/wasm/gpu-oracle` each `pass=1 fail=0`. This compares exact
stdout on VM/JIT/native, exported probe value in Wasm, and GPU oracle plus four
shader artifacts.

### Rejection and trap controls

```sh
cargo run -p slime-fuzz -- check --slime "$SLIME" --dir "$TMP/reject" \
  --seed 1 --count 8 --mode reject --timeout 30
cargo run -p slime-fuzz -- check --slime "$SLIME" --dir "$TMP/trap" \
  --seed 1 --count 1 --mode trap --engines vm,jit,native --timeout 30
```

Results: reject **8/8 passed** (`elapsed_ms=527.8`; each checked both by
`slime check` exact code/line and by `slime run` refusal); trap **1/1 passed**
across `vm`, `jit`, `native` (`elapsed_ms=1381.9`).

### Failing control and automatic shrinking

With the instrumented binary from the fault build (`$FAULT_BIN`), activating
`SLIME_FUZZ_FAULT=F143` (MIR float `min`/`max` semantics swapped) changes the
oracle line for seed 42 from `typed_ops=-38902058947055277` to
`typed_ops=-38902058950425090`.

Shrinking that failure:

```sh
cargo run -p slime-fuzz -- generate --seed 42 --out "$TMP/shrink"
cargo run -p slime-fuzz -- shrink --slime "$FAULT_BIN" \
  --file "$TMP/shrink/positive_42.slime" --seed 42 --id 42 \
  --fault-id F143 --timeout 20
```

Result: original 19 sections / 36,803 bytes reduced to 1 section
(`typed_ops`) / 6,608 bytes; `removed_sections=18 attempts=7`; the shrunk
program still fails under F143 with the stdout difference above and remains a
valid complete positive program with a recomputed oracle. Rejection shrinking
is also unit-tested (keeps the planted error and moves its expected line).

### Planted faults (H07 prove target)

Build one runtime-selectable instrumented compiler:

```sh
python3 crates/slime-fuzz/tools/fault_inject.py --repo . \
  --catalog "$TMP/fault/faults.json" \
  --copy-binary "$TMP/fault/slime-fault"
```

Result: **228 planted faults across 26 compiler files and 10 pass groups**
(`syntax 37`, `hir 28`, `diagnostics 9`, `checker 11`, `lower 51`, `mir 10`,
`vm 30`, `cranelift 20`, `llvm 22`, `gpu 10`); instrumented build finished in
**1m34s**; source files restored automatically. Catalog SHA-256:
`bcc3a0ef7d35968b64a13b4008455d6264381666ff9d3d32116aed12c172e918`.
Instrumented binary SHA-256:
`9dbd0793924a3957766a3ad04b00def52ca3ca3e1d5755dbcda5e6dff20275ec`
(binary ~119.7 MB debug, not committed).

Run the campaign (positive full program seed 20261228, eight rejections,
planned trap, plus the compact generated typed-operations whole program for
backend passes):

```sh
cargo run -p slime-fuzz -- faults --fault-bin "$TMP/fault/slime-fault" \
  --catalog "$TMP/fault/faults.json" --dir "$TMP/fault-run" \
  --seed 20261228 --timeout 20 \
  --report "$TMP/fault-run/faults_report.json" \
  --tsv "$TMP/fault-run/faults_report.tsv"
```

Result: **222 of 228 caught = 97.37%** (target ≥95%), elapsed 632,944.1 ms
(~10m33s including 20 s watchdog timeouts on hanging mutants under shared
host load). Detector counts: 203 caught on the pass-routed positive engine,
10 by fallback full-feature check, 9 by rejection oracle, 6 missed.

| Pass group | Total | Caught | Rate |
| --- | ---: | ---: | ---: |
| syntax | 37 | 37 | 100.0% |
| hir | 28 | 28 | 100.0% |
| diagnostics | 9 | 9 | 100.0% |
| checker | 11 | 11 | 100.0% |
| lower | 51 | 45 | 88.2% |
| mir | 10 | 10 | 100.0% |
| vm | 30 | 30 | 100.0% |
| cranelift | 20 | 20 | 100.0% |
| llvm | 22 | 22 | 100.0% |
| gpu | 10 | 10 | 100.0% |

Missed faults (kept visible, not removed): `F105` And→Or, `F106` Or→And,
`F107` Eq→Ne, `F108` Ne→Eq, `F109` Lt→Gt, `F112` Ge→Le — all in
`crates/slime-lower/src/mir_lower.rs::binop_for_types`. Scalar `&&`/`||` lower
through the short-circuit path and scalar comparisons through the dedicated
comparison arm, so these particular mapping arms are bypassed by the generated
source forms; the target is still met.

Report SHA-256 (kept outside Git): JSON
`b442ca50bb888ff325ad9f3c383e1b9fd061c9b1fd654949f5abd28ac5676b1d`, TSV
`410accbb53b70a8d443ccce52b613681975546932c6a1c9c6377c2c7fbb7d0d3`.

## Costs

- Crate size: ~6.4k lines / ~324 KiB across 13 files; no new external
  dependencies (Cargo.lock only gains the `slime-fuzz` package entry).
- Fault build: 1m34s; fault campaign: 632.9s wall (mostly shared-host load and
  20 s timeouts on mutants that hang the compiler/VM).
- Test/lint: focused compile/test/clippy a few seconds each.

## What is still not true / remaining risks

- 6 of 228 planted faults were missed (97.37% caught; target ≥95% met). They
  are listed above and remain in the catalog.
- The canonical H04 `conformance/` table is owned by H04 and is not present on
  this base. Coverage is measured against the 76-row H04-aligned manifest in
  `src/model.rs`; final row-for-row mapping to H04/T08 remains.
- Planted-fault measurement uses the runtime-selectable debug build; it spans
  10 pass groups and 26 files but is not every pass function. Wasm execution is
  checked on baseline generated programs; planted LLVM faults are routed via
  native LLVM (same emitter crate), not rerun through Wasm per fault.
- GPU kernels are checked with the GPU oracle simulator and four-shader build;
  no physical GPU device dispatch was executed for these generated programs.
- Shrinking is section-level delta debugging plus generic line ddmin, not
  inside-expression/observation-preserving shrinking; T08 grows this into the
  full language test engine with Core Slime independent semantics (H03).
- Large-scale A01/A02/A03 campaign counts (100k accepted / 10k rejections /
  1M generated programs) and physical-device/hardware checks were not run in
  this order; they belong to the qualification and T08 stages.
- `bash tools/ci.sh` (full workspace gate) was not run here; focused crate
  tests, strict clippy and real Slime VM/JIT/native/Wasm/GPU checks were run.
