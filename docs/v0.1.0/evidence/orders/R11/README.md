# R11 evidence: portable number display

**Status:** implementation and focused checks complete; independent review requested.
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

Run from the worktree root after `. /Users/robert/Code/slime/.swarm/env.sh`:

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

## Still not true / open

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
  strict clippy, unused-print fixture, etc.) andied; focused checks above cover the
  affected crates and CLI test. Full gate remains for R19.
