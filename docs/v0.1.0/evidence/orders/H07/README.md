# H07

## Resumed by alder after the returned review

The evidence in this section replaces the original submission's verdict,
coverage count and mutation totals. The original notes are retained below
for comparison.

- Starting point `2a5c3263`, synchronized with `v0.1.0/next` through
  `8e35f38afedb9060be002d34d64b4fb55da6c0bd`.
- Compiler harness and instrumented build at
  `6e89e97ffdd87233799b30cbc5b8e5650ac4aa1b`. Subsequent changes are
  confined to the generator, tests and documentation. The final driver
  at `facfd23e1bd4e39e57bf28eab372c8912cf89021` uses that same compiler
  and an identical mutation catalog.
- H04 input `16b2a6cbdc4600e6c3ed46fd271787ab3ae01d06:conformance/table.toml`,
  SHA-256 `ad1c1aa8ec4880dc9ef7caca65e335b64b2d0474ec2da7ad34e0140f16774114`.
- macOS 27.3.1 arm64, Rust 1.100.1, LLVM/clang/LLD 23.1.8, Node 26.15.1
  and Python 3.15.3 on shared Apple silicon. One Cargo job for the
  instrumented compiler. Wall times include other builds.

### Controls and repairs

At `1d41c6e3`, all 228 historical fault IDs were present but the ten
passes had only 9 to 51 faults each. The new catalog retains all 228.
The extra cases change operation selection, typed symbol resolution,
diagnostic identity, scalar bits or Naga operators at the relevant pass.
Each compile selects one mutation. The tool now patches a separate copy
of tracked sources under `target/`, with a separate Cargo target directory.
All original compiler and library sources stay untouched.

The runner checks the generated programs on the instrumented compiler with
no fault selected before proceeding. Two clean shader emissions must agree.
Testing `--only F229` with an ordinary uninstrumented compiler at
`f6772790` reported a miss and exited 2. A 48-case pilot with every
representative detected still exited 2 because each group requires 200.
The runner drains the child's stdout and stderr while it runs to avoid
mistaking a full pipe for a timeout.

Three controls at `de056bd0` exposed empty successful runs, including
zero examples and an unknown extra. At `a21d0575` even a missing compiler
could pass a source-only feature count when execution was requested.
All four controls now pass. The previous smoke tests printed two skips
and reported both as successes on a clean Cargo layout. `176d5f92`
resolves the chosen compiler or builds the local CLI, and both tests now
exercise it. At `37d70d58`, ordinary campaigns failed to save a reduced
program after an oracle disagreement. The new test keeps the original
and verifies reduction to the single offending section.

### Reproduction

Run in a clean checkout of this order with the H04 commit available locally.

```sh
export CARGO_BUILD_JOBS=1
mkdir -p target/h07
git show 16b2a6cbdc4600e6c3ed46fd271787ab3ae01d06:conformance/table.toml >target/h07/h04.toml
python3 -B crates/slime-fuzz/tools/test_fault_catalog.py
python3 -B crates/slime-fuzz/tools/fault_inject.py --repo . --release \
  --catalog target/h07/mutations.json --copy-binary target/h07/slime
cargo build --locked --release -p slime-fuzz
export SLIME_FUZZ_CLI="$PWD/target/h07/slime"
cargo test --locked -p slime-fuzz -- --nocapture
cargo clippy --locked -p slime-fuzz --all-targets -- -D warnings
fuzz=target/release/slime-fuzz
"$fuzz" features --slime "$SLIME_FUZZ_CLI" --dir target/h07/accepted \
  --table target/h07/h04.toml --seed 20261228
"$fuzz" check --slime "$SLIME_FUZZ_CLI" --dir target/h07/ownership --mode ownership --count 11 --seed 42
"$fuzz" check --slime "$SLIME_FUZZ_CLI" --dir target/h07/positives --count 4 --seed 42
"$fuzz" check --slime "$SLIME_FUZZ_CLI" --dir target/h07/vm --count 128 --seed 79 --engines vm
"$fuzz" generate --seed 42 --count 1 --out target/h07/example
"$fuzz" shrink --slime "$SLIME_FUZZ_CLI" --file target/h07/example/positive_42.slime \
  --seed 42 --id 42 --fault-id F229 --engines vm
"$fuzz" faults --fault-bin "$SLIME_FUZZ_CLI" --catalog target/h07/mutations.json \
  --dir "$PWD/target/h07/final" --seed 20261228 --report target/h07/final.json \
  --tsv target/h07/final.tsv --timeout 20
```

At `facfd23e`, 21 Rust tests, two catalog tests and strict lint passed.
Seed 20261228 verified 20 whole programs (positive, 18 refusals, one planned
trap) and seven extras before counting source markers. H04 mapped **70/70**
language features, 59 positive and 11 refusal rows. The 978 library rows
are a separate H04 inventory. All have linked cases, 514 had lexical matches,
and 12 H04 gap records remain. Lexical matches do not prove library behavior.

F229 reduced a 57,108-byte program to 1,880 bytes in five attempts, removing
25 sections. Clean VM replay of the reduced source printed
`advanced=1073742834` with exit 0. F229 reproduced E0108 in the imported
simulation library with exit 1. No planted change exists in that library.

At `67113c01` on the same instrumented compiler with no mutation selected,
all 11 ownership refusals matched in 280 ms. Four positives in 16.24 s matched
their independent Rust oracles on VM, JIT, native, Wasm and the GPU simulator
with shader builds. Another 128 VM checks passed in 6.76 s. The final
driver changes only pass-specific probes.

### Mutation results

First full run at `67113c01` detected 2,942/2,966 (99.19%) in 217.2 s.
Alongside the historical misses below, seven parser and seven HIR
substitutions escaped the single boolean pair, and a text literal hid
one owned-versus-borrowed substitution. At `facfd23e`, the operator probe
checks every boolean input pair and RHS evaluation count. The text probe
now passes an actual borrowed view. All 15 missed cases were caught in
a targeted rerun before repeating the full matrix.

Full repeat at `facfd23e` detected **2,957/2,966 (99.70%)** in
223.4 s. The 228 unchanged historical entries alone scored
219/228 (96.05%). No invocation timed out. Every result ID, path,
source line, pass and description matched the catalog in order.

| Pass | Caught | Planted | Rate |
|---|---:|---:|---:|
| syntax | 325 | 325 | 100.00% |
| hir | 316 | 316 | 100.00% |
| diagnostics | 219 | 219 | 100.00% |
| checker | 251 | 251 | 100.00% |
| lower | 331 | 339 | 97.64% |
| mir | 297 | 298 | 99.66% |
| vm | 318 | 318 | 100.00% |
| cranelift | 308 | 308 | 100.00% |
| llvm | 310 | 310 | 100.00% |
| gpu | 282 | 282 | 100.00% |

The nine surviving faults were F105–F112 in the generic binary lowering
map and F142 in the public place-conflict helper. The generated scalar
expressions take the specialized comparison and short-circuit paths.
The ownership pass uses the index-aware conflict routine. The unchanged
public helper mutation had no observable effect. All misses are included
in the denominator.

GPU operator probes measure changes to actual emitted WGSL or rejection
during shader compilation. Their baseline comes from the same build with
mutations off. This is a differential emission test alongside the simulator
and four-format checks. One deliberately changed checker predicate (F082)
caused the instrumented compiler to panic. Its control compiled cleanly.

### Cost and scope

The compiler build took 5m58s. The instrumented release binary is 33,245,584
bytes. The separate release harness is 1,092,400 bytes and built in 5.57 s.
Neither tool adds code to normal Slime binaries. Generated programs, compiler
copies and full reports stay out of Git. SHA-256 values follow.

| Artifact | SHA-256 |
|---|---|
| Instrumented CLI | 77e6717449061f00ca6aa8deaf1deee6666173c660ea9632c44fd728904236f3 |
| Final harness | 36b430fd3f446fa9b7d1b6b16ccbb2dca54b55e10843b160457d1f1ff4e8e1e5 |
| Mutation catalog | 54ca36c518a0c650dcd062adb992ee09c4110bc54c75fd5a236ceb20fc4dea31 |
| Compiler build log | 9c7e626ba7c43199dab16230bd1fef2c5063b294fbac7c2c03b33a73e7e03bff |
| Final Rust tests | 08a36399a05b7a96f2bc01b8427c548e9ab14bf543062a3101a012ab88d93204 |
| Final executed feature mapping | 51ea5b84c865a59ea347493d20c471b02da0610d0c228c64a7faa159ae587977 |
| First full report | c007ba9737cd8c45e45edc0299bc4fd40c88260de9b532f1d2dc51b81f2e7e21 |
| Full repeat JSON | 56760c6cad2cc8561032d7817f81e2ded81be1b55a2c08b1115b08522b080e85 |
| Full repeat TSV | fd1a1f4a077d85f2f64e83bb6da604378ccbadc212490ae305b63736869d8fbd |

These tests cover the ten pass groups of the original campaign. They
do not exercise each internal function or physical GPU hardware. H04
owns library cells and T08 expands the campaign to language qualification
volumes. The H07 target is separate from those gates. A dry run against
`eceb68aa` on next matched every mutation descriptor except source line
numbers. This record reports execution on the exact revision above.

## Initial submission (historical)

### H07 evidence — typed whole-program generator and oracle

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
  an external volume, `SLIME_ENFORCE_TIMING=0`). The shared host was heavily loaded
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

## Independent review by cypress

I did not author the candidate. I reviewed 2b7f98c0 against next at
eceb68aa, then rebuilt the generator and both compilers on the combined
tree at 669ab900936a4073ee88781f8277d306a6d665a4. My new test at
46879288d21e0f3a7d01b322957a9477a0cb0070 checks deterministic generation at
zero and u64::MAX. It requires the first and last value sections together,
shrinks away everything between them and independently evaluates the
two-term checksum in unsigned arithmetic. No production code changed.

On macOS arm64, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3 and Node 24.24.0,
with two Cargo jobs, I used the README release build, fault injection and
fault commands with seed 20261228. I also ran the following.

- `SLIME_FUZZ_CLI="$PWD/target/release/slime" cargo test --locked --release -p slime-fuzz` passed 22 tests. The Python catalog suite passed 2.
- `git show 0838c497:conformance/table.toml >target/review/table.toml` then
  `target/release/slime-fuzz features --seed 20261228 --table target/review/table.toml --slime target/release/slime --dir target/review/features`
  executed and mapped 70/70 feature rows. The 12 library gaps remain visible.
- `target/release/slime-fuzz check --seed 18446744073709551615 --count 2 --slime target/release/slime --dir target/review/edges` passed both programs on VM, JIT, native, Wasm and the GPU oracle in 9.73 seconds.

The rebuilt campaign detected 2,957 of 2,966 faults in 244.04 seconds.
The same eight lowering faults F105–F112 and one MIR fault F142 remained
undetected. The lowest group scored 331/339. Every group had at least 219
faults. These results cover the ten groups and simulated GPU checks only.
The full workspace gate was started separately on 46879288. This review
does not certify the later R19 workspace or physical GPU gates.

| Local artifact | SHA-256 |
|---|---|
| Instrumented compiler | 4a9354d94529f67fe7c02f106499d01885f1359363012d9fe1d3466ae848c800 |
| Catalog | 22a8500230ad3e17310333b1ee84ec1fc3be313c1a26f31f244a952f6f1febc1 |
| Campaign JSON | 03e841d1b2a3c88df55298bbb52d623e0bd42088d76fc0c33b006315b596582c |
| Feature report | 51ea5b84c865a59ea347493d20c471b02da0610d0c228c64a7faa159ae587977 |
| Extreme seeds | 07fef08cd32f0f601c6073bce84cf51a58d3e9d343ff71fe382990a869345b9c |
| Rust tests | 920b59a14c513fc1a917caf72ac3a19c0ae262ccd3d67d08781c338943d16d72 |
