# Z02 Blood 20/20 Compatibility Report (`helium2-z02-blood`)

## Branch & Scope

- Branch: `v0.1.0/fix/helium2-z02-blood`
- Base: `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- Strict ownership: `crates/slime-port/src/blood/`, Blood test files under `crates/slime-port/tests/`, and this evidence file (`docs/v0.1.0/evidence/orders/Z02/helium2-z02-blood.md`).
- No nerfs: `LAYOUT_MAX_DEPTH = 264` was preserved, `PoolTasks` / `Tasks.Deterministic` scheduler grant checks remain enforced, and no test was skipped, deleted, or weakened.

## Environment & Tool Versions

- Host: `Darwin arm64` (`macOS 27.3.1`, build `26C91`)
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- C/LLVM: `Homebrew clang version 23.1.8` / LLVM `23.1.8`
- Python: `Python 3.15.3`
- Reference Blood toolchain: `blood 0.0.27 (#fcb6d629, store vintage #b6a0044a)`
- Pinned Blood packages: 20 packages under `.slime-local/targets/jan-port10/blood/pkg`

## Before vs After Summary

Compared against the prior baseline documented in `docs/v0.1.0/evidence/orders/Z02/helium-blood20.md`:

| Area | Before (`64783de0`) | After (`helium2-z02-blood`) |
| --- | --- | --- |
| Clean translation (`slime-port pkg blood`) | 17/20 packages clean (`jwt` 185/198, `kv` 1029/1057, `log` failed closed at `file.blood:598`, `math` `5 M_BLOOD_LAYOUT`) | **20/20 packages at `100.00%` clean prod fns, `100.00%` clean test fns, `0` parse errors, `diag_counts: {}`, `uses_trusted: false`, `obligations_count: 0`** |
| `jsonrpc` | `0` check errors; JIT `40/40` | `0` check errors, `0` warnings; JIT **`40 passed; 0 failed`** |
| `math` | `dmat` `0` errors / `74/74`; `tex/layout/constructs.slime` `130` check errors, `5 M_BLOOD_LAYOUT` | All 4 emitted modules (`dmat`, `tex`, `tex/layout`, `tex/layout/constructs`) **`0 errors, 0 warnings`**; `dmat` JIT **`74 passed; 0 failed`**; `constructs` JIT **`155 passed; 5 failed`** (see Open Items) |
| `jwt` | `185/198` (`93.43%`), `8 M_BLOOD_MULTI_FAILS`, `46 M_BLOOD_UNSUPPORTED`, `660` check errors | **`198/198` (`100.00%`), `43/43` tests, `diag_counts: {}`**, `encode.slime` **`0 errors, 0 warnings`**, JIT **`43 passed; 0 failed`** (RFC 7515/7519/8037/2104/8725, Go/Rust interop, zero-alloc `@budget(heap_allocs: 0)`, wipe, `FailingCrypto`) |
| `log` | Failed closed at `file.blood:598` (`worker requires Tasks`) | **`231/231` (`100.00%`), `83/83` tests, `diag_counts: {}`**, `0` `E0101` parse errors; `slime check` still reports semantic errors (see Open Items) |
| `kv` | `1029/1057` (`97.35%`), `2 M_BLOOD_MULTI_FAILS`, `2 M_BLOOD_RECORD`, `379 M_BLOOD_UNSUPPORTED` | **`1163/1163` (`100.00%`), `190/190` tests, `diag_counts: {}`**, `0` `E0101` parse errors; `slime check` still reports semantic errors (see Open Items) |

## Full 20/20 Pinned Blood Package Matrix

| Package | Files | Parse Err | Prod Fns Clean | Test Fns Clean | Comments | Capabilities | `diag_counts` |
| --- | ---: | ---: | ---: | ---: | ---: | --- | --- |
| `ansi` | 2 | 0 | 50/50 (100.00%) | 14/14 | 166/166 | `[]` | `{}` |
| `bitmap` | 14 | 0 | 299/299 (100.00%) | 26/26 | 524/524 | `[]` | `{}` |
| `cbor` | 10 | 0 | 311/311 (100.00%) | 48/48 | 683/683 | `[]` | `{}` |
| `color` | 8 | 0 | 121/121 (100.00%) | 50/50 | 206/206 | `[]` | `{}` |
| `csv` | 13 | 0 | 303/303 (100.00%) | 74/74 | 317/317 | `[]` | `{}` |
| `decimal` | 7 | 0 | 160/160 (100.00%) | 16/16 | 425/425 | `[]` | `{}` |
| `diff` | 23 | 0 | 359/359 (100.00%) | 150/150 | 852/852 | `[]` | `{}` |
| `fuzzy` | 12 | 0 | 246/246 (100.00%) | 58/58 | 389/389 | `[]` | `{}` |
| `graph` | 11 | 0 | 516/516 (100.00%) | 57/57 | 435/435 | `[]` | `{}` |
| `jsonrpc` | 7 | 0 | 235/235 (100.00%) | 40/40 | 464/464 | `[]` | `{}` |
| `jwt` | 7 | 0 | 198/198 (100.00%) | 43/43 | 418/418 | `["Crypto"]` | `{}` |
| `kmeans` | 9 | 0 | 218/218 (100.00%) | 77/77 | 257/257 | `["Tasks"]` | `{}` |
| `log` | 14 | 0 | 231/231 (100.00%) | 83/83 | 216/216 | `["Clock", "Control", "Env", "Fs", "Log", "Stdio", "Tasks"]` | `{}` |
| `lz4` | 10 | 0 | 126/126 (100.00%) | 107/107 | 279/279 | `[]` | `{}` |
| `math` | 30 | 0 | 879/879 (100.00%) | 234/234 | 1045/1045 | `[]` | `{}` |
| `merkle` | 4 | 0 | 83/83 (100.00%) | 27/27 | 311/311 | `[]` | `{}` |
| `msgpack` | 13 | 0 | 304/304 (100.00%) | 92/92 | 465/465 | `[]` | `{}` |
| `rational` | 6 | 0 | 183/183 (100.00%) | 24/24 | 369/369 | `[]` | `{}` |
| `semver` | 6 | 0 | 113/113 (100.00%) | 16/16 | 194/194 | `[]` | `{}` |
| `kv` | 41 | 0 | 1163/1163 (100.00%) | 190/190 | 1831/1831 | `["ClockCtrl", "FpProbe", "Fs", "Net", "NetCtrl", "Poll", "Random", "RtFsLogCtrl", "TapeCtrl"]` | `{}` |

## Key Changes

- **Parser & AST (`ast.rs`, `parse.rs`):** Added `LayerDecl.setup: Vec<Stmt>` for leading `let`/`defer`/`errdefer` statements in `layer` declarations, negative numeric literal patterns (`Pattern::Lit(Expr::Unary("-", ..))`), and `for..else` expression wrapping.
- **Defunctionalized `layer` / `provide` & Crypto (`emit/layers.rs`, `emit/crypto.slime`, `emit/base64.slime`, `emit/blood_log.slime`):**
  - Lowered `crypto.Crypto` layers (including `Unaudited` and custom layers such as `FailingCrypto`) into `_BloodCryptoProvider` while keeping `PoolTasks` / `Tasks.Deterministic` scheduler grant checks intact.
  - Added FIPS 180-4 SHA-384 (independently verified against exact cube-root constants; fixed `K[22]` nibble typo `0x5cb0a9dcbd41fbdc` -> `0x5cb0a9dcbd41fbd4`) and RFC 2104 / RFC 4231 HMAC-{256,384,512} plus Ed25519 wiring to Slime `std/crypto`.
  - Added strict RFC 4648 base64url (`.UrlNoPad`) codec rejecting non-canonical trailing bits, padding, standard alphabet, and `len % 4 == 1`.
  - Added faithful `std.log` value types (`_BloodLogLevel`, `_BloodLogRecordKind`, `_BloodSpanStatus`, `_BloodTraceId`, `_BloodSpanId`, `_BloodSpanContext`, `_BloodSpanOpen`, `_BloodLogValue`, owned `_BloodLogField`, `_BloodOwnedField`, `_BloodLogRecord`, `_blood_log_own_fields`), `std.sys` IO descriptors (`_BloodIoKind` incl. `WouldBlock`, `_BloodIoError` with `path`, `_blood_sys_io`, `_blood_sys_io_of`, `_BloodFileKind`, `_BloodOpenHow`, `_BloodStat`, `_BloodFd`, `_BloodWall`, `_BLOOD_OS_{EIO,EBADF,ENOSYS}`), `_BloodTimestamp` + `_blood_format_rfc3339` (Euclidean floor division + Howard Hinnant `civil_from_days` with trailing-zero trimming matching Blood v0.0.27), `_BloodCase` + `_blood_push_hex_u64`, and `_blood_text_into_bytes`.
- **JSON, Text, BTree, Color, Hashing (`emit/json_pull.slime`, `emit/json.slime`, `emit/json.rs`, `emit/color.slime`, `emit/btree.rs`, `emit/text.rs`, `emit/xxh64.slime`):**
  - Refactored `_BloodJsonPull` to `@copy struct` without holding `src: [u8]`, eliminating all `E0404` exclusivity conflicts in `jwt` while keeping `jsonrpc` at `0` errors and `40/40`.
  - Added `_blood_json_push_str_bytes`, `_blood_json_push_escape_byte_with`, `std.io.parse_ieee_f64_slice` and `decimal_digits` declarations in `declare_pull()`, and `Json` for `Vec<u64>` / `_BloodOptionalText`.
  - Added standard XXH64 (`_blood_xxh64`, `_BloodXxh64`) verified against Blood v0.0.27 reference vectors (`0xef46db3751d8e999`, `0x44bc2cf5ad770999`).
  - Added `11u8` (`\x0b`) to `_blood_bytes_trim_ascii` (fixing the `math/constructs` color parsing test).
  - Added `std.text.eq_ignore_ascii_case` (2-arg) and `std.text.into_bytes`.
- **Type & Error Lowering (`emit.rs`, `emit/traits.rs`, `emit/wide.rs`, `emit/intrinsics.rs`, `emit/generator.rs`, `emit/buffers.rs`, `emit/attempts.rs`, `emit/mutations.rs`, `emit/owned_text.slime`):**
  - Mapped `std.sys.IoError` -> `_BloodIoError` and `crypto.Error` -> `_BloodCryptoError` in `leaf_error_type` (fixing `kv`'s final 2 `M_BLOOD_MULTI_FAILS` and `log`'s 28 `IoError` `E0301` errors).
  - Qualified nested namespace paths (`std.log.*`, `std.sys.*`, `std.enc.Case.*`, `std.Ordering.*`) across `namespace_value`, `record_pattern_head`, `record_name`, and `render_call` (splitting on `.` instead of sanitizing `.` to `_`).
  - Marked fieldless enums `@copy` to match `emit_struct`'s `all_copy` assumption, while tracking `view_return_owners` so structs that return borrowed views from `self` (e.g. `Row` in `blood_identity_inputs`) are not auto-marked `@copy`.
  - Lowered `verify.Spec.try_linearizable` named `name:` arg in `emit/generator.rs`.
  - Stripped active namespace prefix in `infer_expr_type` (`jwt.verify` / `jwt.sign`) and emitted `_BloodText.from_static` for `const str` identifiers in zero-alloc contexts.
  - Added verified Blood v0.0.27 layout sizes for `std.log.TraceId` (16), `SpanId` (8), `Option<SpanId>` (8, niche-packed), and `SpanContext` (32), so `SpanTracker.Meta = 56`.
- **New Tests (`crates/slime-port/tests/`):**
  - `z02_helium2_blood_math.rs` (3 tests)
  - `z02_helium2_blood_jwt.rs` (2 tests — RFC 4231 TC2/TC6 HMAC-{256,384,512}, strict RFC 4648 base64url, `FailingCrypto` layer dispatch, `for..else`)
  - `z02_helium2_blood_log_kv.rs` (3 tests — `std.log` layout sizes, inclusive `..=` `for..else`, negative patterns, `layer` setup stmts, `try_linearizable`, RFC 3339, XXH64 one-shot/streaming, JSON byte escaping, hex, ASCII case-eq, `std.Ordering`)

## Upstream Blood `0.0.27` Standalone Refusals

Running `blood test` directly inside each standalone pinned package directory reports:

- `jwt`: `refused request: package.blood: dependency 'crypto' is not a workspace member; add it to workspace.blood or specify a source (.Blood, .Git, .Path)` (`refused=1`)
- `kv`: `refused request: package.blood: dependency 'verify' is not a workspace member; add it to workspace.blood or specify a source (.Blood, .Git, .Path)` (`refused=1`)
- `log`: `refused request: [load] rejected unbound_name: std.log.Record.Kind is not bound; did you mean cli.Kind or std.json.Kind or std.sys.Fs.Lock.Kind? (format.blood) at format.blood:4:57` (and `std.log.Value` at `format.blood:60:87`)

Slime's `jwt` tests were therefore validated against RFC 7515/7519/8037/2104/4231/8725 and the interop vectors embedded in the package, and the new RFC 3339 / XXH64 / `std.log` layout assertions were cross-checked directly against standalone `blood 0.0.27` probes.

## Exact Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.slime-local/targets/helium2-z02-blood"
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
WT="$PWD/.slime-local/worktrees/helium2-z02-blood"
PKG="$PWD/.slime-local/targets/jan-port10/blood/pkg"

cargo clippy --locked --offline --manifest-path "$WT/Cargo.toml" -p slime-port --all-targets -- -D warnings
cargo build --locked --offline --manifest-path "$WT/Cargo.toml" -p slime-port
cargo test --locked --offline --manifest-path "$WT/Cargo.toml" -p slime-port \
  --test z02_helium2_blood_math \
  --test z02_helium2_blood_jwt \
  --test z02_helium2_blood_log_kv \
  --test z02_review_helium_blood20 \
  --test z02_review_helium_port25_adversarial \
  --test z02_review_birch_w4c_adversarial \
  --test z02_w4c_multilang_parity \
  --test z02_linked_packages \
  --test z02_blood_parity

for d in "$PKG"/*/; do
  p=$(basename "$d")
  "$CARGO_TARGET_DIR/debug/slime-port" pkg blood "$d" -o "$CARGO_TARGET_DIR/final20/$p/pkg" --json > "$CARGO_TARGET_DIR/final20/$p/report.json"
done

"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/jsonrpc/pkg/src/client.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/jsonrpc/pkg/src/lib.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/jwt/pkg/src/encode.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/math/pkg/src/dmat.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/math/pkg/src/tex.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/math/pkg/src/tex/layout.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/math/pkg/src/tex/layout/constructs.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/log/pkg/src/file.slime"
"$SLIME_BIN" check "$CARGO_TARGET_DIR/final20/kv/pkg/src/backing.slime"

"$SLIME_BIN" test "$CARGO_TARGET_DIR/final20/jsonrpc/pkg/src/client.slime" --backend jit --no-record --jobs 2
"$SLIME_BIN" test "$CARGO_TARGET_DIR/final20/jwt/pkg/src/encode.slime" --backend jit --no-record --jobs 2
"$SLIME_BIN" test "$CARGO_TARGET_DIR/final20/math/pkg/src/dmat.slime" --backend jit --no-record --jobs 2
"$SLIME_BIN" test "$CARGO_TARGET_DIR/final20/math/pkg/src/tex/layout/constructs.slime" --backend jit --no-record --jobs 2
```

## Verification Results

- `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings`: **PASS** (`0` warnings, `0` errors).
- Rust suites: **180/180 PASS**
  - `z02_blood_parity`: `1 passed; 0 failed` (`0.12s`)
  - `z02_helium2_blood_jwt`: `2 passed; 0 failed` (`0.27s`)
  - `z02_helium2_blood_log_kv`: `3 passed; 0 failed` (`0.11s`)
  - `z02_helium2_blood_math`: `3 passed; 0 failed` (`0.08s`)
  - `z02_linked_packages`: `153 passed; 0 failed` (`4.50s`)
  - `z02_review_birch_w4c_adversarial`: `4 passed; 0 failed` (`0.00s`)
  - `z02_review_helium_blood20`: `4 passed; 0 failed` (`0.14s`)
  - `z02_review_helium_port25_adversarial`: `6 passed; 0 failed` (`5.53s`)
  - `z02_w4c_multilang_parity`: `4 passed; 0 failed` (`0.34s`)
- `slime check`:
  - `jsonrpc` (`client.slime`, `lib.slime`): `0 errors, 0 warnings`
  - `jwt` (`encode.slime`): `0 errors, 0 warnings`
  - `math` (`dmat.slime`, `tex.slime`, `tex/layout.slime`, `tex/layout/constructs.slime`): `0 errors, 0 warnings`
  - `log` (`file.slime`): `0` `E0101` parse errors (`532 E0211`, `266 E0315`, `200 E0407`, `121 E0305`, `116 E0306`, `67 E0310`, `40 E0405`, `22 E0301`, `18 E0320`, `5 E0401`, `3 E0313`, `3 E0309`, `2 E0312`, `2 E0307`, `2 E0304`, `1 E0409`, `1 E0319`)
  - `kv` (`backing.slime`): `0` `E0101` parse errors (`1882 E0315`, `1472 E0211`, `687 E0310`, `363 E0320`, `313 E0306`, `181 E0313`, `164 E0305`, `110 E0405`, `104 E0301`, `89 E0312`, `84 E0407`, `10 E0321`, `7 E0409`, `4 E0404`, `4 E0401`, `3 E0316`, `1 E0302`)
- JIT test logs (full logs omitted from Git):
  - `jsonrpc/jit.log`: **`40 passed; 0 failed`** (`40183.21 ms; compile 38746.77 ms, run 62.55 ms`), SHA-256 `86e674dcaa85b2fec4b84b6547a38ba21483745daddd1b8f8a0288a199a26de0`
  - `jwt/jit.log`: **`43 passed; 0 failed`** (`80562.47 ms; compile 79434.84 ms, run 73.62 ms`), SHA-256 `f07c790bece5b50a88ef7e45db988cd8f0986c326e6db9a35904bb8afd8e4030`
  - `math/dmat_jit.log`: **`74 passed; 0 failed`** (`16062.05 ms; compile 15581.92 ms, run 24.22 ms`), SHA-256 `285acc958f5c3e5d1423df196619b9a17e8d1a70ee91f3cd3c4a4e9e48022594`
  - `math/constructs_jit.log`: **`155 passed; 5 failed`** (`145800.66 ms; compile 137436.27 ms, run 1641.15 ms`), SHA-256 `9a54bab1e16889834206cc942a4dbb31c3bbac781fbca3d3f86373dc3e6e1993`
  - `log/check_file.txt`: SHA-256 `c8ab53d5f9470c7a28a0f84e858ed05a91f8f8b8dca9543637ccb24b326250c2`
  - `kv/check_bak.txt`: SHA-256 `4a35e2e420db94bf509bbd5fb6f84f5f6005778a4baa18fd5c0062e67e6e5ae4`

## Open Items (Honest Limits)

1. **`math/tex/layout/constructs.slime` (5/160 cyclic-node tests on VM and JIT):**
   - `caps preallocation for cyclic rows at max depth`
   - `caps preallocation for cyclic groups at max depth`
   - `rejects invalid hand-constructed table, middle, and sized-delimiter documents`
   - `rejects invalid and cyclic NodeIds on ExtensibleArrow`
   - `rejects invalid and cyclic NodeIds on Phantom, Boxed, Cancel, and Color`
   - All 5 fail with `OutOfMemory: call depth 512 exceeded limit 512` at `layout_fail_if` (line 1321) because Blood's `LAYOUT_MAX_DEPTH = 264` uses 2+ recursive frames per depth level (`layout_node` -> `layout_list` / helper -> `layout_node`, `264 * 2 = 528 > 512`). `LAYOUT_MAX_DEPTH` was NOT lowered. Requires raising Slime's VM/JIT call-depth limit (outside `slime-port` ownership) or iterative layout lowering.
   - `slime test` only accepts `--backend vm|jit` (no `native` backend flag).
2. **`log` and `kv` semantic check / full suite execution:**
   - Both packages now translate at `100.00%` clean prod/test functions with `0` diagnostics and `0` `E0101` parse errors, and their pure `std.log` layout, RFC 3339, JSON byte escaping, hex, ASCII case-eq, `std.Ordering`, `layer` setup, `try_linearizable`, and XXH64 primitives are tested and executed on Slime VM.
   - Full `slime check` (`0` errors) and execution of `log`'s file/rotation/queue/stderr/ring tests and `kv`'s WAL/SST/recovery/SimNet/Nemesis tests remain blocked by Slime runtime/language features outside `slime-port` ownership: user-defined runtime capability methods (`E0315` for `std.Log`, `std.sys.{Fs,Clock,Env,Stdio,Net,Poll,Random}`, `std.sim.*`, `RtFsLogCtrl`, `SvCountCtrl`), shared interior mutability (`Shared<Mutex<T>>` without `mut` receiver), `std.hash.wyhash` exact Blood v0.0.27 specification (unmatched against standard v4/final3 constants; left unstubbed), and `verify.ReachTracker` / `SimFs` / `SimNetStore` harnesses.
3. **No mocks or silent fallbacks:** Unimplemented OS/sim/capability APIs are left visibly unresolved rather than stubbed to pass `slime check`.

## Round 2 Review Fixes (`z02_review_beta_blood_adversarial`)

Merged `origin/v0.1.0/review/helium2-z02-blood` (`ea5862ba06ebc9224ac7e4c1371216aee6803008`) verbatim (`crates/slime-port/tests/z02_review_beta_blood_adversarial.rs` untouched) and fixed all 6 review blockers plus the `push_scalar` Unicode guard:

1. **Custom `crypto.Crypto` layer bodies (`emit/layers.rs`):** Compiled every implemented `crypto.Crypto` layer method body via `self.emit_fn` into `_blood_layer_<Layer>_<method>` helpers (no silent fallback to `.Unaudited`). Omitted or bodyless methods emit `M_BLOOD_LAYER` and fail closed (`Err(_BloodCryptoError.Unsupported)` / `false`).
2. **Direct `crypto.Crypto.*` / `crypto.hmac.*` returns (`emit.rs`, `emit/layers.rs`):** Added `is_direct_crypto_result` so `return` / tail / match-arm emission in `fails { crypto.Error }` functions does not double-wrap `Ok(Result<...>)`, and mapped `crypto.Error.*` in `namespace_value` and `record_pattern_head`.
3. **`linear struct` (`emit.rs`):** Checked `has_attr(&st.attrs, "linear")` in both `copy_records` initialization and `emit_struct` so `linear` structs are never auto-annotated `@copy`.
4. **Aliased `Pull.read_str_bytes` (`emit.rs`):** Propagated `pull_sources` across `let q = p` aliases, cleared stale `pull_sources` on shadowing `let` bindings, and replaced the phantom `"raw"` fallback with an explicit `M_BLOOD_JSON_PULL_SRC` diagnostic.
5. **`Pull` mutability (`emit/mutations.rs`):** Added `"read_f64"` and `"read_str_bytes"` to the mutating-method set so `Pull` bindings become `mut`.
6. **JSON escape hex case (`emit/json.slime`):** Added `_blood_json_encoded_case(b, mut buf, lower)` and forwarded `lower` from `_blood_json_push_escape_byte_with` (`lower = false` emits uppercase `\u001F`).
7. **Unicode guard (`emit/text.rs`):** Added `assert cp <= 0x10FFFFu32 && !(cp >= 0xD800u32 && cp <= 0xDFFFu32)` to `_blood_text_push_scalar` and `_blood_str_push_scalar`.
8. **Own test update (`tests/z02_helium2_blood_jwt.rs`):** Completed the remaining 4 methods on `FailingCrypto` to match `jwt/jwt_tests.blood` after tightening omitted-method diagnostics.

### Round 2 Verification (using shared `.slime-local/shared-64783de0/slime`)

- `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- **10 Rust suites (`187/187 PASS`):**
  - `z02_review_beta_blood_adversarial`: **`7 passed; 0 failed`** (`0.11s`, verbatim untouched)
  - `z02_blood_parity`: `1 passed; 0 failed` (`0.07s`)
  - `z02_helium2_blood_jwt`: `2 passed; 0 failed` (`0.07s`)
  - `z02_helium2_blood_log_kv`: `3 passed; 0 failed` (`0.03s`)
  - `z02_helium2_blood_math`: `3 passed; 0 failed` (`0.02s`)
  - `z02_linked_packages`: `153 passed; 0 failed` (`4.30s`)
  - `z02_review_birch_w4c_adversarial`: `4 passed; 0 failed` (`0.00s`)
  - `z02_review_helium_blood20`: `4 passed; 0 failed` (`0.08s`)
  - `z02_review_helium_port25_adversarial`: `6 passed; 0 failed` (`2.35s`)
  - `z02_w4c_multilang_parity`: `4 passed; 0 failed` (`0.45s`)
- **20/20 pinned Blood packages:** `NOT_100PCT=0` — all 20 packages remain `parse_errors=0`, `100.00%` clean prod/test functions, `100%` comments emitted, `diag_counts={}` (`jwt` now reports `204/204` prod fns because the 6 compiled `FailingCrypto` layer helpers are emitted as real functions).
- `slime check`: `0 errors, 0 warnings` on `jwt/pkg/src/encode.slime`, `jsonrpc/pkg/src/client.slime`, and `math/pkg/src/tex/layout/constructs.slime`.
- JIT (`--backend jit --no-record --jobs 2`): `jwt` **`43 passed; 0 failed`** (`12757.35 ms; compile 12508.07 ms, run 44.68 ms`), `jsonrpc` **`40 passed; 0 failed`** (`5885.98 ms; compile 5624.66 ms, run 25.21 ms`), `math/dmat` **`74 passed; 0 failed`** (`2345.22 ms; compile 2232.52 ms, run 22.55 ms`).
