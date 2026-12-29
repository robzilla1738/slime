# R11 portable number display

## Review follow-up

The initial submission missed an uninitialized buffer in conditional code
and lacked the complete campaign. The fixes below build on integration
`93de8585` via `68f7c4d9`. The earlier measurements are preserved separately.

Host for the follow-up was an Apple M5 Max running macOS 27.3.1 arm64,
Rust and Cargo 1.100.1, Clang/LLVM/LLD 23.1.8, Node 26.15.1 and Python
3.15.3. These are correctness runs on a shared machine. Wall times include
contention and do not qualify performance gates.

| Failure reproduced | Repair | Independent check |
| --- | --- | --- |
| At `a21f0675`, the first float layout in a function gave `E_USE_UNINIT`. Skipping an early print also broke a later print. The original contract test still passed. | `8bcab1ba` stores one scratch local per function and initializes it in the entry block. | `r11_first_float_in_a_branch` compares finite and NaN layouts, with both outcomes of a conditional first print. |
| At `2daadc75`, formatting `1.5` into a caller's array returned length 3 but left all sentinel bytes intact. | `b150dec9` routes the writes and resulting string view through the original storage place. | `r11_fmt_into_writes_the_callers_array` expects bytes 49, 46, 53 and the unchanged fourth byte. The [C++ consumer](campaign.cpp) also reads the buffer through the generated public header. |
| At `2daadc75`, width six printed `000Inf`, `-00Inf` and `000NaN`. | `bc5f7d41` separates the sign and magnitude once, suppresses the NaN sign and reserves numeric padding for finite magnitudes. | `r11_nonfinite_layout_does_not_pad_with_digits` expects space padding while the original contract checks zero padding for signed finite values. |
| A zero-argument user function called `__slime_float_fmt_f64` caused `E_TYPE_MISMATCH` on `println(1.5f64)`. | `b5e13d06` assigns dotted compiler-only names and keeps all formatter functions private. | `7708c16f` calls two user functions sharing the old names as well as the actual formatter. |

The `1e20f64` test was corrected in the initial change. Independently,
`10^20 = 5^20 × 2^20` and `5^20` needs only 47 bits. The integer is exact
in binary64. Its fixed-precision output at one decimal place must end in
`.0` and cannot be infinity.

### Focused verification

The final implementation at `b5e13d06` passed 20/20 checks below.
`f140709c` adds the evidence and H07 adapter without changing the compiler.
The release CLI at that revision passed all 71 documentation blocks, the
original audit program and the user-function name collision check. The
audit printed four lines in each of the VM, JIT and native runs, exactly
`0.001`, `1000000000000000000`, `19.995` and `19.995`.

```sh
cargo test --locked -p slime-lower --test r11_number_display \
  --test t08_text_fmt_parity --test t10_dyn_closures_shared_parity \
  --test float_contract --test apex_numeric --test print_parity --no-fail-fast
cargo build --locked --release -p slime-cli
SLIME_BIN="$PWD/target/release/slime" bash tools/check_docs_codeblocks.sh
for engine in vm jit native; do
    target/release/slime run docs/v0.1.0/evidence/0.0.10/decimal.slime --no-record --backend "$engine"
done
```

| Local artifact | SHA-256 |
| --- | --- |
| First-layout failure at `a21f0675` | `6b97159b62cf37020065a57a8c1e6ad4d3c0bc4067191b6e58ae6ae83e3e0aff` |
| Passing contract control at `a21f0675` | `a0d67b1055beb97357bf69802cea147a7d499f528233a3880ebe872e3aa8ef77` |
| Caller array and nonfinite failures at `2daadc75` | `ae3194347d82fd573715d25db8cda1ccd73357873d50d960d007195f367f4510` |
| Focused test log | `8445a2398797d5c015ea6211a2aa00fe854e7bb072bfb61b34aed4f9833aee2e` |
| Documentation log | `3f1163c1d2328f5302c1a138b372120f992411980c77047d9dfd8f3ca1c270e9` |
| Each engine's audit stdout | `e73d3aa941b1b8fc8a34ccdec6f672e2ad89a62f9eef2a31ea2c94c8f616d93b` |
| Release CLI at `f140709c` | `1d1fb3a49254c1570dd29d7bcf3cb9caa761a301a5f85adea85c36cb66152512` |

### Native exhaustive check

[campaign.slime](campaign.slime) exposes two `@no_alloc fmt_into` functions.
[campaign.cpp](campaign.cpp) compares every byte to C++ `std::to_chars`
in scientific mode, translating its shortest digits to the Slime notation
thresholds. It parses the actual Slime bytes with `std::from_chars` and
checks bit identity including signed zeros. The canonical `NaN` policy
discards sign and payload, so every NaN must instead produce exactly
`NaN` and parse to a NaN. No hash substitutes for this comparison.

The 64 disjoint shards take indices modulo 64. Each visits 67,108,864
binary32 patterns, 15,625,000 SplitMix64 outputs and 256 binary64 edge
patterns. The edge set tests both signs of every encoded exponent with
fraction 0, 1, the high bit and all ones.

All 64 shards passed. Totals were **4,294,967,296 binary32 patterns,
1,000,000,000 random binary64 patterns and 16,384 binary64 edges**.
There were zero spelling differences and zero round-trip failures under
the NaN policy above. The campaign took 22m11.90s wall, 5,622.86s user and
19.89s system. It started with eight workers and ran mainly with four to
share the host. The reproduction command uses four throughout.

| Local artifact | SHA-256 |
| --- | --- |
| Native checker executable | `33d047f30ca48ef0d0042d198448525d3b53e935ecd34ea324b73ffc2b05c9ea` |
| 64 PASS lines in shard order | `f827e216e4e2827065dfc0fc08f37f083f57364558eb16cee74bac3b1ecd725b` |
| Sorted manifest of complete shard log hashes | `0e1ae57b76397ebb4c616292258ce95033242df13acb0df61ebb71de8d0c7dd0` |

The long campaign started on `bc5f7d41` with object SHA-256
`d5e91e4e5662aab8c070f6d8e7d3d2ce5f6d30aa188b4e2b733f8caaa54a3bb4`.
The final `f140709c` object has SHA-256
`c4699941a3e5ce791df5f6d7a058a798633d0bee38b0c4f9b8d71dda6c895992`.
The formatter source is unchanged. After normalizing the compiler-only
names and linkage, `llvm-diff` reported no differences across the 28 LLVM
function definitions. This comparison checks the generated IR. The native
objects are distinct. The final object also passed shard 0 of 4,096
(1,048,576 binary32, 244,141 random binary64 and 8 binary64 edges).

```sh
# With the earlier and final IR preserved in these two output directories
sed -E 's/__slime_float_fmt_/__slime.float_fmt./g;s/^define i32 @__slime\.float_fmt\./define internal i32 @__slime.float_fmt./' \
  target/r11-fixed-native/campaign.ll >target/r11-normalized.ll
llvm-diff target/r11-normalized.ll target/r11-final-native/campaign.ll
```

```sh
set -eu
d=docs/v0.1.0/evidence/orders/R11
cargo build --release --locked -p slime-cli
target/release/slime build "$d/campaign.slime" --release --lib --target native --emit-llvm --out target/r11-fixed-native
clang++ -O3 -std=c++20 -Wall -Wextra -Werror -Itarget/r11-fixed-native "$d/campaign.cpp" target/r11-fixed-native/libcampaign.o -o target/r11-fixed-native/campaign
mkdir -p target/r11-shards
seq 0 63 | xargs -P 4 -n 1 sh -c 'nice -n 12 target/r11-fixed-native/campaign "$1" 64 > "target/r11-shards/$1.log" 2>&1 || exit 255' run
for i in $(seq 0 63); do
    grep -Fx "PASS shard=$i/64 f32=67108864 f64=15625000 edges=256" "target/r11-shards/$i.log"
done >target/r11-native-summary.log
shasum -a 256 target/r11-native-summary.log
LC_ALL=C shasum -a 256 target/r11-shards/*.log | LC_ALL=C sort | shasum -a 256
```

### Seeded million per width and backend

`a0e9d913` splits the VM stream into 4,096-pattern chunks to stay within the
interpreter step budget. Multiplying the starting index by the SplitMix
increment selects the same contiguous stream as the compiled engines.
The expected hashes come from independently formatted and parsed Rust
results. Only the native campaign above checks all printed bytes directly.

At `a0e9d913`, VM, JIT, native and Wasm all matched the expected hashes for
1,000,000 patterns of each width. The test took 1,745.06s. The VM log had
exactly 245 disjoint chunks covering indices 0 through 999,999. The last
chunk contained 576 patterns per width. The later private name change and
example corrections did not change the Slime arithmetic. The full campaign
was run on this revision and the default suite was rerun on `eb5512de`.

| Local artifact | SHA-256 |
| --- | --- |
| Release test executable | `9716561b0c43d8e309646990ccddc3850bed5d8b18a787ca7901fe51a4eda30b` |
| Million-pattern log | `8e367235bb94e7aca005f8d91d6029099f2e02914a71815232266412a5bfa2c7` |

```sh
SLIME_R11_PATTERNS=1000000 SLIME_R11_VM_PATTERNS=1000000 SLIME_R11_VM_WORKERS=4 \
  cargo test --locked --release -p slime-lower --test r11_number_display r11_seeded_patterns -- --nocapture
```

### Generated programs

The H07 generator at `2a5c3263` lives on a separate work branch. The
[adapter](h07.rs) adds a float formatting section to each full program,
with independent Rust output for both widths, fixed precision, zero padding
and shortest notation. The section affects stdout, the exported Wasm probe
and the generated test suite. The GPU oracle checks shader behavior and the
host runs the formatter. The GPU itself has no printing backend.

At `f140709c`, all 16 seeds (20261229 through 20261244) passed each of
VM, JIT, native, Wasm and GPU oracle. The summary's SHA-256 was
`21d511425d4572e0a65ab2899c937c1b4988b6bbf7122fcf72f3ff86f57a21d8`.

```sh
mkdir -p target/r11-h07
git archive 2a5c3263626687d55c5f23a222feb89e85eb6475 crates/slime-fuzz | tar -x -C target/r11-h07
rustc -O --edition=2021 --crate-name slime_fuzz --crate-type lib target/r11-h07/crates/slime-fuzz/src/lib.rs -o target/r11-h07/libslime_fuzz.rlib
rustc -O --edition=2021 --extern slime_fuzz=target/r11-h07/libslime_fuzz.rlib docs/v0.1.0/evidence/orders/R11/h07.rs -o target/r11-h07/display
target/r11-h07/display
```

### Owned strings

The full gate at `f140709c` caught two built-in examples that still required
two decimals for `to_string()`. The test embedded in `std/str.slime` failed
the same way. Both 3/2 and 5/2 are exact in binary and need one fractional
decimal digit. The independent check in `6b98080c` requires that shortest
spelling for owned strings and keeps both two-place strings for explicit
`:.2`. The VM, JIT and native CLIs printed `1.50`, `2.50`, `1.50`, `2.50`
on `93de8585`, then `1.5`, `2.5`, `1.50`, `2.50` on `f140709c`.

`eb5512de` updates those examples, the generated API reference and the
standard library assertions. The CLI rejects a standalone invocation on
`std/str.slime` with E0316 because the file implements built-in methods.
Running its test block unmodified as a client reproduced the assertion
failure at line 38 before the correction and passed afterward.
The regenerated API check passed. The complete built-in table test passed
in 227.93s and all seven R11 tests passed in 18.63s, including the owned
string check on Wasm. The combined test log had SHA-256
`cafe621fc7a253439a8ee6cdbd7fe973d688581d84e0fe027b3f05b32b05c905`.

The embedded standard library uses the edition 0.4 parser, which treats
braces literally. Its independent `execute_all_bundled_tests` caught that
the two new interpolation controls at `eb5512de` required edition 0.5. They
remain in the edition 0.5 cross-engine test. At `4520bb40`, the bundled
test instead checks two additional exact fractions, 5/4 and 11/4, which
require two decimal places without interpolation. All 4 standard library
checks passed in 0.80s. The passing log's SHA-256 was
`2194f90a6dcb653259a4e58cfaa304b4dcfbdbac4735f87fb8f3bbf2ca556316`.

```sh
python3 -B tools/gen_v007_api_docs.py --check
mkdir -p target/r11-checks
sed -n '/^test "str and String std methods"/,$p' std/str.slime >target/r11-checks/owned_str.slime
target/release/slime test target/r11-checks/owned_str.slime
cargo test --locked -p slime-cli -p slime-lower --test builtins_table_verify --test r11_number_display --no-fail-fast
cargo test --locked -p slime-stdlib --test stdlib_check
```

### Size comparison

The locked release CLI grew from 33,064,528 bytes at `93de8585` (SHA-256
`116df656cfdbcad74954de7261faeb34d95476cbf977e0fbe1e5b4144d43b184`)
to 33,086,768 at `f140709c` (+22,240 bytes, 0.0673%). With fresh caches
for each program and build, all seven native programs had unchanged sizes.
The service binaries had different contents. The other four were identical
by `cmp`. This compares the change to its integration base. Comparison with
the last qualified release and quiet timings belong to the release gate.

Each function that formats a float reserves one `[u32; 336]` scratch array
in MIR, or 1,344 bytes before optimization. It holds up to 336 ASCII
characters. Each `[u32; 48]` integer array uses another 192 bytes. These
capacities describe the data structures, not the total native stack frame.

| Program | Bytes at both revisions | Byte-identical |
| --- | ---: | --- |
| Hello, size optimized | 33,528 | yes |
| Dispatch | 356,616 | no |
| Slime Shop | 390,200 | no |
| Order service | 507,096 | no |
| H06 checksum loop | 33,808 | yes |
| H06 unique filter | 33,808 | yes |
| H06 sort values | 33,800 | yes |

```sh
# Set SLIME to each release CLI in turn, and LABEL to base or candidate.
mkdir -p target/r11-checks
printf 'pub fn main() -> i32 { 0 }\n' >target/r11-checks/hello.slime
for name in checksum_loop unique_filter sort_values; do
    git show "f577617a:bench/lab/workloads/$name.slime" >"target/r11-checks/$name.slime"
done
dest="target/r11-guard-$LABEL"
for name in hello dispatch shop order_service checksum_loop unique_filter sort_values; do
    case "$name" in
        hello) set -- target/r11-checks/hello.slime --opt size ;;
        dispatch) set -- apps/dispatch/server/dispatch.slime ;;
        shop) set -- apps/slime_shop/server/main.slime ;;
        order_service) set -- apps/order_service/slime_native/src/main.slime ;;
        *) set -- "target/r11-checks/$name.slime" ;;
    esac
    SLIME_CACHE_DIR="$PWD/$dest/cache-$name" "$SLIME" build "$@" --target native --release --out "$dest/$name"
done
```

### Workspace gate

`CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=2 nice -n 12 bash tools/ci.sh`
started at `f140709c` on integration `93de8585`. **18 stages passed and
4 failed**. The full log has SHA-256
`7c435bea4dda42e3b6018f8c210fb7e13e31be4c0bfae83afec27abc484c352e`.
This was a shared-host diagnostic run. Its workspace binaries were built
before the example corrections above. The dedicated reruns rebuilt affected
targets while the other suites continued. The gate itself remains red.

- Workspace tests reported 1,425 passed, 9 failed and 10 ignored. The two
  R11 failures were the built-in table and the embedded string test, both
  fixed and rerun above. During contention the context CLI exceeded 150ms
  on two different commands. A standalone
  `RUST_TEST_THREADS=1 cargo test --locked -p slime-cli --test ticket13_context_builtins`
  at `4520bb40` passed 2/2 with the original limit in 9.10s, log SHA-256
  `7c1264b86ac6b8d55d62f47371ec94213781cf4b41ac7bdd79ebcd93e1e00951`.
  The other six failures were R06's standard-module import fixture, the
  specialization fixture's locked JSON dependency, two database tests
  (relocation and completion), LSP relocation and T06's repository fixture.
- Workspace Clippy stopped at existing lints in
  `slime-mir/src/move_states.rs:51` and `ownership.rs:592,1021`.
- The streaming JSON gate and specialization fixture failed the same
  locked package hash comparison. The `93de8585` CLI also reported E0221
  with `build packages/stream_parser --lib --target web --release --out target/r11-checks/parser-base --locked --json`.
  For T06, building the unmodified `REPO_SRC` string from
  `crates/slime-lower/tests/t06_repo_bench.rs` as a native release library
  with `--json` gave byte-identical E_ALIAS_CONFLICT at offset 8109 with
  both CLIs (SHA-256 `bfa04b134cd36640c58b910974da4959c61070616836ed052e78e97e350e2af8`).
- The native X11 stage required `xvfb-run`, absent on this host.

Integration `7c1b20db` was merged at `efa4ea9c` after that gate finished.
The merged tree passed 15/15 checks (four print parity, seven R11 and four
standard library) with log SHA-256
`b9b74fa5a682b327094e8047f886523d9955d614f4c15c9dce28eeb70e0676f0`.
The merged full gate, quiet performance qualification and other platforms
remain separate checks. The large campaigns above retain their original
build identities.

```sh
RUST_TEST_THREADS=2 cargo test --locked -p slime-stdlib -p slime-lower \
  --test stdlib_check --test r11_number_display --test print_parity --no-fail-fast
```

## Original submission at `d356fea0`

**Implementation commit:** `4c91138c66f8af2e1a11ac535c2bd4ef30b56620` on `v0.1.0/work/R11-make-number-display-portable` (base `be386d0b`, `v0.1.0/integration`). This evidence file is added in the following commit on the same branch.
**Host:** macOS ARM64 (Darwin), Rust 1.99.1, LLVM/Clang/LLD 23.1.8, Node 25.6.1, Python 3.14.6.
`tools/check_env.sh --verify` passed all required checks (native and wasm smoke links).

## What changed

- Added `crates/slime-lower/src/float_fmt.slime`, a single Slime implementation of:
  - exact shortest round-trip decimal digits for `f32` and `f64` (Dragon4 over base-10^9
    big integers, round-to-nearest-even, even last digit for equidistant shortest
    candidates);
  - exact fixed-precision rounding to `0..=12` fractional digits over the exact
    binary value with round-half-even;
  - policy spelling: any NaN (any sign/payload) `NaN`, infinities `Inf`/`-Inf`,
    signed zero `0`/`-0`, fixed notation for decimal exponent `-6..=20` and
    lowercase `e` scientific otherwise; no trailing zeros for default display.
- `crates/slime-lower/src/fmt.rs` compiles that Slime source once per pointer width
  to MIR and appends its functions to a module on first float formatting. Direct
  `print`/`println`, `dbg`, interpolation, layout specs and `@no_alloc fmt_into`
  all call the same MIR functions. The old MIR arithmetic float printer was removed.
- Removed the separate float printers so no backend has its own decimal algorithm:
  `PrintFormat::{F32,F64}` and their VM, Cranelift JIT (runtime helpers/imports) and
  LLVM print-helper paths are gone. `crates/slime-llvm/src/emit.rs` marks the
  shared formatter functions `noinline` so LLVM O3 does not duplicate them into
  every call site.
- Fixed signed integer hex/binary width: signed values use the two's-complement
  width of their type (`-1i32` -> `ffffffff`, `-42i32` -> `ffffffd6`, `i32::MIN`
  -> `80000000`, `-1i64` -> 16 hex digits, `i8`/`i16` use 8/16 bits). Layout width
  and zero padding apply after that spelling.
- `crates/slime-lower/src/fmt.rs` interpolation buffers reserve room for the full
  336-byte max float spelling so long values do not add a second VM table allocation.
- Updated `docs/spec/01-grammar-and-types.md` with the default display, fixed
  precision, layout, nonfinite and signed-radix contracts.

## Before

At the base commit and in the 0.0.10 audit (`docs/v0.1.0/evidence/0.0.10/README.md`):

- Interpolation used a fixed precision-2 path with a small-magnitude guard:
  `0.001` printed `0.00`; `1e18` printed `Inf` (and `{1e20:.1}` printed `Inf`).
- Native `print(19.995f64)` printed `19.995000000000001`; VM/JIT printed `19.995`.
- VM/JIT and native ran different float printers (Rust `Display` vs. LLVM helper
  arithmetic), and none shared the interpolation formatter.
- Signed `i32` hex printed as a sign-extended 64-bit value (`16` hex digits) instead
  of the 32-bit pattern.
- `crates/slime-lower/tests/t10_dyn_closures_shared_parity.rs` encoded the old
  finite-huge-to-`Inf` bug by requiring `{1e20f64:.1} == "Inf"`; it now expects
  `100000000000000000000.0` (finite stays finite).

Failing control reproduced on the untouched base commit `be386d0b`: the same
`crates/slime-lower/tests/r11_number_display.rs` contract test was run after
saving this worktree's changes (then restored). It failed with
`assertion left == right failed: vm/native stdout mismatch` (contract test line
140). The VM/JIT output had `0.001` interpolated as `0.00`, `1e18` as `Inf`, and
16 hex digits for signed `i32`; the native output had `19.995000000000001` for
`19.995`, `19.995001` for `19.995f32`, and other divergent spellings. With this
change the same assertions pass across VM, JIT, native and wasm.

## After: exact commands and results

The original run used the worktree root with LLVM and LLD first on PATH.

1. `tools/check_env.sh --verify` -> all required tools present; native and wasm IR
   smoke checks pass.
2. `cargo test --locked -p slime-lower --test r11_number_display`
   -> `2 passed; 0 failed`:
   - `r11_contract_output_matches_on_all_printing_backends`: independent
     Rust `format!`/parse oracle; covers all edge values, thresholds, signed zero,
     subnormals, infinities, NaN payload/signs, `f32`/`f64`, all `0..=12`
     precisions, half-even cases, width/alignment/sign/zero-pad layout, signed
     `i32`/`i64`/`i8`/`i16` hex/bin widths, and constant expressions vs. runtime
     values. Compared across VM, Cranelift JIT, native LLVM `-O3`, and
     freestanding `wasm32` in Node; both W64 and W32 MIR targets tested.
   - `r11_seeded_patterns_match_independent_formatter_on_every_backend`: seeded
     SplitMix64 bit patterns per width compared to the independent formatter via
     FNV hash inside each backend; default test counts: 16 patterns/width on VM,
     10,000 patterns/width on JIT/native/wasm. `SLIME_R11_PATTERNS` and
     `SLIME_R11_VM_PATTERNS` raise the counts for a campaign.
3. `cargo test --locked -p slime-lower --test t08_text_fmt_parity --test t10_dyn_closures_shared_parity --test float_contract --test apex_numeric`
   -> all pass (T08 2/2, T10 3/3, float_contract 1/1, apex_numeric 4/4).
4. `cargo test --locked -p slime-cli --test t26_compiler_ergonomics`
   -> 6/6 pass (format/layout specs and JSON escaping on VM/JIT/native).
5. `cargo check --locked --workspace --all-targets` -> clean.
6. Known pre-existing failure left untouched: `print_parity::unused_print_emits_zero_helpers_or_imports`
   still sees a native `@write` declaration (the base failure assigned to R14); all
   other `print_parity` tests pass, including five-backend parity.

### Campaign

Command:

```sh
SLIME_R11_PATTERNS=1000000 SLIME_R11_VM_PATTERNS=64 \
  cargo test --locked -p slime-lower --test r11_number_display r11_seeded_patterns -- --nocapture
```

Result on this host: `1 passed; 0 failed` (exit 0). The test generated the same
SplitMix64 bit streams and FNV-hashed each backend's `fmt_into("{x}")` output
against an independent Rust formatter that rounds-trips every reference string
through the Rust parser:

- 1,000,000 seeded bit patterns per width (`f32` and `f64`) on Cranelift JIT,
  native LLVM `-O3`, and freestanding `wasm32` (6,000,000 formats total).
- 64 seeded bit patterns per width through the VM interpreter for the same
  independent hashes (the VM interprets the same MIR functions; its average
  full-range exponent cost is much higher, see Costs).
- Zero differences in text or parsed bits. On the final tree this command took
  235.75 s test time (4:36 wall including a 40 s rebuild); output:
  `test r11_seeded_patterns_match_independent_formatter_on_every_backend ... ok`.

## Costs and limits

- The formatter is appended to a module only when float formatting is used. Unused
  programs emit no formatter functions; the existing unused-print test still
  behaves as on base (except for the pre-existing R14 failure).
- Formatter functions use fixed stack arrays (`[u32;48]` big integers and a
  336-character output buffer per function). No heap allocation, verified under
  `@no_alloc fmt_into` and the T08 allocation-count test.
- Test cost on this host (debug builds, shared machine load varies): the full
  `r11_number_display` default test 21-70 s; the 1M-pattern campaign above 4:36
  wall; T08 95 s, T10 62 s, T26 23 s, workspace `cargo check` 1m29s. LLVM
  native/wasm code size was checked by successful O3 compilation; no guarded
  binary size or timing regression is claimed from these tests alone.

## Limits of the original submission

- All 4,294,967,296 `f32` bit patterns and a billion random `f64` values were not
  exhaustively run here. The seeded campaign above covers the sampled patterns and
  all listed edge/hard-rounding cases; the independent formatter is checked on
  every backend sample and on hard fixed-precision cases.
- The VM interpreter runs the same MIR formatter functions as the compiled
  backends, but is much slower per value on full-range exponents; its campaign
  count is smaller than JIT/native/wasm. See campaign notes above.
- The H07 whole-program generator does not exist in this base (no
  `crates/slime-fuzz`), so that attack was not available.
- Only macOS ARM64 was run; Linux x86-64, Windows, physical GPU, and browser-host
  runs remain for R19/owners. Node executes the freestanding wasm32 artifact.
- `bash tools/ci.sh` was not run in full: the base is red on known failures (R14
  strict clippy, unused-print fixture, etc.). Focused checks above cover the
  affected crates and CLI test. Full gate remains for R19.

## Independent review by cypress

I did not author the formatter. In a fresh checkout of
`9c3493a783e77d6b65a97f14ce7a5ecccb1e24c1` I added
`r11_adjacent_notation_boundaries_and_twelve_digit_ties` to the regression
suite. I fixed the expected answers before reading the formatter tests,
using Python 3.15 repr, Decimal of the shortest digits and fixed precision.
The cases combine decimal boundaries, signed i32 hexadecimal padding,
exact half units at 12 fractional digits and signed rounding to zero.
All four printing backends agreed. The six focused suites above passed
22 of 22 with no skips. The combined log SHA-256 was
`cd1896fc2bb455d24364536499fd1f2b400b65a1a11aac23450d105cb6707c87`.

I independently verified all 64 shard counts, the sorted log manifest, the
native executable hash and the million-pattern log hash against the values
above. I repeated the normalized LLVM comparison. A fresh debug CLI from
the reviewed revision building the same release campaign produced exactly
the recorded final object hash `c4699941a3e5ce791df5f6d7a058a798633d0bee38b0c4f9b8d71dda6c895992`.
Linking that object with the C++ oracle and running `campaign 1183 2048`
and `campaign 154 2048` compared another 4,194,304 binary32 values,
976,563 binary64 values and 16 edges with no mismatches. The full exhaustive
run is the builder's measurement. The reviewer independently sampled it.
