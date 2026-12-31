# Target, Capability, and Feature Conditions (Proposed Syntax)

Slime lets one package target native OSes, WebAssembly, and bare metal using typed compile-time conditions. Both sides of every condition are always parsed, name-checked, and type-checked on the current machine, while inactive items and branches are omitted before MIR/LLVM lowering so unused branches add **0 bytes**.

## Syntax

### Item-level guard: `@when(<condition>)`

Attach `@when(...)` to `fn`, `extern "c"`, `struct`, `enum`, `trait`, `impl`, `type`, `const`, `mod`, `test`, or a module (`@!when(...)`).

```slime
@when(target.os == "linux")
extern "c" {
    fn linux_host_id(x: i32) -> i32
}

@when(target.os == "macos")
extern "c" {
    fn macos_host_id(x: i32) -> i32
}

@when(target.os == "linux")
fn host_id(x: i32) -> i32 { linux_host_id(x) }

@when(target.os == "macos")
fn host_id(x: i32) -> i32 { macos_host_id(x) }

@when(target.family == "wasm" || target.family == "bare_metal")
fn host_id(x: i32) -> i32 { x }
```

### Expression/statement guard: `when <condition> { ... } else ...`

`when` is contextual (identifiers and calls named `when` keep working).

```slime
pub fn pick(x: i32) -> i32 {
    when target.os == "linux" {
        linux_host_id(x)
    } else when capability.simd {
        x * 2
    } else {
        x
    }
}
```

A `when` without `else` evaluates to `()` on targets where the condition is false, so its `then` branch must have type `()`.

## Typed predicates

| Predicate | Valid values |
|---|---|
| `target.id == "..."` / `!=` | Any canonical ID, triple, or alias in P08's 29 target descriptors |
| `target.arch == "..."` / `!=` | `x86_64`, `aarch64`, `riscv64`, `riscv32`, `arm32`, `thumb`, `wasm32`, `wasm64`, `xtensa` |
| `target.os == "..."` / `!=` | `linux`, `windows`, `macos`, `ios`, `android`, `freebsd`, `browser`, `wasi`, `none` |
| `target.env == "..."` / `!=` | `gnu`, `musl`, `msvc`, `apple`, `android`, `freebsd`, `unknown`, `wasip1`, `wasip2`, `eabi`, `eabihf`, `elf` |
| `target.family == "..."` / `!=` | `unix`, `windows`, `wasm`, `bare_metal` |
| `target.pointer_width == N` / `!=` | Integer literal `32` or `64` |
| `target.tier == "..."` / `!=` | `tier1`, `tier2`, `tier3`, `planned` |
| `target.kind == "..."` / `!=` | `native`, `web` |
| `capability.<name>` | `threads`, `fs`, `net`, `tls`, `db`, `process`, `clock`, `desktop`, `http_ffi`, `static_link`, `dynamic_link`, `simd`, `native_profiler` |
| `feature("<name>")` | Valid `[A-Za-z_][A-Za-z0-9_-]*` feature declared in `slime.toml` `[features]` |

Combine predicates with `&&`, `||`, `!`, `( ... )`, `all(...)`, `any(...)`, and `not(...)`.

## Safety guarantees

- **No rotting target branches:** inactive `@when` items, inactive `when` expression branches, and inactive `@when` tests are all parsed, name-checked, and type-checked on the host target.
- **Disjoint sibling groups (`E0219`):** conditional `fn`/`extern "c"`, `const`, `type`, and inherent method siblings sharing a name must be provably mutually exclusive across all 29 P08 target profiles and non-conflicting feature sets, and must share identical signatures.
- **Guard implication (`E0219`):** referencing a conditional item requires the enclosing `@when(...)` / `when` guard to imply the item's union condition; otherwise compilation refuses with a concrete counterexample target/feature witness.
- **Features only add (`E0213`, `E0219`):** disabling manifest keys (`disables`, `disable`, `removes`, `remove`, `without`, `excludes`) and negating tokens (`!feat`, `-feat`, `disable:feat`, `no:feat`, `without:feat`, `remove:feat`) are rejected. Standalone items whose condition negates a feature without a matching fallback sibling are rejected as non-additive (`E0219`).
- **Diagnostics:** `E0218` reports invalid condition syntax, unknown field/value/capability names, wrong literal types, or undeclared features. `E0219` reports overlaps, signature mismatches, missing guard coverage, and non-additive feature conditions.

## CLI and size ledger

```sh
slime check <file|pkg> --target-triple x86_64-unknown-linux-gnu --features tls
slime build <file|pkg> --target native --target-triple arm64-apple-darwin --features tls --release
slime build <file|pkg> --target web --features tls --release
slime size <artifact> --ledger --source <file|pkg> --target-triple wasm32-unknown-unknown --json
```

When `--source` is passed to `slime size --ledger`, each `@when(...)` item and `when <cond>` expression is listed under `Conditions:` (and `"conditions"` in JSON) with its evaluation state (`active` / `inactive`) and linked bytes (`0` when inactive).
