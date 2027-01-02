# Z02 TypeScript (`open20_ts`) — Wave 3 Evidence (`helium3-z02-ts`)

- **Branch:** `v0.1.0/fix/helium3-z02-ts`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Machine & tools:** macOS `27.3.1` (`26C91`), `arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Node `v26.15.1`, Python `3.15.3`, Git `2.56.1`
- **Target status:** **NOT met honestly (`55.94%` vs `>= 85.00%` target on 19-package `slime-port batch ts`; `48.48%` on 20-repo file-level scan prior to the last `Option<T>`/truthiness fix).** Zero diagnostics were suppressed, weakened, or removed. Every `.ts`/`.mts`/`.cts` file across all 20 pinned repositories (`3,415/3,415` non-`.tsx` files) now parses with **0 errors**.

## Summary Comparison

| Measurement | Packages | Files | Parse Errors | Non-`.tsx` Parse Errors | Prod Clean / Total (`%`) | Test Clean / Total |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Historical committed `open20_ts_summary.json` | 20 | 3,582 | 2,494 | — | 231 / 318 (72.64%) | 191 / 218 |
| Exact `1ced6694` `slime-port batch ts` (`ts_base.json`) | 19 | 3,060 | 908 | — | 162 / 313 (51.76%) | 2,738 / 3,496 |
| **Final `slime-port batch ts` (`open20_ts_summary.json`)** | **19** | **3,060** | **122** | **0** | **518 / 926 (55.94%)** | **4,627 / 8,105** |
| All-20 file-level scan (incl. `zod`, pre-`Option<T>`/`bool` fix) | 20 | 3,582 | 154 | 0 | 1,631 / 3,364 (48.48%) | — |

Log hashes (kept outside git in `.slime-local/cache/open20/`):
- `ts_base.json` SHA-256: `a0079dd5acde4e8d3e445800f4d1a2fee969ffd630f40652e96d388d638a092e`
- `ts_final.json` SHA-256: `0c6b508f73f8586874d22c121f9cdace8a335af1da381b6c2bcd563ed04dbd56`

Notes on `zod` and why `prod_fns_total` expanded by `2.96×`:
- `zod/packages/resolution/src/` contains `index.ts`, `index.mts`, and `index.cts`. `crates/slime-port/src/package.rs:94-105` (outside this task's file ownership; intentionally enforced by `normalization_collisions_fail_before_overwriting_output`) rejects extension-collision modules, so `slime-port batch ts` skips `zod` and writes 19 packages.
- Earlier summaries showed `72.64%` only because `2,494`/`908` parse errors hid two-thirds of the corpus (only `313`–`318` prod functions parsed). Fixing TypeScript parsing lifted parsed production functions from `313 -> 926` (`2.96×`) and clean production functions from `162 -> 518` (`3.20×`), while raising the honest clean ratio by `+4.18` percentage points.
- File-level `non_tsx` scan (`3,415` `.ts`/`.mts`/`.cts` files + `165` `.tsx` files excluding `.d.{ts,mts,cts}` = `3,580` files; `SourceLang::TypeScript.matches_source` counts `3,582`): `0` non-`.tsx` parse errors across all 20 pinned repos (`154/165` `.tsx` JSX files still fail to parse; `11` `.tsx` files parse).

## Per-Package Results (`1ced6694` `batch ts` -> Final `batch ts`)

| Package | Files | Parse Err (`base -> final`) | Prod Clean / Total (`base -> final`) | Final `%` | Test Clean / Total | Final `dirty_prod_by_diag` |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `clsx` | 1 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `kleur` | 0 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `dequal` | 0 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `mri` | 0 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `mitt` | 3 | 3 -> 0 | 0/0 -> 1/1 | 100.00% | 18/19 | `{}` |
| `ufo` | 21 | 7 -> 0 | 22/31 -> 52/69 | 75.36% | 13/14 | `M_TS_DYNAMIC:9, M_TS_FOR_IN:1, M_TS_OPTIONAL_CHAIN:1, M_TS_REGEX:6, M_TS_THROW:1, M_TS_TRY_CATCH:1` |
| `defu` | 8 | 5 -> 0 | 0/3 -> 0/3 | 0.00% | 17/23 | `M_TS_ANY:2, M_TS_DYNAMIC:2` |
| `escape_string_regexp` | 1 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `p_limit` | 1 | 1 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `camelcase` | 1 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `_sindresorhus_slugify` | 0 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `nanoid` | 2 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `ms` | 8 | 1 -> 0 | 7/7 -> 7/7 | 100.00% | 167/167 | `{}` |
| `fast_deep_equal` | 0 | 0 -> 0 | 0/0 -> 0/0 | 100.00% | 0/0 | `{}` |
| `_jridgewell_sourcemap_codec` | 6 | 3 -> 0 | 12/13 -> 18/20 | 90.00% | 1/1 | `M_TS_DYNAMIC:2` |
| `hono` | 415 | 190 -> 31 | 24/38 -> 150/254 | 59.06% | 565/2,300 | `M_TS_ANY:25, M_TS_ASYNC:39, M_TS_DYNAMIC:35, M_TS_FOR_IN:5, M_TS_OPTIONAL_CHAIN:17, M_TS_REGEX:16, M_TS_THROW:18, M_TS_TRY_CATCH:15` |
| `valibot` | 2,473 | 649 -> 85 | 95/217 -> 259/505 | 51.29% | 3,651/5,097 | `M_TS_ANY:98, M_TS_ASYNC:60, M_TS_DYNAMIC:131, M_TS_FALLTHROUGH:3, M_TS_FOR_IN:16, M_TS_OPTIONAL_CHAIN:55, M_TS_REGEX:13, M_TS_THROW:13, M_TS_TRY_CATCH:11` |
| `tinybench` | 86 | 26 -> 0 | 1/2 -> 24/47 | 51.06% | 138/308 | `M_TS_ANY:8, M_TS_ASYNC:6, M_TS_DYNAMIC:15, M_TS_OPTIONAL_CHAIN:3, M_TS_THROW:2, M_TS_TRY_CATCH:4` |
| `zustand` | 34 | 23 -> 6 | 1/2 -> 7/20 | 35.00% | 57/176 | `M_TS_ANY:2, M_TS_DYNAMIC:3, M_TS_OPTIONAL_CHAIN:7, M_TS_REGEX:1, M_TS_THROW:3, M_TS_TRY_CATCH:1` |
| `zod` *(skipped by `package.rs` collision)* | 522 | file-level: 32 `.tsx` err, 0 non-`.tsx` err | — | — | — | see `package.rs:94-105` |

Final `dirty_prod_by_diag` across 19 batch packages (`408` dirty prod functions out of `926`):
- `M_TS_DYNAMIC`: `197`
- `M_TS_ANY`: `135`
- `M_TS_ASYNC`: `105` (alone imposes an `821/926 = 88.66%` ceiling until structured async lowering exists)
- `M_TS_OPTIONAL_CHAIN`: `83`
- `M_TS_THROW`: `37`
- `M_TS_REGEX`: `36`
- `M_TS_TRY_CATCH`: `32`
- `M_TS_FOR_IN`: `22`
- `M_TS_FALLTHROUGH`: `3`

Final `diag_counts` (all files including tests/declarations):
`M_TS_ANY: 1041`, `M_TS_ASYNC: 6327`, `M_TS_DYNAMIC: 2846`, `M_TS_FALLTHROUGH: 58`, `M_TS_FOR_IN: 41`, `M_TS_IMPORT: 1799`, `M_TS_OPTIONAL_CHAIN: 715`, `M_TS_REGEX: 574`, `M_TS_SIGNATURE: 3`, `M_TS_SUITE: 3597`, `M_TS_THROW: 382`, `M_TS_TRY_CATCH: 226`.

## What Was Fixed (`crates/slime-port/src/ts/`)

- **`lex.rs` & `parse.rs` (`2,494` / `908` -> `0` non-`.tsx` parse errors across all 20 repos):**
  - Regex literals inside template `${...}` expressions; `closing_angles` for `>>`/`>>>` in generics, type params/args, generic calls, arrows, and `extends`.
  - `collect_type_text_opts` fixes: ASI newline stopping, `in_expr_as` expression terminators, `starts_fn_type` for `for_arrow_ret` (fixing `(string | undefined)[] =>` in `hono/src/helper/css/common.ts` and `tinybench/test/utils-assert.test.ts`), and stopping before a function body `{` when `allow_top_brace && !prev_continues && !out.is_empty()` (fixing `valibot/codemod/.../helpers.ts:12`, `valibot/website/worker/mcp.ts:193`, and `zod/packages/zod/src/v3/types.ts:3258`, recovering 21 previously swallowed production functions).
  - `export * from "..."` preserved for barrel propagation; `export =`, `export default <expr>`, `export type *`, local `type`/`interface`/`enum`/`const enum`/`class`/nested `function`, labeled statements, `class` expressions, `static { ... }`, `declare`/`accessor`, numeric/string/keyword members, interface call/construct/optional index signatures, `new.target`, `||=`/`&&=`/`**=`, comma sequences, tagged templates, array holes, object spread/accessors, optional `?.(`/`?.[`, and rest array destructuring.
  - Untyped class field initializer inference (`infer_ts_init_type`).
- **`link.rs` (cross-file shapes & per-function checked mode):**
  - Replaced file-wide `plan.checked` with per-function `plan.checked_fns` + transitive callee closure (keeping checked overload dispatchers such as `ms`, `label`, `measure`, `scope` in `TsValue` mode without forcing unrelated typed functions into checked mode).
  - Exported cross-file `ExportedShapes` (`struct_shapes`, `struct_type_params`, `union_defs`, `type_aliases`, `fn_ret_types`) with 4-pass barrel propagation (including `index` aliases) and transitive closure over referenced return/alias types (e.g., importing `parseURL` brings `ParsedURL` shape).
  - Avoided double `Option<Option<T>>` on optional interface fields.
- **`emit.rs` & `emit/lower.rs` (sound lowerings & live runtime bug fixes):**
  - `Record<K, V>` -> `Map<K, V>`, `Readonly`/`Partial`/`Required`/`NonNullable` unwrapping, balanced paren handling in `map_ts_type` for `((a: T) => U) | undefined` -> `Option<fn(T) -> U>`, `Omit`/`Pick`/single-object type alias extraction into `struct_shapes`, and `type_alias_map` resolution for `Map`/`Vec`/`Set` aliases.
  - Sound `unknown` lifting for wrapped generic `unknown` (excluding `any` and `Promise<unknown>`) and bare `unknown` params without dynamic ops; explicit `any`, `as any`, `as unknown`, and `Promise<unknown>` stay flagged `M_TS_ANY`.
  - Synchronous non-`async` non-arrow `throw new {Error,TypeError,RangeError,URIError,SyntaxError}(...)` **and** `throw Error(...)` (including class methods/getters and transitive direct callers) -> `Result<T, String>` with `?` propagation.
  - Synchronous non-`async` non-arrow direct `try { ... } catch (e) { ... } [finally { ... }]` (only when `throws_n > 0`, all throws are `Error`, no throws inside inner loop, no `continue`/`return` inside `try`) -> `Option<String>` loop/break + `defer`.
  - Nested `Option<T>` optional chaining (`?.`, `?.[]`, `?.()`, `?.method()`, including `Vec.push`/`pop`) with `Option<Option<U>>` flattening; `emit_constructor` now honors `p.optional`; struct literals and struct spreads wrap `Option<T>` fields via `render_call_arg`.
  - `for..in` on `Map`, `Vec`, and known structs; `Object.{keys,values,entries,is}`, `Array.isArray`, `Number.{isNaN,isFinite,isInteger}`, string `slice` (negative indices, fixed `.trunc_i32().to_usize()` on `f64`), `charCodeAt`, `replaceAll`, `repeat`; static `typeof`, `Map` `delete`/index read/write, multi-spread `struct` (incl. `Option<S>` base) and `Map`, comma sequence, `str` truthiness (`!s`, `s || "/"`, `s && cond`), and `bool`/`String` return promotion (`returns_bool_expr`, `returns_template` for `+` concat).
  - Template interpolation quote/brace safety (`let _ts_ti_N = ...` when rendered expression contains `"` or `{`).

## Commands & Verification Results

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$(pwd)/.slime-local/targets/helium3-z02-ts"
export SLIME_BIN="<path-to-release-slime>"
export OPEN20_TS_DIR="$(pwd)/.slime-local/cache/open20/ts"

cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings
cargo build --locked --offline -p slime-port
"$CARGO_TARGET_DIR/debug/slime-port" batch ts .slime-local/cache/open20/ts_dirs.txt -o .slime-local/cache/open20/ts_out_final --json > .slime-local/cache/open20/ts_final.json
cargo test --locked --offline -p slime-port \
  --test z02_helium3_ts_open20 \
  --test z02_corpus20_parity \
  --test z02_c_go_ts_parity \
  --test z02_helium_cgo_ts_parity \
  --test z02_helium2_cgo_ts_parity \
  --test z02_review_delta_cgo_ts_adversarial \
  --test z02_review_helium_cgo_ts \
  --test z02_failing_controls
cargo test --locked --offline -p slime-port --test z02_linked_packages -- --skip blood_
```

Results (all PASS, `69/69` tests, `0` Clippy warnings/errors):
- `cargo clippy --locked --offline -p slime-port --all-targets -- -D warnings`: `Finished` (0w/0e)
- `z02_c_go_ts_parity`: `3/3 ok` (`2.10s`)
- `z02_corpus20_parity`: `3/3 ok` (`174.73s`, C/Go/TS across VM/JIT/Native/Wasm32)
- `z02_failing_controls`: `6/6 ok` (`0.20s`)
- `z02_helium2_cgo_ts_parity`: `5/5 ok` (`19.49s`)
- `z02_helium3_ts_open20`: `4/4 ok` (`84.15s`):
  - `helium3_ts_negative_controls_stay_honest` (12 negative controls stay honestly flagged)
  - `helium3_ts_new_lowerings_match_node_3engines` (live `node` vs Slime VM, JIT, Native byte-for-byte parity)
  - `helium3_ts_real_open20_ufo_matches_node_3engines` (6 unedited translated real functions from `unjs/ufo/src/utils.ts`: `isRelative`, `hasLeadingSlash`, `withoutLeadingSlash`, `withLeadingSlash`, `isEmptyURL`, `isNonEmptyURL` matched live `node` byte-for-byte on VM, JIT, and Native)
  - `open20_ts_packages_parse_and_profile` (verifies `mitt`, `ms`, `sourcemap-codec`, `ufo`, `tinybench` minimums and `0` non-`.tsx` parse errors across all 20 pinned repos)
- `z02_helium_cgo_ts_parity`: `6/6 ok` (`9.84s`)
- `z02_review_delta_cgo_ts_adversarial`: `12/12 ok` (`8.17s`)
- `z02_review_helium_cgo_ts`: `8/8 ok` (`15.88s`)
- `z02_linked_packages -- --skip blood_`: `22/22 ok` (`24.36s`)

## Open Honest Gaps

- **`85.00%` target not reached (`55.94%` on 19-pkg `batch ts`).** Remaining dirty production functions reflect genuinely unlowered constructs that remain honestly flagged:
  - `M_TS_ASYNC` (`105` prod fns): async functions/arrows and `await` require structured Slime tasks (`88.66%` ceiling until lowered).
  - `M_TS_DYNAMIC` (`197` prod fns): untyped object spreads (`defu`, `Object.entries` over unknown shapes, `parseQuery` generic default `T extends ParsedQuery = ParsedQuery`), untyped destructuring, `delete` on non-`Map`, runtime `typeof` on unions/unknowns.
  - `M_TS_ANY` (`135` prod fns): explicit `any`, `as any`/`as unknown` casts, `Promise<unknown>`, and dynamic schema bags in `valibot`/`hono`/`defu`.
  - `M_TS_OPTIONAL_CHAIN` (`83` prod fns): optional access on untyped/`any` receivers or unmodeled object-literal method bags (`valibot` `'~run'`).
  - `M_TS_THROW` (`37` prod fns) & `M_TS_TRY_CATCH` (`32` prod fns): non-`Error` throws, custom error subclasses, external throwing stdlib calls (`decodeURIComponent`, `new URL`, `Number`), loops with throws, and early returns inside `try`.
  - `M_TS_REGEX` (`36` prod fns): regex literals remain flagged (also required by `z02_helium_cgo_ts_parity` `/abc/.test(s)` and `z02_failing_controls` `/abc/g`).
  - `M_TS_FOR_IN` (`22` prod fns): dynamic `for..in` over untyped objects.
  - `M_TS_FALLTHROUGH` (`3` prod fns): switch fallthrough with conditional `break`.
- **`.tsx` JSX parsing:** `154/165` `.tsx` files across `hono`, `valibot`, `zod`, `zustand` still fail to parse (no JSX syntax lowering yet).
- **`zod` extension collision:** `crates/slime-port/src/package.rs:94-105` rejects `packages/resolution/src/index.{ts,mts,cts}`; left unchanged (outside file ownership and covered by collision negative control).
- **Whole-package `slime check` (`slime_check_ok: 0`):** Not yet passing across the 19 translated open-source packages (e.g., `sourcemap-codec` still needs `new Uint8Array(n)` zero-filled `Vec<u8>` lowering and avoiding `self.pos += 1.0` inside index expressions; `ufo` uses regex globals and `Object.fromEntries`).
