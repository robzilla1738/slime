# Correctly-Rounded Freestanding C Math (`T18`)

Exact C counterparts to `crates/slime-math/` (`#![forbid(unsafe_code)]`), compiled
with `-ffreestanding -ffp-contract=off -fvisibility=hidden -O3` so native LLVM,
Cranelift JIT, VM, and freestanding `wasm32-unknown-unknown` produce bit-for-bit
identical (`0 ULP`) IEEE-754 results with canonical quiet NaNs (`0x7fc0_0000` /
`0x7ff8_0000_0000_0000`) and zero host imports or libc dependencies.

## Integration note for Wave 2 / `@integrator`

`crates/slime-llvm/src/wasm_math/mod.rs` keeps its existing musl `prepare` and
`add_notice` functions untouched during Wave 1 so `slime.musl.license` and
existing `slime-llvm` tests stay unchanged until `slime-vm`, `slime-cranelift`,
and `slime-llvm` switch over together to `__slime_cr_*`.

Required clang flags:
`-O3 -ffreestanding -fno-stack-protector -ffp-contract=off -fno-builtin -fvisibility=hidden`
(with `--target=wasm32-unknown-unknown -nostdlib` for WebAssembly; zero `__int128`
compiler-rt calls and zero host imports).
