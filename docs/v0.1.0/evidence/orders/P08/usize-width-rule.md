# `usize` Width Rule (`slime-usize-w32-v1` / `slime-usize-w64-v1`)

One rule governs `usize` on every Slime target. It is selected exclusively from the target descriptor's `usize_rule` field in `crates/slime-llvm/src/targets/mod.rs` and mirrored in `target-matrix.json`.

## Summary

| Rule ID | Architectures | Width (bits) | Align (bits) | Bytes | Max Value | C ABI Type | LLVM IR Type | Signed Counterpart |
| --- | --- | ---: | ---: | ---: | --- | --- | --- | --- |
| `slime-usize-w32-v1` | `riscv32`, `arm32`, `thumb`, `wasm32`, `xtensa` | 32 | 32 | 4 | `0xffffffff` (`4,294,967,295`) | `uint32_t` | `i32` | `isize` (32-bit, two's complement) |
| `slime-usize-w64-v1` | `x86_64`, `aarch64`, `riscv64`, `wasm64` | 64 | 64 | 8 | `0xffffffffffffffff` (`18,446,744,073,709,551,615`) | `uint64_t` | `i64` | `isize` (64-bit, two's complement) |

## Normative Rules

1. **Exact pointer-width match.** `usize` has the same bit width, alignment, and byte size as a data pointer in address space `0` (`p:32:32` -> W32, `p:64:64` or default 64-bit pointer layout -> W64).
2. **Checked arithmetic stays identical across widths.** Addition, subtraction, multiplication, and indexing overflow traps follow the same Slime semantics on W32 and W64; widening casts (`usize -> u64`) are lossless on both widths, while narrowing casts (`u64 -> usize`) check bounds on W32.
3. **Compile-time literal checking.** A `usize` literal or constant expression must satisfy `0 <= value <= max_value(rule_id)`. Values above `0xffffffff` are rejected when checking for `PointerWidth::W32` (`wasm32`, `riscv32`, `arm32`, `thumb`, `xtensa`).
4. **No implicit width assumptions in data structures.** Slice lengths, array lengths, table lengths, and byte offsets use `usize`. Serialized formats, wire protocols, and persistent storage schemas must use fixed-width integers (`u32` or `u64`), never `usize`.
5. **C and WebAssembly ABI mapping.** Generated C headers emit `uint32_t` (or `size_t` verified equal to 32 bits) on W32 targets and `uint64_t` on W64 targets. LLVM IR lowers `usize` to `i32` on W32 and `i64` on W64.
6. **Current compiler mapping.** `slime_hir::PointerWidth` models `PointerWidth::W32` and `PointerWidth::W64`. Every target in `target-matrix.json` maps deterministically to one of these two rules; mixed-width or 16-bit targets are out of scope for v0.1.0.

## Target Assignment

| Target Class | Triples | Rule ID |
| --- | --- | --- |
| W32 (`32` bits) | `riscv32-unknown-linux-gnu`, `riscv32-unknown-none-elf`, `armv7-unknown-linux-gnueabihf`, `armv7-unknown-linux-musleabihf`, `armv7-linux-androideabi`, `thumbv7em-none-eabihf`, `thumbv6m-none-eabi`, `wasm32-unknown-unknown`, `wasm32-wasip1`, `wasm32-wasip2`, `xtensa-esp32-none-elf`, `xtensa-esp32s3-none-elf` | `slime-usize-w32-v1` |
| W64 (`64` bits) | `x86_64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`, `x86_64-pc-windows-gnu`, `x86_64-unknown-freebsd`, `x86_64-linux-android`, `aarch64-unknown-linux-gnu`, `aarch64-unknown-linux-musl`, `arm64-apple-darwin`, `aarch64-apple-ios`, `aarch64-linux-android`, `aarch64-pc-windows-msvc`, `aarch64-unknown-freebsd`, `riscv64-unknown-linux-gnu`, `riscv64-unknown-linux-musl`, `wasm64-unknown-unknown` | `slime-usize-w64-v1` |

## Verification

- `crates/slime-llvm/tests/p08_targets.rs`: `usize_width_rule_holds_across_all_32_and_64_bit_targets` validates every descriptor's `width_bits`, `pointer_size_bytes`, `c_type`, `llvm_type`, `rule_id`, `fits_literal` boundary, and LLVM `data_layout` pointer spec.
- `crates/slime-lower/tests/pointer_width.rs`: verifies `PointerWidth::W64` acceptance and `PointerWidth::W32` rejection for literals exceeding 32 bits.
- `tools/dist/test_p08_dist.py`: verifies every target entry in `target-matrix.json` preserves the W32/W64 rule and catches width drift.
