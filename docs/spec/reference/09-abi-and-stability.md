# Slime Reference — 09 · ABI Rules and Stability Tiers

Generated numeric facts (C ABI version, trap codes `0..=17`, and trusted obligation count) live in [`docs/spec/generated/trap-codes-and-abi.md`](../generated/trap-codes-and-abi.md). Target descriptors and cartridge targets live in [`docs/spec/generated/targets.md`](../generated/targets.md).

## 1. Calling Convention and Value Layout ABI (`SL-ABI-001`)

Slime exposes an explicit C11/C++17/Wasm boundary for functions annotated `@export` or `@export("symbol_name")`. Non-exportable types (closures, generics, non-ABI handles) are rejected with `E0611`; duplicate or invalid symbol names are rejected with `E0610`.

| Slime Type | Wasm32 Cartridge ABI | C11/C++17 ABI (`slime_abi_v1.h`) | Alignment / Ownership Note |
| :--- | :--- | :--- | :--- |
| Scalars (`bool`, `i8..i64`, `u8..u64`, `f32`, `f64`) | Native Wasm/scalar | Exact C fixed-width type | Value copy |
| `isize` / `usize` | 32-bit | `ptrdiff_t` / `size_t` | Matches target `UsizeRule` in `targets.md` |
| `vec2` / `vec3` / `vec4` / `mat2..4` | Linear memory | Aligned structs | `vec2`: 8 B; `vec3`/`vec4`: 16 B (`std140`/`std430` per `03-gpu-and-shaders.md`) |
| `@copy struct` | C-compatible layout | Generated `struct` + `_Static_assert` | Exact field offsets via `slime inspect layout` |
| Zero-sized type (`()`, empty struct) | 0 bytes | Sentinel pointer if allocated | Never dereferenced or freed (`02-memory-and-tables.md` §7.2) |
| `[T]` / `str` | `(ptr, len)` | `SlimeSlice_*` / `SlimeMutSlice_*` / `SlimeStr` | Borrowed, not NUL-terminated; strict UTF-8 on `SlimeStr` |
| `Result<T, E>` / `Option<T>` | `u32` tag at offset `0` (`Ok=0`, `Err=1`), payload at offset `8` | Tagged struct (`int32_t tag` + `Enum_Variant` constants) | Local non-exported values may undergo SROA |
| `@world`, `table<T>`, `columns<T>` owner | Opaque handle/storage | Opaque aligned `opaque[N]` + init/destroy helpers | Never copy; call generated destructor once |

## 2. ABI Versioning, Integrity, and Error Containment (`SL-ABI-002`)

- `runtime/slime-rt-abi/slime_abi_v1.h` defines `SLIME_ABI_VERSION_MAJOR`, `MINOR`, and `PATCH` (generated value in `trap-codes-and-abi.md`).
- Generated headers emit `SLIME_ABI_VERSION`, `SLIME_<MOD>_ABI_VERSION`, `SLIME_<MOD>_ABI_DIGEST`, and `SLIME_<MOD>_PTR_BYTES`.
- `slime_abi_header_check` rejects smaller `struct_size`, major mismatch, older minor than required, pointer-width mismatch, and digest mismatch.
- `slime_interop::check_abi_compatibility` rejects changed struct offsets/layouts, enum tags/payloads, handle destructors, slice mutability, callback flags, and dropped `@no_alloc` guarantees.
- `SlimeAbiStatus` (`0..=18`) and `SlimeAbiError` carry errors across `extern "C"` without unwinding (`setjmp`/`longjmp` in hosted mode via `slime_abi_catch`, direct trap in freestanding mode, `SLIME_CPP_BOUNDARY_BEGIN`/`END` in C++17).
- `SlimeOpaqueHandle` uses `(id, generation, type_tag)` starting at generation `1` and retiring at `UINT32_MAX` to prevent ABA reuse.
- `SlimeOwnedBuffer` records allocator provenance (`owner_id`, `vtable`, `ctx`); cross-allocator frees return `SLIME_ABI_ERR_ALLOC_MISMATCH` and repeat frees return `SLIME_ABI_ERR_DOUBLE_FREE`.

## 3. Foreign Imports and Trust Boundaries (`SL-ABI-003`)

- `.slime` source has no `unsafe` keyword or block.
- `extern "c"`, `Ptr<T>`, `MutPtr<T>`, `@!trusted`, `links = [...]`, and native inputs require `trusted = true` in `slime.toml` and explicit dependency opt-in (`E0221` otherwise).
- `[workspace] forbid_trusted = true` and `[workspace] max_trusted = N` enforce repository-wide caps across `slime verify` and `verify_package_permissions`.
- `runtime/slime-rt-c/slime_primitives.h` enumerates all trusted obligations with `@slime-obligation(...)` annotations checked by `slime verify`.

## 4. Stability Tiers (`SL-STB-001`)

Every public contract carries one explicit stability tier:

| Surface | Stability Tier | Guaranteed Contract | What May Change Between Minor Revisions |
| :--- | :--- | :--- | :--- |
| **Core language (Editions `0.4` & `0.5`)** | `stable` (within declared `edition`) | Source compiles under its declared `edition` with zero silent semantic change; cross-edition package linking stays supported; breaking syntax changes require a new `edition` + verified rewriter (`slime fix --edition`). | Additive syntax/warnings; diagnostic wording improvements |
| **Standard library (`std.*`)** | `evolving` (core `option`, `result`, `vec`, `str`, `map`, `set`, `math`, `io`, `utf8`, `json`, `csv`, `wire` are `stable` APIs; domain/codec helpers are `evolving`) | Edition-tagged per module (`crates/slime-stdlib/src/lib.rs`); consumer packages keep their own edition; removing/breaking public signatures requires a major version or edition migration. | New modules, new non-conflicting methods, performance improvements preserving exact output |
| **File formats (`slime.toml`, `slime.lock`, `.slimerun`/`SLMRUN01`/`SLMRUN02`, `.tape`, `SLMTIM01`, `SLMRNG01`, `slime-replay-v1:`)** | `stable` (versioned schema/magic tags) | Explicit schema/magic version headers; incompatible versions are rejected explicitly (`E_INCONCLUSIVE_INCOMPATIBLE_VERSION`, `E_TIMELINE_VERSION`, `E0221`). | Additive optional fields ignored or defaulted safely; new magic tags for breaking layouts |
| **C interface (`slime_abi_v1.h`, `slime_rt.h`, `slime_primitives.h`)** | `stable` (`1.x` minor-compatible, major-checked) | Struct layouts verified by `_Static_assert`; ABI header digest/version/pointer-width checks fail closed; freestanding `-DSLIME_FREESTANDING` zero-libc contract preserved. | Additive functions/fields guarded by `struct_size` and minor version bump |
| **Experimental surfaces (`@lanes`, `@autodiff`, `when`/feature solver, proposed `trusted {}` / `alloc: Alloc`)** | `experimental` | Explicitly flagged in specs; proposed surface syntax not yet accepted in parser/checker is marked **proposed** and never implied stable. | Signatures, diagnostics, or gating rules before promotion to `evolving`/`stable` |

## 5. Safety-Auditor Evidence Map (`SL-STB-002`)

| Safety Property | Normative Spec Rule | Enforcement Mechanism | Independent Audit / Test |
| :--- | :--- | :--- | :--- |
| Zero use-after-move / aliasing / escape | `02#1`, `02#2` (`SL-MEM-*`) | `slime-check` + MIR ownership verifier | `crates/slime-check/tests/ownership_matrix.rs`, `formal/ownership/Ownership.lean`, `formal/semantics/` |
| Zero heap allocation in `@no_alloc` / `@real_time` | `02#6`, `02#7` (`SL-MEM-006`) | Transitive MIR `@no_alloc` & suspension passes | `crates/slime-cli/src/explain.rs`, `runtime/contracts/run_sanitizers.py` |
| Explicit capability & trust boundaries | `04#1`, `02#8` (`SL-CAP-001`, `SL-ABI-003`) | `uses`/`with`, `E0315`, `E0221`, `slime audit`/`verify` | `crates/slime-pkg/tests/l13_workspace_policy.rs`, `crates/slime-pkg/tests/c06_security_proof.rs` |
| C ABI / memory-resource / sanitizer hygiene | `05#6`, `02#7.1` (`SL-ABI-001..002`) | `slime_abi_v1.c`, `slime_rt.h`, `slime_primitives.h` | `runtime/contracts/check_contracts.py`, `runtime/slime-rt-abi/tests/` |
| Deterministic replay & refusal of inconclusive evidence | `04#4` (`SL-REP-001`) | `SLMRUN01`/`SLMRUN02`, `ReplayFidelity`, `E_INCONCLUSIVE_*` | `crates/slime-cli/tests/l06_providers_proof.rs` |
