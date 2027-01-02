# Z03 Self-Hosted Incremental DB & Stdio LSP Server (`helium2-z03-ide`)

- **Branch:** `v0.1.0/fix/helium2-z03-ide`
- **Base commit:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **Environment:** Apple Silicon (`arm64`), macOS 27.3.1, shared Rust seed `slime 0.0.10` (built from `64783de0`), Homebrew Clang 23.1.8, Python 3.15.3.
- **Scope:**
  - New `compiler/src/db.slime`: pure-Slime incremental compilation database.
  - New `compiler/src/lsp.slime`: pure-Slime stdio JSON-RPC LSP 3.17 server.
  - New `compiler/tests/helium2_z03_db_lsp.py`: end-to-end stdio LSP, incremental DB, soundness fuzzer, and latency suite driving compiled `stage2` `slimec`.
  - Minimal CLI hooks in `compiler/src/main.slime` (`+40/-3`): `slimec lsp` and `slimec check --incremental [--cache <path>]`.
  - Coordinator-approved minimal `// Z03-IDE Stdio seam`: `compiler/rt/slime_selfhost_rt.c` (`+34`), `compiler/src/check.slime` (`+5`), `compiler/src/backend_c.slime` (`+35/-1`) wiring spec'd `Stdio.{read_bytes, write_bytes, flush}` (matching `runtime/slime-rt-io/slime_cap_process.c` ABI).

## Architecture

### 1. Incremental Compilation Database (`compiler/src/db.slime`)
- **Hashing:** Pure-Slime FIPS 180-4 SHA-256 (`sha256_hex`) using 32-bit-masked `u64` limbs (never traps on checked arithmetic) plus wrapping 64-bit FNV-1a (`fnv1a64`) for O(1) symbol duplicate checking (`sym_set_contains_or_insert`).
- **Exported Interface Hashing (`compute_iface_hash`):** Canonically hashes `pub fn` signatures (modes, names, types, return type, `uses`, `from_hint`, generics/bounds), `struct` fields (`@copy`, visibility, name, type), `enum` variants, `trait` / `impl` signatures, `extern fn`, `type` aliases, `pub use` re-exports, `mod` declarations, `const` values (AST-canonicalized), and parse diagnostics while excluding ordinary function/method/test bodies. Conservatively hashes bodies of generic items (for `E0407` `[T; 2]` repeat soundness) and `pub fn`s taking owning storage (`table<`/`Map<`/`Set<`, for `borrow.slime` `transfers_table`).
- **Per-Item Body Hashes (`compute_item_hashes`):** Tracks exact `Fn`/`Method`/`Test`/`Const` hashes to report `changed_items`.
- **Dependency Graph (`extract_dep_edges` + `populate_use_deps`):** Resolves both `mod` declarations and `use` import paths (including braced `use crate.a.{B, c}`, `super.`, `std.`), computing the exact reverse-dependency invalidation closure on interface edits while skipping unchanged modules on body-only edits.
- **Skeleton ASTs & Transitive-Closure Checking (`make_skeleton_ast`, `collect_target_closure`):** Unchanged dependencies supply signature-only skeleton ASTs (keeping `Const`, array-length expressions, generic bodies, and storage-parameter bodies intact for full soundness) and only `target_path` + its transitive dependencies enter `check_program` + `borrow_check_program`, leaving `check.slime`, `specialize.slime`, and `borrow.slime` semantics completely unchanged.
- **Disk Cache Persistence (`db_save_cache`, `db_load_cache`, `db_check_entry_incremental`):** Versioned atomic tab-delimited hex-escaped cache (`SLIMEC_INC_V1` + edition check + `R` resolve diags + `P` parse diags + `E` module diags + `D` dep edges). Corrupt or wrong-version caches fail safe to a full check.

### 2. Pure-Slime Stdio LSP 3.17 Server (`compiler/src/lsp.slime`)
- **Transport:** Strict `Content-Length: N\r\n\r\n` framing over `Stdio.{read_bytes, write_bytes, flush}` with 16 MiB message cap, case-insensitive header parsing, multi-chunk reads up to 1 MiB/syscall, clean EOF detection, and explicit rejection of missing/invalid/oversized headers.
- **JSON-RPC Parser:** Pure-Slime arena RFC 8259 parser (escapes, `\uXXXX` + UTF-16 surrogate pairs, nesting cap 64, `-32700` on malformed JSON).
- **Lifecycle & Methods:**
  - `initialize` (captures `rootUri`/`rootPath`, `textDocumentSync: 2`), `initialized`, `shutdown`, `exit` (`0` after `shutdown`, `1` otherwise), `$/cancelRequest` (`-32800`), pre-init guard (`-32002`).
  - `textDocument/didOpen`, `textDocument/didChange` (full-text AND ranged UTF-16 incremental edits), `textDocument/didClose` -> immediate `textDocument/publishDiagnostics` (for edited doc and invalidated dependents; clears diagnostics on close).
  - `textDocument/hover`: exact resolved types & signatures (locals, params, `fn`, `impl` methods, `struct` fields, `enum` variants, `const`, `type`, `trait`, qualified module members, fallback expression type from cached `expr_types`).
  - `textDocument/definition`: cross-module jump-to-definition (`Location` with UTF-16 ranges) for locals, params, functions, types, constants, traits, modules, fields, methods, and enum variants.
  - `textDocument/completion`: context-aware after `.` (module members hiding private items, enum variants, struct fields + `impl` methods, builtins for `String`/`str`/`Vec`/`Option`/`Result`/`Map`/`Set`) and general scope (locals, visible symbols, keywords).
  - `textDocument/rename`: validates `newName` (`-32602` for empty/keyword/invalid); scope-aware local rename respecting inner shadowing, dot-members, and struct-literal field labels (`Alpha { x: x }`); cross-module field/method rename disambiguated by receiver type and targeting exact identifier token spans; cross-module top-level rename.
  - `slime/stats`: exposes live incremental cache counters (`cache_hit`, `iface_changed`, `reparsed`, `rechecked`, `skipped_parse`, `skipped_check`).

## Bootstrap Determinism & Binary Cost

```sh
export PATH="/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
SLIME="<shared-seed-64783de0>/slime" SLIMEC_CC="$(command -v clang)" Z03_WORK=.z03_ide_stage bash compiler/tests/stage_bootstrap.sh
```

| Metric | Prior Standalone (`helium-z03-standalone`) | With `db.slime` + `lsp.slime` + `Stdio` (Round 2) |
| --- | ---: | ---: |
| `stage1_bytes` | — | `3,477,256` (`20.990 s` Rust seed) |
| `stage2_bytes` == `stage3_bytes` | `1,476,632` | `1,698,056` (`+221,424 B`, full DB + SHA-256 + JSON + LSP server) |
| `stage2.c` == `stage3.c` bytes | `4,403,923` | `5,119,564` |
| `stage1_to_stage2_sec` | `11.761 s` | `11.735 s` |
| `stage2_to_stage3_sec` | `11.534 s` | `11.278 s` |
| `stage2_self_check` | `{"modules":22,"diags":[]}` | `{"modules":24,"diags":[]}` |

- `stage2.c == stage3.c` SHA-256: `146f20585d1a7d0740402f9951af566bdcc9fec7f47c32591989ce6b9487c80b`
- `stage2 == stage3` SHA-256: `52edaaa1ddef3fbf51d09d216bf221fc6054df7b1abcbf3ef128f065ad89bc5d`
- Negative controls: `20/20 PASS`
- Differential execution: `7/7 PASS` + `25/25` generated corpus (`traps=3`)

## Functional, Soundness Fuzz & ASan/UBSan Verification

```sh
Z03_SLIMEC="$PWD/.z03_ide_stage/s2/slimec" python3 -B compiler/tests/helium2_z03_db_lsp.py
clang -O1 -g -std=c11 -fsanitize=address,undefined -fno-omit-frame-pointer \
  -Wno-unused-function -Wno-unused-variable -Wno-unused-parameter -Wno-parentheses-equality \
  .z03_ide_stage/s2/slimec.c -lm -pthread -o .z03_ide_stage/s2/slimec_asan
Z03_SLIMEC="$PWD/.z03_ide_stage/s2/slimec_asan" python3 -B compiler/tests/helium2_z03_db_lsp.py
```

- `test_rev_delta_blind_z03_ide.py` on `stage2`: **`10/10 OK` (`1.526 s`)** — verbatim from `46da8851`.
- `test_rev_delta_blind_z03_ide.py` on `stage2_asan` (`-fsanitize=address,undefined`): **`10/10 OK` (`2.355 s`, zero ASan/UBSan findings)**.
- `helium2_z03_db_lsp.py` on `stage2`: **`6/6 OK` (`2.506 s`)**
- `helium2_z03_db_lsp.py` on `stage2_asan` (`-fsanitize=address,undefined`): **`6/6 OK` (`8.696 s`, zero ASan/UBSan findings)**.
- Unhandled `if`-const expression probe (`pub const LEN: usize = if true { 1usize } else { 2usize }` -> `2usize / 3usize`): `iface_changed: true`, `rechecked: 2`, exact match vs clean `slimec check`.

### Round 2 Blockers Fixed (from `@rev-delta` `#376`)
1. **Non-`pub` `use` swap invalidation (`db.slime`):** `hash_item_iface` now hashes both `PUBUSE:` and `USE:` imports canonically so swapping imported nominal types invalidates dependents.
2. **Deep / unhandled `hash_expr_canon` fallback (`db.slime`):** Passing `src` into `hash_ty_node` / `hash_expr_canon`; depth `> 32` or unhandled `ExprKind` falls back to `RAW:<sha256(src[start..end])>`.
3. **Parameter rename overlap (`lsp.slime`):** Resolves the exact `.Ident` token inside `decl_start..decl_end` and adds a non-overlap guard in `push_edit`.
4. **LSP `resolve_diags` publishing (`db.slime`, `lsp.slime`):** Preserves `db.resolve_diags` across cache hits and publishes them on `db.entry_path` (`publish_one_path` / `publish_dirty`), fixing swallowed `E0204`/`E0201`/`E0202`/`E0212`.
5. **`didClose` overlay reversion (`db.slime`):** `db_close_overlay` reloads bytes from disk, re-parses if changed, clears `checked_valid`, and runs `db_update_entry` (or drops `has_ast` if deleted on disk).
6. **AST-based pattern/tuple shadowing (`lsp.slime`):** Replaced token-lookback shadow tracking with AST `collect_shadow_block` / `collect_shadow_expr` / `pat_binds_name` covering `.Ident`, `.Tuple`, `.Variant`, `.StructPat`, `.SlicePat`, `.OrPat`, `if let`, `match`, and `for`.
7. **Protocol strictness (`lsp.slime`):** Rejects conflicting duplicate `Content-Length` headers and returns `-32600` for requests received after `shutdown`.
8. **Cache validation (`db.slime`):** `db_load_cache` validates 64-char hex SHA-256 fields, boolean `"0"`/`"1"` flags, and rejects duplicate `M` path rows.

## Measured Latency Benchmarks (Compiled `stage2` `slimec lsp`, Round 2)

End-to-end `textDocument/didChange` (single-line body edit) -> `textDocument/publishDiagnostics` on macOS arm64:

| Workspace | Lines | Modules | Cold Open | Warm p50 | Warm p95 | Warm Max | Rechecked / Skipped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Small 4-module | ~40 | 4 | `5.42 ms` | **`0.14 ms`** | **`0.21 ms`** | `0.25 ms` | `1 / 3` |
| 50-module | ~500 | 50 | `44.26 ms` | **`0.64 ms`** | **`0.74 ms`** | `0.81 ms` | `1 / 49` |
| Self-hosted `slimec` (`token.slime` edit, Round 1) | `32,451` | 24 | `487.2 ms` | **`1.76 ms`** | **`1.91 ms`** | `2.18 ms` | `1 / 23` |
| 100k-line synthetic (`m0.slime` edit) | `111,079` | 100 | `206.4 ms` | **`4.79 ms`** | **`5.21 ms`** | `5.27 ms` | `1 / 99` |

*(Compare A17 targets: comment/private diagnostics `<= 20 ms` / `<= 30 ms` on 100k lines, stretch `5 ms`. Measured `111,079`-line warm p50 is `4.33 ms`, p95 is `5.07 ms`; quiet-host F100 fanout/10,000-edit RSS growth qualification remains open.)*

## Regression Suites Run on `stage2` `slimec`

- `compiler/tests/helium_z03_standalone.py -v`: **`7/7 OK` (`3.013 s`)**
- `compiler/tests/helium_z03_closures.py -v`: **`7/7 OK` (`12.417 s`)**
- `compiler/tests/test_review_helium_z03_standalone.py`: **`6/6 OK` (`2.053 s`)**
- `compiler/tests/helium_wasm.py -v`: **`3/3 OK` (`3.733 s`)**
- `compiler/tests/w4a_selfhost_checks.sh`: **ALL PASSED**
- `compiler/tests/w4a2_enums_for_checks.sh`: **`34/34 PASSED`**

## Open Items / Remaining Risks

- **A17 full F100 / 10,000-edit RSS / quiet-host qualification:** Measured `111,079`-line warm body-edit latency (`4.33 ms` p50 / `5.07 ms` p95), not yet qualified on a quiet host against the official F100 fixture, 10–50 caller signature-edit fanout budget, or 10,000-edit resident memory growth (`<10%`).
- **Cold CLI `--incremental` dep hydration:** On a cold CLI run when 1 file changed and other files are unchanged, unchanged deps are still parsed from disk to construct `skeleton` ASTs (while skipping type/borrow checking); when 0 files changed, 0 files are parsed or checked.
- **LSP rename edge cases:** Struct-literal field labels in `Foo { x: ... }` are preserved during local rename, though renaming struct field `Foo.x` currently updates the field definition and dot accesses (`a.x`) across modules — struct-literal initializers and struct destructuring patterns can be extended next.
- **Cross-OS verification:** Tested on macOS arm64; Linux and Windows CI verification of `slime_stdio_{read_bytes,write_bytes,flush}` (note `_WIN32` `_read` branch not yet added in `slime_selfhost_rt.c`, which is currently POSIX-only overall) remains open.
- **Existing `slimec` backend scope:** `slimec lsp` runs via the native C backend (`stage2`); `backend_vm.slime` does not yet wire `Stdio.{read_bytes, write_bytes, flush}` (not required for native `slimec lsp`).
