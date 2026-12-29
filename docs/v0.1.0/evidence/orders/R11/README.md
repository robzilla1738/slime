# R11 portable number display

## Review follow-up

The initial submission missed an uninitialized buffer in conditional code
and lacked the complete campaign. The fixes below build on integration
`93de8585` via `68f7c4d9`. The earlier measurements are preserved separately.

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
done
LC_ALL=C shasum -a 256 target/r11-shards/*.log | LC_ALL=C sort | shasum -a 256
```

### Seeded million per width and backend

`a0e9d913` splits the VM stream into 4,096-pattern chunks to stay within the
interpreter step budget. Multiplying the starting index by the SplitMix
increment selects the same contiguous stream as the compiled engines.
The expected hashes come from independently formatted and parsed Rust
results. Only the native campaign above checks all printed bytes directly.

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

```sh
mkdir -p target/r11-h07
git archive 2a5c3263626687d55c5f23a222feb89e85eb6475 crates/slime-fuzz | tar -x -C target/r11-h07
rustc -O --edition=2021 --crate-name slime_fuzz --crate-type lib target/r11-h07/crates/slime-fuzz/src/lib.rs -o target/r11-h07/libslime_fuzz.rlib
rustc -O --edition=2021 --extern slime_fuzz=target/r11-h07/libslime_fuzz.rlib docs/v0.1.0/evidence/orders/R11/h07.rs -o target/r11-h07/display
target/r11-h07/display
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
  336-byte output buffer per function); no heap allocation, verified under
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
