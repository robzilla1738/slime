# R06 · Restore HTTP packages and accurate diagnostics

[Order brief](../../../work/R06.md) · [Scorecard](../../../SCORECARD.md)

## Reopened after the executable entry check

The old test created an executable without a main function. R17 correctly
diagnosed that package. The replacement in `30e08f03` checks 31 standard
modules in both editions, each in an executable with an entry point and
a library, plus a separate missing-entry rejection. This exposed real
failures in linked builtin methods and the allocation contract of the
accessibility constructors. Three of four initial checks failed. A client
still cannot define its own inherent methods on builtin types.

The standard file containing each item now supplies its identity and edition
to lowering, including implicit imports in editor queries. Test `2cd2255c`
failed before `e15c7945`. The explicit zero-capacity representation in
`1b1e35ed` and `62c37477` keeps empty accessibility values allocation-free.
MIR verification, allocation reporting and native emission agree on empty
storage. A real growth can still violate `@no_alloc`. The first write
allocates storage normally. Test `a05703a4` exposed the previous disagreement.

### Reproduction at 24ec03379357207eccbd651a8a96a0cf603dc86d

Apple M5 Max, macOS 27.3.1 arm64, Rust/Cargo 1.100.1, LLVM/Clang/LLD
23.1.8, Node 24.24.0, Python 3.15.3. The debug CLI SHA-256 was
`10c864462bcb85b528bf95f1125f6ed60b53b238dd1dfdd7a637434ece355ace`.

```sh
export CARGO_BUILD_JOBS=2 SLIME_ENFORCE_TIMING=0
cargo test --locked -p slime-cli --test r06_http_imports -- --test-threads=2
cargo test --locked -p slime-cli --test fix_http_run_and_empty_replies --test ticket21_http --test main_result_return -- --test-threads=1
for input in docs/v0.1.0/evidence/0.0.10/http apps/slime_shop apps/slime_shop/server/main.slime apps/order_service apps/order_service/slime_native/src/main.slime; do
  target/debug/slime check "$input"
done
target/debug/slime build apps/slime_shop/server/main.slime --target native --release --out target/resume/shop
target/debug/slime build docs/v0.1.0/evidence/orders/R06/empty-buffer.slime --target web --release --lib --out target/resume/web2
node docs/v0.1.0/evidence/orders/R06/empty-buffer.mjs target/resume/web2
cargo test --locked -p slime-stdlib -p slime-hir -p slime-pkg -p slime-db --no-fail-fast
```

All 16 focused tests passed in 13.45 s, including partial writes and retries
in both editions. The three Mac suites passed 3 + 5 + 2 tests, taking
33.92, 18.95 and 19.51 s respectively. The existing opt-in internet test
was outside those ten. All five source checks passed. Shop built eight
units with zero reuse and a 390,200-byte Mach-O. The generated WebAssembly
binding passed 10,000 alternating empty and first-write calls. The linked
suites failed only on the debug worker stack in `r13_repo_attack`, reproduced
with the editor's keyword chain in R18.

| Local record | SHA-256 |
| --- | --- |
| Original failures | `3f89d184aeeaff90fb361f786d5634dc56eefe02870d11f0c883a5040ab15c74` |
| Editor regression | `40354f6508ef2aacfcd77a584b4816db9f1b7d5fb875aa539df68f61b03f6e4a` |
| Allocation regression | `402af380e45847d07353dcdebc896ee530ffee48b95ac72e4da6ed031d7dfa65` |
| Focused tests | `2fb0c9f3096c4841b4075d9c6902052e8b7f32c4a4c3312c59e7555218b9c138` |
| Mac suites | `0909767d03a92f8daee02e688113b2814a264cfddfae534a9a514547fbff9cba` |
| Shop executable | `8360779e297090797c2c9c2918da45ef95cb2f8e00a61b45bbf7ee6d76f8d312` |
| Linked suites | `809cc4a6567b23443d86ed217e9f525ec4f2d9713fe711eb61b5910e36e668cb` |

## Whole gate

The release editor campaign in `bash tools/ci.sh` passed 10,000 mixed edits
and 100,000 edits across 962 files. The complete command stayed red.
Workspace tests reported three failing targets. The builtin Input
shorthands and the debug editor stack are tracked in R18. The third,
specializations, reached the same stale JSON lock as the streaming JSON
gate. That lock was stale before this change, and std.a11y changes its
new digest. R15 owns its regeneration. Combined rehearsal 3946bc4e
regenerated the content hash starting b252c7d5 and passed the offline
locked check and streaming JSON tests. Strict workspace lint stopped in
the parser. The final worktree check also flagged my concurrent edit to
this evidence file. Its before/after diff lists only this README.
The combined tree at 3946bc4e passed strict Clippy with all
targets. The Linux X11 ladder requires xvfb-run, unavailable on this Mac.

`cargo clippy --locked -p slime-cli --test r06_http_imports --no-deps -- -D warnings`
passed separately. The [independent rerun](independent-review.md) adds
a repeated edition change and separate C and WebAssembly consumers.

| Local record | SHA-256 |
| --- | --- |
| Full suite | 701bc653fcf7d33b3f66381c77a3b06bc581d224c91bd3394f408befe576e4ac |
| Focused Clippy | 695abe2effaeafaf46c0b8a60978e98341a86dea9d97b8fbae9813215c8dba20 |
| Combined workspace Clippy | 5ab1b259dc2c1a8b08bd4da60de159124d3447a79e7082a34d607721605a3905 |

## Original handoff before reopening

- **Status:** submitted for independent review
- **Work branch:** `v0.1.0/work/R06-restore-http-packages-and-accurate-diagn`
- **Base:** `v0.1.0/integration` at `be386d0b`
- **Proof-first commit:** `3a5839f4` (`test(r06): reproduce HTTP package import and diagnostics failures`)
- **Fix commit:** `30d9e0e53f6dd10539fb721caf51c79cbbc3f4a7`
- **Host:** macOS ARM64 (Darwin arm64)
- **Tools:** Rust 1.99.1, Cargo 1.99.1, Apple Clang 21.0.0, LLVM/Clang/LLD 23.1.8 in the swarm environment, Node 25.6.1, Python 3.14.6
- **Build:** `target/debug/slime` and `target/debug/slime-cli` from this tree

## What changed

1. **Scoped borrow at the actual HTTP write.** `std/http.slime` now borrows
   `out_bufs[slot].as_slice()[off..total]` directly in the `conns[ci].write(...)`
   call instead of binding a local row view. The zero-copy partial-write loop and
   `out_offs` retry state are unchanged; no owned copy was introduced.
2. **Per-module standard library edition.** `StdModule` now carries an explicit
   `edition` (`slime-stdlib/src/lib.rs`). The eight v0.5 library modules
   (`sim`, `http`, `ws`, `rpc`, `store`, `sql`, `render`, `assets`) carry
   `Edition::V05`; the older modules, including literal-brace `serde`, carry
   `Edition::V04`. `parse_std_module` parses with `module.edition` instead of the
   `parse` default, and the edition travels on the parsed module and through
   `LinkedSource::source_editions`. `slime-wasm/src/vfs.rs` uses the same module
   edition rather than a blanket V04 rule.
3. **Stable library source identities and diagnostics.** Embedded modules have
   stable reserved `FileId`s, `register_std_sources` registers them in
   standalone `SourceMap`s, and `resolve_std_module` no longer reuses the
   importing file's `FileId`. `SourceMap` supports reserved sparse IDs while
   retaining sequential IDs for normal files. Standalone CLI check/build/run/test
   and fix paths register the library sources, so an error in standard library
   source resolves to `std/<name>.slime:<line>` rather than clamping to the
   importing file's last line. `slime-llvm` debug info maps file IDs explicitly
   instead of indexing a dense vector, and package debug mapping preserves IDs.

## Proof-first (before the fix)

At `3a5839f4`, with the new tests compiled and run against the pre-fix tree:

```sh
cargo test --locked -p slime-cli --test r06_http_imports
```

Expected: the new regressions expose the public bug; the serde control passes.

Observed:

- `both_editions_import_http_as_package_and_file` **FAILED** (`E0409` at `std/http.slime:1459`)
- `standalone_http_diagnostics_resolve_to_library_source` **FAILED** (diagnostic pointed at blank importing-file line instead of `std/http.slime`)
- `std_module_spans_keep_library_identity` **FAILED** (`resolve_std_module` returned `FileId(7)`, the importer's id)
- `package_std_http_records_library_edition_independent_of_client` **FAILED** (`E0409`)
- `partial_writes_and_retries_preserve_response_bytes` **FAILED** (server package could not check)
- **Control passed:** `serde_keeps_library_edition_in_both_client_editions`

Before the fix, `./target/debug/slime check apps/slime_shop/server/main.slime`
reported `E0409` at blank `apps/slime_shop/server/main.slime:1024:1` instead of
`std/http.slime:1459:21`.

## After the fix

### R06 regressions

```sh
cargo test --locked -p slime-cli --test r06_http_imports
```

Observed: **9 passed, 0 failed** (including the serde control, all public std
module package imports in editions 0.4 and 0.5, Shop/order-service checks, and
byte-exact partial writes).

```sh
./target/debug/slime check docs/v0.1.0/evidence/0.0.10/http
./target/debug/slime check apps/slime_shop
./target/debug/slime check apps/slime_shop/server/main.slime
./target/debug/slime check apps/order_service
./target/debug/slime check apps/order_service/slime_native/src/main.slime
```

Observed: all five exit 0 with zero errors (the reduced HTTP fixture and both
Shop/order-service package and standalone-file paths).

### All ten affected Mac checks

```sh
cargo test --locked -p slime-stdlib
cargo test --locked -p slime-cli --test fix_http_run_and_empty_replies
cargo test --locked -p slime-cli --test ticket21_http
cargo test --locked -p slime-cli --test main_result_return
```

Observed:

- `slime-stdlib`: **all pass** (`stdlib_check` 4/4, `v05_stdlib` 3/3,
  `verify_release_and_replay` 4/4, `module_editions` 2/2). The three previously
  failing library tests are green: `all_std_modules_parse_format_roundtrip_and_type_check`,
  `execute_all_bundled_tests`, `v05_std_modules_check_clean_and_pass_tests_zero_alloc`.
- `fix_http_run_and_empty_replies`: **3 passed, 1 ignored** (the ignored test is
  the existing `live_https_sites_vm_jit_native_parity`, requires outbound internet).
- `ticket21_http`: **5 passed, 0 failed** (including the four previously failed
  HTTP tests: client/TLS, 1000-connection server, slow reader, forall/fuzz).
- `main_result_return`: **2 passed, 0 failed** (including the previously failed
  `ticket21_main_result_http_error_shape_and_minimal_binary`).

### Shop build

```sh
SLIME_BIN="$PWD/target/debug/slime" bash apps/slime_shop/build_native.sh <tmp>/native default
SLIME_BIN="$PWD/target/debug/slime" bash apps/slime_shop/build.sh <tmp>/lib
```

Observed: both exit 0. `build_native.sh` produced `slime_shop` (**390,072 B**,
380.93 KiB) and `build.sh` produced `libslime_shop.o/.a`, `slime_shop.h`, and ran
`v05_caller` successfully (`libslime_shop.o`: 59,792 B, code 42,168 B / 41.18 KiB).
`apps/slime_shop/slime.lock` remained unchanged.

### Partial writes and retries

`partial_writes_and_retries_preserve_response_bytes` builds a native
`std.http.serve` server returning 524,288 bytes of repeating `ABCD`, writes a
request, pauses reading for 250 ms to fill the loopback send buffer, then reads
the complete response. Observed: **passed**, exact 524,288-byte body with every
4-byte block `ABCD`; no duplicates or truncation. Existing slower/large tests
(`slow_response_reader_does_not_head_of_line_block`, `twenty_line_http_server...`)
also passed.

### Intentionally bad library location

Temporarily appended an unresolved symbol (`missing_symbol_r06`) at line 1815 of
`std/http.slime`, rebuilt with `cargo build --locked -p slime-cli`, then ran:

```sh
./target/debug/slime check apps/slime_shop/server/main.slime
```

Observed (before restoring `std/http.slime`):

```text
error[E0211]: cannot find value `missing_symbol_r06` in this scope
    --> std/http.slime:1815:13
```

The diagnostic resolved to library source instead of blank Shop line 1024. The
file was restored and the CLI rebuilt; no intentional error remains in the tree.

### Additional focused checks

```sh
cargo test --locked -p slime-stdlib -p slime-diagnostics -p slime-hir
cargo test --locked -p slime-pkg
cargo test --locked -p slime-check
cargo test --locked -p slime-lower --no-fail-fast
cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
cargo test --locked -p slime-cli --test ticket04_editions --test fix_cli --test ticket22_real_json --test ticket15_everyday_ops --test t26_compiler_ergonomics
cargo test --locked -p slime-cli --test cli_e2e
cargo test --locked -p slime-cli --test native_handles
cargo test --locked -p slime-cli --test ticket03_no_silent_programs
```

Observed results:

- diagnostics/hir/stdlib: all pass.
- slime-pkg: 52 rechecked tests pass except one environment-only `t23_pkg_trust`
  case whose fixture creates a Git commit as `Slime CI <ci@slime.dev>` and is
  rejected by the machine's global author guard; unrelated to R06.
- slime-check: all 121 tests pass.
- slime-lower: all pass except the two pre-existing known failures
  `print_parity::unused_print_emits_zero_helpers_or_imports` and
  `t06_repo_bench::t06_repo_400loc_parity_and_native_lookup_benchmark`.
- slime-wasm: 10/10 pass (separate workspace lock updated to record the new
  `slime-stdlib -> slime-syntax` dependency; `--locked` passes).
- CLI focused suites: `ticket04_editions` 3/3, `fix_cli` 4/4,
  `ticket22_real_json` 2/2, `ticket15_everyday_ops` 3/3,
  `t26_compiler_ergonomics` 6/6, `cli_e2e` 18/18, `native_handles` 11/11,
  `ticket03_no_silent_programs` 5/5.
- A standalone native debug build importing `std.http` succeeded and ran
  (`7i32`), exercising sparse source IDs in `slime-llvm` debug info.
- `slime-db`: all pass except the two pre-existing failures owned by R13
  (`moved_declaration_relowers_generated_table_callback`,
  `semantic_queries_on_golden_particle_arena_and_landing_flight`).
- `slime-llvm`: known pre-existing failure
  `t18_asin_acos_four_backend_bit_exact_and_fast_math_and_zero_bytes` remains
  (R14 scope); other suites pass.
- Clippy: no new warnings in changed production code; the full strict clippy
  gate is blocked by pre-existing warnings in `slime-mir` (`box_collection`,
  `needless_lifetimes`, `needless_range_loop`) and `slime-hir::lower`
  (`too_many_arguments`).

## Costs

- Debug CLI incremental rebuild after source changes: ~3.6–31 s depending on
  touched crates; initial dependency build ~29 s (`slime-stdlib` tests) and
  ~66 s (`slime-cli`).
- Native Shop server release build and C library build completed successfully
  with the sizes above.
- No runtime or binary-size increase from owned copies; the only runtime data
  addition is 31 static module edition fields. The guarded performance gate
  (`bash tools/ci.sh`/timing checks) was not run in this busy shared host
  session; no timing result is claimed here.

## Still not true / remaining risks

- Built-in implementation modules (`option`, `result`, `vec`, `str`, `map`,
  `set`) still reject explicit package imports with `E0316`, and `std.a11y`
  still fails its own allocation check on package import. These are pre-existing
  items assigned to L09/R14 by the coverage map, not R06; all 31 modules compile
  under their own editions in the stdlib loader, and all 24 public modules
  (including `http`) import in packages of both editions.
- `SlimeDb`'s standalone HIR path still constructs its module in code owned by
  other active orders (`crates/slime-hir/src/lower.rs`, R17) and does not
  populate `source_editions` for standard modules; the package linker and
  `slime-lower` compile path do carry them, and CLI single-file diagnostics now
  render library source correctly.
- `live_https_sites_vm_jit_native_parity` remains ignored (requires outbound
  internet), unchanged from the audit.
- Full `bash tools/ci.sh` and the full workspace timing/size gate were not run;
  the known baseline failures listed above remain owned by other orders.
