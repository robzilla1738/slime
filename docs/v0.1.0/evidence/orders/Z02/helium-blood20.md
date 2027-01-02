# Z02 Blood Review Fixes and Remaining 5 Pinned Packages (`helium-z02-blood`)

## Branch & Commits

- Branch: `v0.1.0/fix/helium-z02-blood`
- Base: `63495054` (`origin/v0.1.0/fix/jan-progress`)
- Merged: `3dd7559d` (`origin/v0.1.0/fix/jan-port25`) via `78f0da13`
- Reviewer tests imported verbatim: `f7f29df3` (`crates/slime-port/tests/z02_review_helium_port25_adversarial.rs`, 0 diff lines vs `c8522768`)
- Fix & feature commits:
  - `35a6ba10` — `Fix rev-port25 bugs: JSON put_str order, contains_bytes hygiene, Map.with_capacity usize`
  - `005fef30` — `feat(slime-port/blood): port jsonrpc 40/40 with strict RFC 8259 pull/writer, static _BloodText, and zero-alloc codecs`
  - `8e99af0e` — `feat(slime-port/blood): port math 74/74, fix kv/log/jwt parsing and derive_json`
  - `1a82f0d0` — `test(slime-port): match loop { lowering in w4c blood parity test (#77)`

## Environment & Tool Versions

- Host: `Darwin 27.3.0 arm64`
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- C/LLVM: `Homebrew clang version 23.1.8` / LLVM `23.1.8`
- Python: `Python 3.15.3`
- Reference Blood toolchain: `blood 0.0.27 (#fcb6d629, store vintage #b6a0044a)`
- Pinned Blood packages: `b3b3ac58df3326d9992321c99a4e23195970d8d3` (`pkg/{jsonrpc,jwt,kv,log,math}`)

## Review Findings Resolved (`#26`)

1. `put_str` / `put` side-effect order (`crates/slime-port/src/blood/emit/json.rs`, `json.slime`): reordered `_blood_json_string` / `_blood_json_raw` parameters to `(mut out: [u8], mut at: u64, text: str)` and updated callers so argument evaluation order matches Blood v0.0.27.
2. `Map.contains_bytes` hygiene (`crates/slime-port/src/blood/emit/intrinsics.rs`): avoided shadowing `_blood_key`.
3. `Map.with_capacity(u64)` (`crates/slime-port/src/blood/emit.rs`): lowered capacity via `render_as_usize`.

All 6 tests in `crates/slime-port/tests/z02_review_helium_port25_adversarial.rs` pass unmodified (`0` diff lines vs `c8522768`).

## Pre-Existing Failure Fixed (`#77`)

- `z02_w4c_multilang_parity::blood_if_let_while_let_closure_and_guard_emit_clean_slime` asserted `"while true"` after `bba011dd` lowered Blood `while true` directly to Slime's native `loop {`. Updated assertion to `"loop {"` (`1a82f0d0`).
- `match_scrutinee_or_clone` (`crates/slime-port/src/blood/emit.rs`, `8e99af0e`) now skips cloning `Option<inner>` when `inner` is Copy.

## 5-Package Results (`jsonrpc`, `jwt`, `kv`, `log`, `math`)

Cumulative runnable pinned Blood v0.0.27 packages move from **15/20** to **17/20** (`jsonrpc` 40/40 + `math` 74/74 = **114/114** matching Blood v0.0.27 with zero hand edits). The remaining 3 packages (`jwt`, `kv`, `log`) are refused by Blood v0.0.27 itself in this standalone workspace.

| Package | Blood v0.0.27 (`blood test --offline`) | Port `files` | `parse_errors` | `prod_fns` clean | `test_fns` clean | `comments` | `diag_counts` | Slime check / JIT |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- | --- |
| `jsonrpc` | `40/40 PASS` (`refused=0`) | 7 | 0 | 235/235 (`100.0%`) | 40/40 | 464/464 | `{}` | `0 errors`; JIT **`40 passed; 0 failed`** (`32136.90 ms; compile 30987.20 ms, run 53.57 ms`) |
| `math` | `74/74 PASS` (`refused=0`) | 30 | 0 | 879/879 (`100.0%`) | 233/234 | 1045/1045 | `{'M_BLOOD_LAYOUT': 5}` | `dmat.slime`: `0 errors`, JIT **`74 passed; 0 failed`** (`12468.30 ms; compile 12047.76 ms, run 19.18 ms`); `tex.slime`: `0 errors`; `tex/layout/constructs.slime`: `130` check errors (see Open Items) |
| `jwt` | **refused** (`dependency 'crypto' is not a workspace member`) | 7 | 0 | 185/198 (`93.43%`) | 8/43 | 418/418 | `{'M_BLOOD_MULTI_FAILS': 8, 'M_BLOOD_UNSUPPORTED': 46}` | `encode.slime`: `0` `E0108` errors (fixed via `derive_json` for `f64`/`Option`/`Vec`), blocked by `crypto`, `std.crypto.Wipe`, `std.enc.base64` (`.UrlNoPad`), and `_BloodOptionalText`/error-union gaps |
| `kv` | **refused** (`dependency 'verify' is not a workspace member`) | 41 | 0 | 1029/1057 (`97.35%`) | 39/190 | 1831/1831 | `{'M_BLOOD_MULTI_FAILS': 2, 'M_BLOOD_RECORD': 2, 'M_BLOOD_UNSUPPORTED': 379}` | `backing.slime` (30,345 lines) checks to line `17487` (`verify.Spec.try_linearizable` parse error; 2 `error[` lines total) |
| `log` | **refused** (`unbound_name: std.log.OwnedField` at `with.blood:36:33`) | — | 0 | — | — | — | fails closed | `slime-port error: invalid input: file.blood:598 worker requires an active Tasks provider or a declared Tasks effect` |

### Key Implementation Changes

- **`jsonrpc` (`005fef30`):**
  - Added strict RFC 8259 depth-128 zero-alloc `_BloodJsonPull` (`view struct` with `stack: [u8; 128]`), `_BloodJsonKind`, `_BloodJsonSurrogate`, `_BloodJsonWriter`, `_BloodJsonValue`, split `Json`/`FromJson` traits, scalar codecs, and generic `_blood_json_{encode,decode,decode_bytes}_generic` (`crates/slime-port/src/blood/emit/json_pull.slime`).
  - Lowered `std.bytes.Bytes.new()` to `Vec.with_capacity(0usize)` (0 allocs), added zero-copy `_blood_bytes_into_text(take bytes: Vec<u8>)`, added zero-alloc `_blood_json_key_eq_raw` raw key matching, and added static literal table `_blood_static_str(id: u32) -> str` + `static_id: u32` in `_BloodText` (`owned_text.slime`).
  - Mapped `Vec<String>` to `Vec<_BloodText>` in `compact_text` mode with `_blood_vec_push_text` reserving 4 on cap 0; added recursive `derive_enum_eq` / `declare_struct_eq` / `eq_structs` / `eq_field_expr`; handled `Expr::Closure` in `infer_expr_error`, `propagates_visitor_failure`, `in_attempt` `_blood_replace_u8` swap, `Option<T>` cloning, `collect_reused_matches`, and AST-based `stmts_call_decode`.
- **`math` + `kv`/`log`/`jwt` (`8e99af0e`):**
  - `parse.rs`: `in_let_rhs` guard for `?? fail/return/continue/break`, `skip_item_tail` continuation for `layer` declarations (`kv`/`log` parse errors dropped to `0`), `mut`/`take`/`move` param-name guard (`take: u64`), `ensures { ... }` contract skipping, `move`/`take` in `parse_type`, `{ => ... }` / `{ move x: T => ... }` brace callbacks, `provide { ... }` with balanced `(...)` args, Cartesian expansion for tuple or-patterns, and `for`/`while`/`loop`/`if` match-arm bodies.
  - `emit/traits.rs` & `emit.rs`: fixed-point `resolve_layouts()` tracking `(size, align)` across nested structs and `[T; N]` (resolving all 13 concrete `math` structs without fake constants); `Item::Const` emits scalar `pub const` when value is not `Expr::StructLit`; `Stmt::Let` rewrites `"Ok"` to `"Some"` on `Option<...>` fallback; `"abs"` preserves owner type; `Stmt::Fail` strips `<...>` from error-union enum names; bitwise `&`/`|`/`^` prefers operand types; added `f32` `SIGN`/`PI`/`TAU`.
  - `emit/intrinsics.rs`: `std.simd.*` `min`, `reduce_min`, `reduce_max`; `std.f32`/`std.f64` `ceil`, `floor`, `fract` (`x - trunc(x)`), `black_box`, `acos`, `atan2`, overflow-safe `hypot`, and P0811R3 `lerp`.
  - `emit/attempts.rs`, `emit/json.rs`, `emit/text.rs`, `emit/mutations.rs`: `type_components` in `visitor_closure`; `declare_json_f64` + `json_codec_exprs` + `derive_json` for `f64`/`Option<T>`/`Vec<String>`/`Vec<_BloodText>` (0 `E0108` errors in `jwt/encode.slime`); `std.text.get_view`; `range_i64` mutating method scan.

## Exact Commands

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.slime-local/targets/helium-z02-blood"
export SLIME_BIN="$CARGO_TARGET_DIR/debug/slime"
export PORT="$CARGO_TARGET_DIR/debug/slime-port"
export BLOOD_BIN="$HOME/.blood/toolchains/v0.0.27/blood"
export BLOOD_PKG_ROOT="$PWD/.slime-local/targets/jan-port10/blood/pkg"

cargo test --locked --offline -p slime-port \
  --test z02_review_helium_port25_adversarial \
  --test z02_blood_parity \
  --test z02_w4c_multilang_parity
cargo test --locked --offline -p slime-port --test z02_linked_packages -- blood_
cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings

for p in jsonrpc jwt kv log math; do
  "$PORT" pkg blood "$BLOOD_PKG_ROOT/$p" -o "$CARGO_TARGET_DIR/ev_$p/pkg" --json >"$CARGO_TARGET_DIR/ev_$p/report.json"
done
"$SLIME_BIN" check "$CARGO_TARGET_DIR/ev_jsonrpc/pkg"
"$SLIME_BIN" test "$CARGO_TARGET_DIR/ev_jsonrpc/pkg" --backend jit --no-record --jobs 2
"$SLIME_BIN" check "$CARGO_TARGET_DIR/ev_math/pkg/src/dmat.slime"
"$SLIME_BIN" test "$CARGO_TARGET_DIR/ev_math/pkg/src/dmat.slime" --backend jit --no-record --jobs 2
(cd "$BLOOD_PKG_ROOT/jsonrpc" && BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1 "$BLOOD_BIN" test --offline)
(cd "$BLOOD_PKG_ROOT/math" && BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1 "$BLOOD_BIN" test --offline)
```

## Verification Summary

- `z02_blood_parity`: **1 passed; 0 failed** (`0.10s`)
- `z02_review_helium_port25_adversarial`: **6 passed; 0 failed** (`4.50s`)
- `z02_w4c_multilang_parity`: **4 passed; 0 failed** (`3.59s`, `#77` resolved)
- `z02_linked_packages -- blood_`: **131 passed; 0 failed** (`22 filtered out`, `1.87s`)
- `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings`: **0 warnings, 0 errors** (`0.19s`)
- `jsonrpc` JIT (`ev_jsonrpc/pkg`, 6,878 lines in `client.slime`): **`40 passed; 0 failed`** (`32136.90 ms; compile 30987.20 ms, run 53.57 ms`); Blood v0.0.27: `40 passed; 0 failed; 0 refused`.
- `math` JIT (`ev_math/pkg/src/dmat.slime`, 8,208 lines): **`74 passed; 0 failed`** (`12468.30 ms; compile 12047.76 ms, run 19.18 ms`); Blood v0.0.27: `74 passed; 0 failed; 0 refused`.
- `swarm.py verify --against origin/v0.1.0/integration`: PASS (`177 work orders, 45 gates, 28 inherited tickets`).

## Sizes & SHA-256

| Artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| `debug/slime-port` | 11,315,408 | `6e8af4b822a6c4d25ed8859feb632d78f6924b28022b19e544c6966489433849` |
| `ev_jsonrpc/pkg/src/client.slime` | 331,507 | `29b8b14a5c5850226e6dc2869ce117418902627de518fb6ea3d6e80c7bda2291` |
| `ev_math/pkg/src/dmat.slime` | 387,177 | `587bc97909f4959f5206b962bbd4534d007f6d32e3c13478e853def283676ad1` |
| `ev_jsonrpc/report.json` | — | `2a812f83a4640d0135f7e84b962a867be1af0c04534d0a19bb176df92b10f537` |
| `ev_jwt/report.json` | — | `e5ddeec3b00cad0e082f1233e2c397e6fa3e2d22356c3d70f40f05ecb08fd7f1` |
| `ev_kv/report.json` | — | `dc0252efd101cc2930406efefd279e2aadd1dbe4758253dc55048ac75d183a2f` |
| `ev_math/report.json` | — | `5138ec7d9d61c1a638250667aa04a9ac764e74d2223f92eed3f9254547e01255` |

Note on `Item::Const` change: switching `emit.rs` from `c.name.contains('.')` to `matches!(&c.value, Expr::StructLit { .. })` also changed `jsonrpc`'s `EMPTY_SPAN` to `fn EMPTY_SPAN() -> ByteSpan`; `ev_jsonrpc` was re-generated and re-verified `40/40 PASS` after that change. `ev_math/pkg/src/dmat.slime` is byte-identical across runs.

## Honest Open Items

- `jwt` (5,785 lines in `encode.slime`): Blood v0.0.27 refuses (`dependency 'crypto' is not a workspace member`). Slime port still hits missing external `crypto` (`std.crypto.Wipe`, `E0315: missing capability Crypto`), missing `std.enc.base64` (`.UrlNoPad`, 51 errors), `_BloodOptionalText` equality/conversion/trait-method gaps, `std.*` namespace lookups (106 `E0211`), error-union mismatches, and exclusivity errors on `val_scratch` / `tracker`.
- `kv` (30,345 lines in `backing.slime`): Blood v0.0.27 refuses (`dependency 'verify' is not a workspace member`). Slime port reaches `verify.Spec.try_linearizable` at line `17487` and still emits `379` `M_BLOOD_UNSUPPORTED`, `2` `M_BLOOD_MULTI_FAILS`, and `2` `M_BLOOD_RECORD` diagnostics (mostly `layer` handlers / external `verify`).
- `log`: Blood v0.0.27 refuses (`unbound_name: std.log.OwnedField` at `with.blood:36:33`). Slime port parses with 0 parse errors and fails closed honestly at `file.blood:598 worker requires an active Tasks provider or a declared Tasks effect`.
- `math/tex/layout/constructs.slime` (sub-package outside Blood v0.0.27's 74 tests): `130` check errors and `5` `M_BLOOD_LAYOUT` diagnostics at lines `11297-11302` (`Node`, `PlacedItem`, `StyleState`, `ParseError`, `FontError`).
- `slime test --backend native` is not supported by the current CLI (`expected vm|jit`).
- No `cdc18ee3` release binary size/speed comparison or Linux/Windows host runs were performed for this order branch.

## Round 2 Review Fixes (`#168`, `6835f99b`)

Fast-forwarded `origin/v0.1.0/review/helium-z02-blood` (`6835f99b`, `crates/slime-port/tests/z02_review_helium_blood20.rs` untouched) and resolved both bugs plus the bonus nit (`3 files changed, 11 insertions(+), 6 deletions(-)`):

1. `crates/slime-port/src/blood/emit/intrinsics.rs`: in `hypot`, return `+Inf` (`{ty}.from_bits({exponent})`) when `ax == inf || ay == inf` and `ax + ay` when `ax != ax || ay != ay` before `m = ax.max(ay)`, so `hypot(Inf, NaN) == Inf`, `hypot(NaN, Inf) == Inf`, and `hypot(NaN, 3.0) == NaN` match IEEE 754 / Blood v0.0.27.
2. `crates/slime-port/src/blood/emit.rs` (`eq_field_expr`) & `crates/slime-port/src/blood/emit/json.rs` (`derive_json`): extended `Vec<elem>` equality in `eq_field_expr` to handle `_BloodText` (`.as_str()`) and `_BloodOptionalText` (`.view()`), parenthesized `!({elem_cmp})` in `_blood_eq_rows_*` (`!` binds tighter than `==`), and routed `derive_json`'s `Vec<String>` / `Vec<_BloodText>` equality through `self.eq_field_expr`.
3. `crates/slime-port/src/blood/emit/json.rs`: checked `let _tok = _blood_json_lex(bytes, mut at); if _tok != .Null { return Err(_blood_bad(_ws, _tok)) }` explicitly when decoding `Option<T>` null tokens.

### Round 2 Verification (macOS ARM64, `rustc 1.100.1`, LLVM 23.1.8)

- `z02_review_helium_blood20`: **4 passed; 0 failed** (`0.12s`)
- `z02_review_helium_port25_adversarial`: **6 passed; 0 failed** (`5.23s`)
- `z02_blood_parity`: **1 passed; 0 failed** (`0.13s`)
- `z02_w4c_multilang_parity`: **4 passed; 0 failed** (`3.98s`)
- `z02_linked_packages -- blood_`: **131 passed; 0 failed** (`22 filtered out`, `1.16s`)
- `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings`: **0 warnings, 0 errors** (`4.30s`)
- `r2_jsonrpc/pkg` JIT: `0 errors`, **`40 passed; 0 failed`** (`32391.18 ms; compile 31258.78 ms, run 52.95 ms`)
- `r2_math/pkg/src/dmat.slime` JIT: `0 errors, 0 warnings`, **`74 passed; 0 failed`** (`12460.87 ms; compile 12121.01 ms, run 20.39 ms`)
- Artifacts: `debug/slime-port` (`11,316,064 B`, `2074a823969f6163135c2ce155a0c294f211c006d3381d6c08cb750e0e34f202`), `r2_jsonrpc/pkg/src/client.slime` (`331,509 B`, `bb55f4c6c24059b2dd232078bfe21f6ca11e23e8b6d039b587c1209b169f0d60`), `r2_math/pkg/src/dmat.slime` (`387,298 B`, `6ee53dedc72b18eab4ac046f28af52a10cfe2bfdd6936259c03a6a13d61493ac`).
