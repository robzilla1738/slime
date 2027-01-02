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

| Metric | Prior Standalone (`helium-z03-standalone`) | With `db.slime` + `lsp.slime` + `Stdio` |
| --- | ---: | ---: |
| `stage1_bytes` | — | `3,443,608` (`24.607 s` Rust seed) |
| `stage2_bytes` == `stage3_bytes` | `1,476,632` | `1,681,032` (`+204,400 B`, full DB + SHA-256 + JSON + LSP server) |
| `stage2.c` == `stage3.c` bytes | `4,403,923` | `5,086,608` |
| `stage1_to_stage2_sec` | `11.761 s` | `13.613 s` |
| `stage2_to_stage3_sec` | `11.534 s` | `13.654 s` |
| `stage2_self_check` | `{"modules":22,"diags":[]}` | `{"modules":24,"diags":[]}` |

- `stage2.c == stage3.c` SHA-256: `8ad63ec21dcbc49304d61ba824a41bb29e281ac44d193ae33f77404e66292808`
- `stage2 == stage3` SHA-256: `0b78dab74859e19ed7ffb0771c698fb3333b2aec01d2c61c20ac02c26de554ea`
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

- `helium2_z03_db_lsp.py` on `stage2`: **`6/6 OK` (`3.406 s`)**
  - `test_01_protocol_lifecycle_and_negative_controls`: PASS (`-32002`, `-32700`, `-32601`, `-32800`, `-32602`, shutdown+exit=0, exit-no-shutdown=1, missing/oversized `Content-Length` rejected).
  - `test_02_cli_incremental_cache_and_corruption_fallback`: PASS (cold, hit `0/0`, body-only `rechecked=1 skipped=3`, iface field rename invalidation matching clean `slimec check`, corrupt + wrong-version cache recovery).
  - `test_03_lsp_hover_definition_completion_rename_and_utf16`: PASS (emoji UTF-16 surrogate pair column offsets, hover, cross-module def for fn/method/variant/field, dot completion hiding private items, ranged edit, shadowed local rename, cross-module fn rename, `didClose` clearing).
  - `test_04_generic_repeat_soundness_and_randomized_fuzz`: PASS (`E0407` generic repeat soundness + **50/50** randomized multi-module edits matching clean `slimec check` across both CLI `--incremental` and live LSP, `body_only_skips=9`, zero missed/phantom diagnostics).
  - `test_05_latency_benchmark_small_and_50_module`: PASS (see table below).
  - `test_06_rename_disambiguation_and_100k_latency`: PASS (`Alpha.x` rename leaves `Beta.x` untouched and targets only the identifier token span; local `x` rename leaves struct-literal label `x:` untouched; 111,079-line benchmark below).
- `helium2_z03_db_lsp.py` on `stage2` built with `-fsanitize=address,undefined`: **`6/6 OK` (`7.947 s`, zero ASan/UBSan findings)**.

### Bugs Caught & Fixed During Development
1. **Cross-module `use` reverse-dep gap:** Initially `extract_dep_edges` tracked only `mod` declarations, missing `mid.slime -> leaf.slime` via `use crate.leaf.*`. Added `populate_use_deps` using `resolve.expand_use_paths` so interface edits invalidate all `use` importers transitively.
2. **O(S^2) duplicate symbol scan & unrelated module cloning on 100k-line edit:** Initial 111,079-line warm edit measured `132.18 ms` p50 (`147.85 ms` p95; cold `13,367.5 ms`). Replaced linear `has_dup_sym` with O(1) FNV-1a open-addressed `sym_set_contains_or_insert`, narrowed `check_one_module` to `collect_target_closure`, and reused cached global `resolve_diags` on body-only edits — improving 111k-line warm latency **30.5x** (`4.33 ms` p50, `5.07 ms` p95) and cold load **51.5x** (`259.7 ms`).
3. **Struct field rename span clobber:** Initially `handle_rename` used `fields[fi].start..end` (covering `pub x: i32`). Fixed to locate the exact `.Ident` token matching `old_name` inside the field span, and added receiver-type disambiguation + struct-literal label exclusion for local renames.

## Measured Latency Benchmarks (Compiled `stage2` `slimec lsp`, Stdio Pipes)

End-to-end `textDocument/didChange` (single-line body edit) -> `textDocument/publishDiagnostics` on macOS arm64:

| Workspace | Lines | Modules | Cold Open | Warm p50 | Warm p95 | Warm Max | Rechecked / Skipped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Small 4-module | ~40 | 4 | `8.96 ms` | **`0.15 ms`** | **`0.22 ms`** | `0.34 ms` | `1 / 3` |
| 50-module | ~500 | 50 | `353.13 ms` | **`0.65 ms`** | **`0.77 ms`** | `0.90 ms` | `1 / 49` |
| Self-hosted `slimec` (`token.slime` edit) | `32,451` | 24 | `487.2 ms` | **`1.76 ms`** | **`1.91 ms`** | `2.18 ms` | `1 / 23` |
| 100k-line synthetic (`m0.slime` edit) | `111,079` | 100 | `259.7 ms` | **`4.33 ms`** | **`5.07 ms`** | `5.28 ms` | `1 / 99` |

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
