# Calling C Libraries from Slime

Slime isolates C interop behind package-level trust so ordinary Slime packages stay pointer-free and memory-safe.

## Quickstart: `slime add --c`

From an empty directory, add a system C library in two commands:

```bash
slime new myzip
slime add --c zlib myzip
```

`slime add --c <lib>` discovers headers and link flags with `pkg-config` (falling back to standard OS include directories such as `/usr/include`, `/usr/local/include`, `/opt/homebrew/include`, and the macOS Xcode SDK), generates a `trusted = true` wrapper package under `vendor/<lib>/`, grants `allow_trusted = true` in `slime.toml`, and prints the trust card.

Example `myzip/main.slime` (14 lines):

```slime
use zlib.{compress2, compressBound}

pub fn main() -> i32 uses { Fs } {
    let Ok(input) = Fs.read_bytes("input.bin") else { return 1 }
    let cap = compressBound(input.len().to_u64())
    let mut out: Vec<u8> = Vec.with_capacity(cap.to_usize())
    let mut i: usize = 0usize
    while i < cap.to_usize() {
        out.push(0u8)
        i = i + 1usize
    }
    let mut out_len: u64 = cap
    let rc = compress2(mut out, mut out_len, input.as_slice(), input.len().to_u64(), 6)
    if rc != 0 { return rc }
    let Ok(_) = Fs.write_atomic("output.z", out.as_slice()[0usize..out_len.to_usize()]) else { return 2 }
    0
}
```

Run it across all three backends (interpreter, Cranelift JIT, and native LLVM):

```bash
slime run myzip --backend vm --grant-fs myzip
slime run myzip --backend jit --grant-fs myzip
slime build myzip --target native --out myzip/out && SLIME_GRANT_FS_ROOT=myzip ./myzip/out/myzip
```

All three backends dynamically load or link the declared library and produce identical bytes.

## Manual Bindings: `slime bind`

To bind a specific header directly:

```bash
slime bind path/to/header.h --out vendor/mylib --name mylib --link mylib
```

`slime bind` parses C11 declarations with `clang -Xclang -ast-dump=json`, emits a `trusted = true` package with `links = ["mylib"]`, detects `@linear` handle lifecycle pairs, and classifies `.slimerun` replay fidelity.

## Trust Model and `E0221`

- Only packages with `trusted = true` in `[package]` may declare `extern "c"`, use `Ptr<T>` / `MutPtr<T>`, declare `links = [...]`, or lend buffers/scalars to C calls.
- Any consumer depending on a trusted package must opt in with `allow_trusted = true` on that dependency entry.
- Violations fail compilation with **`E0221`**.
- Inspect every trusted package, native link library, capability, and C symbol with:

```bash
slime audit myzip
slime audit myzip --json
```

## Scoped Single-Call Lending

Inside a `trusted = true` package, calls to `extern "c"` functions accepting `Ptr<T>` or `MutPtr<T>` (where `T` is a C scalar type) can lend Slime values for the duration of that single call without exposing raw pointers:

| C parameter | Accepted Slime argument | Lifetime |
|---|---|---|
| `Ptr<u8>` / `Ptr<i8>` | `Vec<u8>`, `[u8]`, `[u8; N]`, `String`, `str` | Single C call |
| `MutPtr<u8>` / `MutPtr<i8>` | `mut Vec<u8>`, `mut [u8]`, `mut [u8; N]`, `mut String` | Single C call (writeback on return) |
| `Ptr<T>` | `Vec<T>`, `[T]`, `[T; N]`, or scalar `T` | Single C call |
| `MutPtr<T>` | `mut Vec<T>`, `mut [T]`, `mut [T; N]`, or `mut` scalar place `T` | Single C call (writeback on return) |

`MutPtr<T>` arguments require `mut` at the call site (`E0406`), writable storage (`E0405`), and obey Slime's exclusivity rules.

How the three backends uphold identical semantics:

- **Native LLVM**: passes the contiguous backing pointer directly (zero copy).
- **Cranelift JIT**: passes non-narrow slices and scalar references directly; packs/unpacks narrow `8`/`16`-bit stride-4 slices into a scoped scratch buffer for the call and removes it immediately on return.
- **Interpreter (VM)**: packs values into a scoped contiguous buffer in pure safe Rust, invokes a C-ABI thunk for the loaded library, and writes back mutable slices and scalars after C returns.

### `.slimerun` Replay Fidelity

- Value-only foreign calls are tagged `value_logged`.
- Any call with a `MutPtr<T>` parameter or a mutable lent slice/scalar sets `boundary_tainted`, marking recorded traces as tainted by foreign mutation.

## Native-Only Memory Intrinsics

For low-level native OS bindings (such as calling SDL3 directly without a C shim), `trusted = true` native packages can declare Slime's built-in byte-buffer intrinsics:

```slime
extern "c" {
    fn slime_slice_address(data: [u8]) -> usize
    fn slime_mut_address(mut data: [u8]) -> usize
    fn slime_peek8(addr: usize) -> u8
    fn slime_peek64(addr: usize) -> u64
    fn slime_load64(data: [u8], offset: usize) -> u64
    fn slime_eq_mask32(data: [u8], offset: usize, byte: u8) -> u32
    fn slime_lt_mask32(data: [u8], offset: usize, byte: u8) -> u32
}
```

- `slime_slice_address` returns the raw address of a read-only `[u8]` slice as `usize`.
- `slime_mut_address` returns the raw address of a mutable `[u8]` slice as `usize`.
- `slime_peek8` / `slime_peek64` read an unaligned `u8` / `u64` from a raw `usize` address.
- `slime_load64`, `slime_eq_mask32`, and `slime_lt_mask32` perform bounds-checked reads (trapping with `OutOfBounds` if `offset` exceeds `len - 8` or `len - 32`).

These intrinsics are valid **only on `--target native`**. Raw addresses returned by `slime_slice_address` and `slime_mut_address` stay valid only while their backing storage lives and must not be retained past it. Prefer scoped single-call lending whenever you want VM, JIT, and native parity.
