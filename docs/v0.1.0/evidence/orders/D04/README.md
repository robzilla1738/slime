# D04 · Text done right in every language

Evidence for roadmap order **D04** (`docs/v0.1.0/work/D04.md`), scorecard rows **A01**, **A04**, and **A38**.

## Revision & Scope

- **Branch:** `v0.1.0/work/D04-text-done-right-in-every-language`
- **Initial base:** `d6a732feec3b6350dcb020aaf700aa536b2e006e` (`origin/v0.1.0/integration`, post-`L10`)
- **Proof-first commit:** `9a108f12670b56e71206b68523f1d4b85e906dd7`
- **Implementation commit:** `29b72096`
- **Merged `opt-stdlib-dedup` (`e7788147`):** `4cf400aed9bafbb6e1dfba03b78f8905a4520217` (paired Linux `ci_perf_guard.py`, `clippy`, `slime-stdlib`, `d04_*`, `l10_*`, and macOS ARM64 test runs)
- **Merged `origin/v0.1.0/integration` (`3e1939cf`, incl. `G03` + `C01`):** `32bfde11` (final commit adds this evidence file)
- **Claimed writes:** `std/text/`, `std/utf8.slime` (plus new tests under `crates/slime-cli/tests/` and `docs/v0.1.0/evidence/orders/D04/README.md`).
- **Untouched:** `tools/ci_perf_baseline.json`, `crates/slime-stdlib/build.rs`, `crates/slime-stdlib/src/lib.rs`, `std/str.slime`, and all files owned by active orders.

### Files changed vs `origin/v0.1.0/integration`

- `std/utf8.slime` (50,364 B -> 53,964 B, +3,600 B source; net `-34` lines across `std/utf8.slime` vs base hand-curated predicates): replaced incomplete linear `is_gcb_*` predicates with generated compact URL-safe Base64 binary-search tables inside `// BEGIN GENERATED UAX29_17` ... `// END GENERATED UAX29_17`, added full **GB9c** (`gb9c_state` in `GraphemeSegmenter`, using exact Unicode 17.0.0 identity `InCB=Extend == (GCB=Extend - {U+200C} - InCB=Linker) ∪ {U+200D}`), and fixed non-Hangul `L`/`V`/`T` exclusion (keeping Kirat Rai `U+16D63` and `U+16D67..=U+16D6A` as `V`). Preserves `@no_alloc` and `Freestanding`.
- `std/text/` (standalone pure-Slime package, edition `"2026"`, **not** embedded by `crates/slime-stdlib/build.rs` so zero bytes are added to the compiler or programs that do not import it):
  - `slime.toml`, `README.md`, `gen_unicode.py` (deterministic generator asserting Unicode 17.0.0 invariants and embedding SHA-256 input checksums)
  - `src/lib.slime`, `src/decode.slime`
  - `src/grapheme.slime` (UAX #29 GB1–GB13 built on `std.utf8.GraphemeSegmenter`)
  - `src/case.slime` (full Unicode 17.0.0 lower/upper/title/casefold/`eq_ignore_case`; `Root`, `Turkish`, `Lithuanian`, `Dutch`)
  - `src/norm.slime` (iterative `NFD`, `NFC`, `NFKD`, `NFKC`, `is_*`, `combining_class`, `compose_pair`, Hangul algorithmic)
  - `src/collation.slime` (UTS #10 DUCET 17.0.0, `NonIgnorable` & `Shifted`, strengths `Primary`..`Identical`, backward secondary, greedy left-to-right S2.1.1 non-contiguous contractions, implicit weights for CJK/Tangut/Tangut Supplement/Nushu/Khitan/Unassigned/noncharacters, NFC normalization before locale tailorings for `Root`, `GermanPhonebook`, `FrenchCanadian`, `Spanish`, `Swedish`/`fi`, `Danish`/`no`/`nb`/`nn`, `Turkish`/`az`, `Polish`, `Czech`, bottom-up `O(n log n)` merge sort)
  - `src/width.slime` (UAX #11 East Asian Width + grapheme display width, `Narrow`/`Wide` ambiguous mode, ZWJ emoji, flags, keycaps, VS15/VS16, skin tones)
  - `src/linebreak.slime` (UAX #14 LB1–LB31 incl. `HH`, LB15a–d, LB19/LB19a, LB20a, LB21a, LB28a Aksara, `skip_cm_back`/`prev_base`, `wrap_lines*`)
  - `src/pad.slime` (grapheme- and display-width-aware padding and truncation)
  - `src/regex.slime` (zero-recursion iterative parser/compiler + Briggs-Torczon sparse-set Thompson NFA / Pike VM, KMP linear-time literal fast-path, `RegexLimits` default 1 MiB / 65,536 states / depth 512 / 32 captures / 4,096 repeat expansion, `\p{...}`/`\P{...}`, `(?i)`/`(?m)`/`(?s)`, `\X` in-place deferred threads preserving leftmost-first alternation priority, `\uXXXX` and `\u{...}` escapes)
  - Split per-feature Base64 `.rodata` tables: `data_width.slime` (7,816 B), `data_case.slime` (17,998 B), `data_linebreak.slime` (19,904 B), `data_props.slime` (23,680 B), `data_norm.slime` (71,505 B), `data_ducet.slime` (199,169 B)
- `crates/slime-cli/tests/d04_proof_first.rs`: proof-first control + Unicode 17.0.0 UAX #29 & `std/text` package existence tests (uses `assert` so failures exit non-zero).
- `crates/slime-cli/tests/d04_text_suite.rs`: VM, JIT, and native parity across all 8 `std/text` modules + `std.utf8`, regex `\X` alternation priority (`(e|\X)` vs `(\X|e)`), `\uXXXX`, lazy data loading (`libcase_only.o < 65,536 B`), and `hello.wasm == 93 B`.

## Environments & Tool Versions

- **macOS ARM64:** `Darwin BGM-D9NM7V4QQX 27.3.0 arm64` (`Apple M5 Max`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `Python 3.15.3` (`unicodedata 17.0.0`).
- **Linux x86-64 (disposable `boat.dev` sandbox `bx_ayrmg3av` from `slime-v010-base`, deleted after run):** `Linux 7.0.0-44-generic x86_64` (`AMD EPYC`, 8 vCPU, 16 GB RAM), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`, `Ubuntu clang version 23.1.8`, `Python 3.12.3`.

## Official Unicode 17.0.0 Input Checksums

```text
CaseFolding.txt               ff8d8fefbf123574205085d6714c36149eb946d717a0c585c27f0f4ef58c4183
CollationTest.zip             9ba92cb7627c2d09ba537dc2035d006f44f0cafb4e2198f147897fdd9d71bb10
CompositionExclusions.txt     2f239196ef3b5b61db5cc476e9bd80f534d15aa1b74e1be1dea5d042a344c85f
DerivedCoreProperties.txt     24c7fed1195c482faaefd5c1e7eb821c5ee1fb6de07ecdbaa64b56a99da22c08
DerivedNormalizationProps.txt 71fd6a206a2c0cdd41feb6b7f656aa31091db45e9cedc926985d718397f9e488
EastAsianWidth.txt            ea7ce50f3444a050333448dffef1cadd9325af55cbb764b4a2280faf52170a33
GraphemeBreakProperty.txt     d6b51d1d2ae5c33b451b7ed994b48f1f4dc62b2272a5831e7fd418514a6bae89
GraphemeBreakTest.txt         e2d134d2c52919bace503ebb6a551c1855fe1a1faec18478c78fff254a1793ec
LineBreak.txt                 e6a18fa91f8f6a6f8e534b1d3f128c21ada45bfe152eb6b1bcc5e15fd8ac92e6
LineBreakTest.txt             e69884e0dde6a8724873f885d68c52dc14518abf9ae4ca9e2283b8773db3b752
NormalizationTest.txt         5019ffd530751a741900c849c0e010332f142a3612234639bd200b82138a87db
PropList.txt                  130dcddcaadaf071008bdfce1e7743e04fdfbc910886f017d9f9ac931d8c64dd
Scripts.txt                   9f5e50d3abaee7d6ce09480f325c706f485ae3240912527e651954d2d6b035bf
SpecialCasing.txt             efc25faf19de21b92c1194c111c932e03d2a5eaf18194e33f1156e96de4c9588
UnicodeData.txt               2e1efc1dcb59c575eedf5ccae60f95229f706ee6d031835247d843c11d96470c
allkeys.txt                   2503d09367c2639a4fb8fd55e81aaacb0d9fb4ea26600333329bd12456b99ecd
emoji-data.txt                2cb2bb9455cda83e8481541ecf5b6dfda66a3bb89efa3fa7c5297eccf607b72b
```

Regenerate deterministically:

```sh
python3 std/text/gen_unicode.py --ucd-dir /path/to/ucd17 --update-utf8
```

## Proof-First Baseline (Base `d6a732fe`)

Before modifying `std/utf8.slime` or adding `std/text/`, running against the base compiler built from `d6a732fe`:

- **Passing control:** `proof_ctrl.slime` (`text_metrics_slice` on `"e\u{0301}🇺🇸👨‍👩‍👧‍👦\r\n"`) returned `0`.
- **Failing proof:** `proof_gap.slime` returned `11` (failed on `U+2701 U+200D U+2701`). Across official Unicode 17.0.0 data on base `d6a732fe`:
  - `GraphemeBreakTest.txt`: **17/766** failed (16 GB9c Indic conjunct sequences + `U+2701` misclassified as `Extended_Pictographic`).
  - `GraphemeBreakProperty.txt` / `emoji-data.txt`: **5,640** GCB scalar mismatches and **2,205** `Extended_Pictographic` mismatches across all `1,112,064` Unicode scalar values.
  - `std/text/` package did not exist.

## Unicode 17.0.0 Conformance & Regex Scaling (Compiled Native `probe.so`, macOS ARM64)

Built via `slime build` (`--lib --release --target native`) and linked as a shared library against the final `std/text` and `std/utf8.slime` implementation (after fixing bounded-repeat `clone_frag_into`, `\uXXXX`, and `\X` alternation priority):

```sh
target/release/slime check std/text
target/release/slime build "$SCRATCH/d04_probe" --lib --release --target native --out "$SCRATCH/out"
cc -shared -Wl,-undefined,dynamic_lookup -o "$SCRATCH/out/probe.so" "$SCRATCH/out/"*.o
python3 "$SCRATCH/run_conformance.py"
```

Observed results (`OVERALL: ALL PASSED`):

| Suite | Result | Time |
| --- | --- | --- |
| `smoke_misc` | PASS (`ret=1`) | — |
| `GraphemeBreakTest.txt` (Unicode 17.0.0) | **766/766** passed, 0 failed | 3.7 ms |
| `NormalizationTest.txt` (Unicode 17.0.0, x20 invariants) | **20,034/20,034** passed, 0 failed | 693.6 ms |
| `LineBreakTest.txt` (Unicode 17.0.0) | **19,338/19,338** passed, 0 failed | 41.2 ms |
| Case (all `1,112,064` scalars x 3 + 26 contextual) | **0** scalar failures, **0** contextual failures (`3,336,218/3,336,218`) | 4,706.0 ms |
| Width cases (combining, CJK, flags, ZWJ, VS15/VS16, keycaps, skin tones, ambiguous) | **15/15** passed | — |
| `CollationTest_NON_IGNORABLE_SHORT.txt` (Unicode 17.0.0) | **208,039/208,039** pairs ordered, 0 failed | 644.9 ms |
| `CollationTest_SHIFTED_SHORT.txt` (Unicode 17.0.0) | **229,829/229,829** pairs ordered, 0 failed | 649.0 ms |

### Regex Linearity & Crafted Pattern Verification

`(a+)+b` against `N` copies of `'a'` (no match, compiled `probe.so`):

| Input length (`n`) | Result | Elapsed | Rate (`ns/B`) |
| --- | --- | --- | --- |
| 1,024 B | no match (`0`) | 0.27 ms | 266.2 ns/B |
| 4,096 B | no match (`0`) | 0.93 ms | 226.2 ns/B |
| 16,384 B | no match (`0`) | 3.69 ms | 225.3 ns/B |
| 65,536 B | no match (`0`) | 13.26 ms | 202.4 ns/B |
| 262,144 B | no match (`0`) | 56.56 ms | 215.7 ns/B |
| 1,048,576 B | no match (`0`) | 213.66 ms | 203.8 ns/B |

Additional crafted pattern checks (same `probe.so`):

- 1,000,000 B literal pattern (`'x' * 1_000_000` in `'y' * 5000 + lit + 'z'`): `(5000, 1005000)` in `3.35 ms` (KMP fast-path).
- 1,048,577 B literal pattern (`> 1 MiB`): rejected cleanly (`ERR 2`, `PatternTooLarge`) in `0.02 ms`.
- `a{1000}{1000}` and `a{50000}`: rejected cleanly (`ERR 2`, `PatternTooComplex`) in `0.02 ms`.
- 50 KB alternation (25,001 branches): rejected cleanly (`ERR 2`, `PatternTooComplex`) in `81.90 ms`.
- 600-deep nested parens: rejected cleanly (`ERR 2`, `NestingTooDeep`) in `0.08 ms`.
- 1 MB class (`'[' + 'a'*1_000_000 + ']'`): matched `(1, 2)` in `4.56 ms`.
- 200 KB `(?i)` literal (`'a'*200_000 + 'b'`): no match in `0.83 ms`.
- Adversarial ReDoS families (pre-`\X`-priority tweak, same NFA loop): `(a+)+b` @ 256 KB (`41.33 ms`), `(a|aa)+b` @ 256 KB (`67.26 ms`), `(a|a?)+b` @ 64 KB (`14.85 ms`).
- `\X` alternation priority & `\uXXXX` escapes (14/14 OK): `(e|\X)` on `"e\u{0301}"` -> `(0, 1)`, `(\X|e)` -> `(0, 3)`, `(e\u0301|a)` -> `(0, 3)`, `\u0301` -> `(1, 3)`, `\u03` -> `ERR`, `\ud800` -> `ERR`.
- Full bounded-repeat & group checks: `(a|b){3}` on `"aba"` -> `(0, 3)`, `(a|b){4}` on `"xxabbayy"` -> `(2, 6)`, `(a|b){2,4}` on `"xxabbayy"` -> `(2, 6)`, `(?:a|bc){3}` on `"abcabca"` -> `(0, 4)`.

## Lazy Data Loading & Zero-Byte Hello Proof (A38)

Importing only `text.case` links zero bytes from `data_ducet`, `data_norm`, `data_linebreak`, `data_props`, or `data_width` (`nm` clean on both Linux ELF and macOS Mach-O):

```sh
slime build "$LAZY_PKG" --lib --release --target native --out "$OUT_NATIVE"
slime build "$LAZY_PKG" --lib --release --target web --out "$OUT_WEB"
nm "$OUT_NATIVE/libcase_only.o" | grep -iE "ducet|data_norm|data_linebreak|data_props|data_width"
```

| Artifact | Platform | Raw size | Notes |
| --- | --- | --- | --- |
| `hello` (ELF, `--opt size`) | Linux x86-64 (`4cf400ae` vs `e7788147`) | **4,816 B** | **`+0 B`** (A38 cap `<= 14,504 B`) |
| `hello` (Mach-O, `--opt size`) | macOS ARM64 (`4cf400ae`) | **33,528 B** | **`+0 B`** vs B01 baseline (`92 B` code) |
| `hello.wasm` (`--lib --release --target web`) | Linux x86-64 & macOS ARM64 | **93 B** | **`+0 B`** (`100 B` gzip, `11 B` code; A38 cap `<= 181 B`) |
| `libcase_only.o` (ELF) | Linux x86-64 (`4cf400ae`) | **17,616 B** | `7,148 B` code, `5,957 B` `.rodata`; `nm` clean |
| `libcase_only.o` (Mach-O) | macOS ARM64 (`29b72096`) | **17,968 B** | `nm` clean (vs full `libd04_probe.o`: **544,768 B**) |
| `case_only.wasm` (`--lib --release --target web`) | Linux x86-64 & macOS ARM64 | **26,811 B** | `7,104 B` Linux `gzip -9` / `7,174 B` macOS `gzip -9` / `7,231 B` Slime gzip |

## Paired Equal-Length-Path `ci_perf_guard.py` (Linux x86-64, `e7788147` vs `4cf400ae`)

Measured on `bx_ayrmg3av` using equal-length 20-char paths (`/home/user/work/base` vs `/home/user/work/cand`):

```sh
python3 /home/user/work/base/tools/ci_perf_guard.py --slime /home/user/work/base/target/release/slime --out /tmp/base.json
python3 /home/user/work/cand/tools/ci_perf_guard.py --slime /home/user/work/cand/target/release/slime --out /tmp/cand.json
```

| Metric | Base (`e7788147`) | Candidate (`4cf400ae`) | Delta |
| --- | --- | --- | --- |
| `compiler_bytes` | 41,380,784 B | 41,384,368 B | **+3,584 B (+0.0087%)** |
| `hello.binary_bytes` | 4,816 B | 4,816 B | **+0 B (+0.000%)** |
| `hello.cache_bytes` | 0 B | 0 B | **+0 B (+0.000%)** |
| `hello.release_build_ms` | 250.70 ms | 140.02 ms | -110.68 ms (-44.148%) |
| `dispatch.binary_bytes` | 117,904 B | 117,904 B | **+0 B (+0.000%)** |
| `dispatch.cache_bytes` | 35,737 B | 35,737 B | **+0 B (+0.000%)** |
| `dispatch.release_build_ms` | 2,281.63 ms | 2,116.81 ms | -164.82 ms (-7.224%) |
| `shop.binary_bytes` | 155,104 B | 155,104 B | **+0 B (+0.000%)** |
| `shop.cache_bytes` | 54,920 B | 54,918 B | **-2 B (-0.004%)** |
| `shop.release_build_ms` | 1,613.33 ms | 1,259.38 ms | -353.95 ms (-21.939%) |
| `order_service.binary_bytes` | 311,272 B | 311,272 B | **+0 B (+0.000%)** |
| `order_service.cache_bytes` | 190,097 B | 190,097 B | **+0 B (+0.000%)** |
| `order_service.release_build_ms` | 3,969.89 ms | 3,069.80 ms | -900.09 ms (-22.673%) |

Single-run `check_ms` deltas on `ci_perf_guard.py` showed virtualized host noise (`hello 1.91 -> 2.16 ms`, `dispatch 18.86 -> 19.70 ms`, `shop 26.99 -> 21.13 ms`, `order_service 56.95 -> 29.91 ms`). Follow-up 25-round alternating interleaved `check_ms`:

| Target | Median (base -> cand) | Min (base -> cand) |
| --- | --- | --- |
| `hello` (imports no `std` modules) | 1.85 -> 1.90 ms (+2.82%) | 1.42 -> 1.56 ms (+9.79%) |
| `dispatch` | 20.31 -> 20.49 ms (+0.90%) | 18.18 -> 18.77 ms (+3.20%) |
| `shop` | 26.44 -> 25.87 ms (-2.13%) | 19.67 -> 22.40 ms (+13.88%) |
| `order_service` | 45.93 -> 47.80 ms (+4.07%) | 31.96 -> 30.60 ms (-4.27%) |

Note: `hello` (`pub fn main() -> i32 { 0 }`) does not import `std.utf8` or `std/text`, so the 0.05 ms difference reflects virtualized host / process-spawn jitter (also visible in `shop` median -2.13% vs min +13.88% and `order_service` median +4.07% vs min -4.27%). macOS ARM64 compiler binary on `4cf400ae` is `31,924,440 B` (vs `32,365,064 B` on pre-dedup base `d6a732fe`).

## Verification Matrix

### Linux x86-64 (`4cf400ae`, `boat.dev` `bx_ayrmg3av` — deleted after completion)

```sh
target/release/slime check std/text
target/release/slime test std/utf8.slime
cargo test --locked --release -p slime-cli --test d04_proof_first --test d04_text_suite --test l10_review_adversarial --test l10_streaming_codecs
cargo test --locked --release -p slime-stdlib
SLIME_BIN=target/release/slime SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
```

- `slime check std/text`: `ok: package text (1 package(s) checked, 0 errors)`
- `slime test std/utf8.slime`: **9/9** passed (`157.03 ms`)
- `d04_proof_first`: **3/3** passed (`0.02 s`)
- `d04_text_suite`: **2/2** passed (`5.79 s`; VM/JIT/native parity, lazy loading, `hello.wasm == 93 B`)
- `l10_review_adversarial`: **3/3** passed (`0.48 s`)
- `l10_streaming_codecs`: **7/8** passed (`independent_python_decoders_match_zip_tar_arrow_parquet_and_compress` failed solely with `ModuleNotFoundError: No module named 'pyarrow'` on `slime-v010-base`; passed 8/8 on macOS below)
- `slime-stdlib`: **21/21** passed (`module_editions` 2/2, `source_no_tests` 2/2, `std_prune_review_scanner` 2/2, `stdlib_check` 5/5, `stdlib_dedup_review` 3/3, `v05_stdlib` 3/3, `verify_release_and_replay` 4/4)
- `check_docs_codeblocks.sh`: **95/95** OK (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**

### macOS ARM64 (`4cf400ae`, plus post-`3e1939cf` merge checks on `HEAD`)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked --release -p slime-stdlib
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked --release -p slime-cli --test d04_proof_first --test d04_text_suite --test l10_streaming_codecs --test l10_review_adversarial
target/release/slime test std/utf8.slime
target/release/slime check std/text
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration...HEAD
```

- `slime-stdlib`: **21/21** passed (`module_editions` 2/2, `source_no_tests` 2/2, `std_prune_review_scanner` 2/2, `stdlib_check` 5/5, `stdlib_dedup_review` 3/3, `v05_stdlib` 3/3, `verify_release_and_replay` 4/4)
- `d04_proof_first`: **3/3** passed (`5.72 s`)
- `d04_text_suite`: **2/2** passed (`3.87 s`)
- `l10_review_adversarial`: **3/3** passed (`0.40 s`)
- `l10_streaming_codecs`: **8/8** passed (`5.22 s`, including `pyarrow`)
- `slime test std/utf8.slime`: **9/9** passed (`117.67 ms`)
- `slime check std/text`: `ok: package text (1 package(s) checked, 0 errors)`
- `swarm.py verify --against origin/v0.1.0/integration`: clean
- `git diff --check origin/v0.1.0/integration...HEAD`: clean

## Honest Disclosures & Remaining Risks

- **`std/str.slime` remains ASCII-only:** `String.to_lowercase` / `String.to_uppercase` only transform ASCII bytes `< 128` (`std/str.slime:54-90`). `std/str.slime` is outside D04's claimed writes and was intentionally left untouched; callers needing full Unicode case mapping use `text.case`.
- **Regex worst-case complexity for very large non-literal patterns:** The Thompson NFA / Pike VM guarantees `O(m * n)` matching time (strictly linear in input length `n` for any fixed pattern `m`, zero backtracking, zero recursion) and rejects patterns exceeding `RegexLimits` (`max_pattern_bytes = 1 MiB`, `max_states = 65,536`, `max_depth = 512`, `max_repeat_expansion = 4,096`). A pattern with tens of thousands of simultaneously active states (e.g., `"x" * 20_000 + ".z"` on `"y"*100 + "x"*20_000 + "qz"`) ran in `9.69 s` on macOS ARM64 (`O(m * n)` state simulation with `Vec<usize>` capture copies per active thread). Pure literal patterns use a KMP `O(n + m)` fast-path (`2.92 ms` at 1 MB).
- **`pyarrow` absent on `slime-v010-base`:** `l10_streaming_codecs::independent_python_decoders_match_zip_tar_arrow_parquet_and_compress` fails on Linux sandbox due to missing `pyarrow` Python package (passes 8/8 on macOS).
- **Quiet-host `check_ms` rerun:** The shared `boat.dev` VM exhibited ±4–14% spawn/scheduling jitter across 25 interleaved rounds (including on `hello`, which imports no `std` modules). Binary sizes (`+0 B` across all 4 targets, `+3,584 B` / `+0.0087%` compiler) are deterministic.
- **Unrun platforms:** Windows and Linux ARM64 were not executed for D04; pure Slime and generated Base64 `.rodata` tables are platform-independent.
- **Broader scorecard campaigns:** Full `A01`, `A04` (142 inherited operations + 40 sealed tasks), and final `A38` release gates remain owned by their dedicated integration campaigns.

## Round 2 Fixes (Addressing Blind Review `#603`)

All 8 Round 1 defects and both `wrap_lines` edge items were fixed at root cause in `std/text/` (zero changes to `std/utf8.slime`, compiler crates, `tools/ci_perf_baseline.json`, or `crates/slime-stdlib`):

1. **Regex `(?i)` class ranges (`std/text/gen_unicode.py`, `data_props.slime`, `regex.slime`):** added a single shared 1,512-pair `CaseFolding.txt` (`C + S`) equivalence table (`fold_pairs_bytes()` + `simple_fold_s`) in `data_props.slime` (`23,680 B -> 36,651 B`; not linked by `case_only` or `hello`), replaced the broken monotonic endpoint check & 128-cap in `match_class` with `fold_equiv_hits_range`, and switched `OP_CHAR` `(?i)` folding to `simple_fold` (`C + S`).
2. **Regex `\p{C}` / `\p{Other}` (`gen_unicode.py`, `data_props.slime`):** defined `is_gc_c` as the exact UAX #44 Table 12 complement `cp <= 0x10ffff && !(L|M|N|P|S|Z)` (asserted against `{Cc, Cf, Cs, Co, Cn}` in `gen_unicode.py`).
3. **Regex `(?i)\p{Lu}` / `\p{Ll}` / `\p{Lt}` (`regex.slime`, `data_props.slime`):** passed `case_insensitive: ci` for standalone `\p{...}`/`\P{...}` and added `match_prop_ci` calling `fold_equiv_matches_cased_gc`.
4. **Regex `[a-\d]` invalid range endpoints (`regex.slime`):** rejected `\d`, `\D`, `\w`, `\W`, `\s`, `\S`, `\p`, and `\P` as class range endpoints with `Err(RegexErrorKind.InvalidRange)`.
5. **Linear `Regex.find_all` / `replace_all` / `split` (`regex.slime`):** decoded `(cps, offs)`, built `g_end_cp` (for `\X`), and allocated `gen_stamp` once per `find_all` via `captures_prepared`, eliminating `O(n²)` re-decoding.
6. **Collation `Swedish`/`Danish` collision (`collation.slime`):** placed tailored letters directly after DUCET `'z'` via `(z_pri, 2..=4)` vs `(p, 1)` for untailored characters (zero collision with Greek, Cyrillic, Egyptian `U+142A1..=142A3`, or any other DUCET primary).
7. **Collation `GermanPhonebook` case & uniform `CollationOptions` (`collation.slime`):** factored shared `append_ce_levels` and `finalize_sort_key` across all 9 locales so `Strength` (`Primary`..`Identical`), `VariableWeight` (`NonIgnorable`/`Shifted`), and `backward_secondary` apply uniformly, and bumped `l2` by `+1` on the first CE of `ä/ö/ü/ß/ẞ` in `GermanPhonebook` while preserving full `l3` case.
8. **`linebreak.slime` `LB30a` `O(n)` + `wrap_lines` edge items (`linebreak.slime`):** tracked running `ri_odd` parity in the forward pass (`line_breaks` and `line_break_flags`), removed the `max_width == 0` early return so mandatory breaks split cleanly, and extended `trim_trailing_line_end` to trim `VT`, `FF`, `NEL` (`U+0085`), `LS` (`U+2028`), and `PS` (`U+2029`).

Regeneration determinism check (`data_case`, `data_norm`, `data_width`, `data_linebreak`, `data_ducet`, and `std/utf8.slime` byte-identical):

```sh
python3 std/text/gen_unicode.py --ucd-dir "$SCRATCH/ucd17" --update-utf8
```

Round 2 verification results (macOS ARM64, compiled native `r2_probe.so` + `probe.so` + `slime` release):

```sh
target/release/slime check std/text
python3 "$SCRATCH/run_r2.py"
python3 "$SCRATCH/run_conformance.py"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked --release -p slime-cli --test d04_text_suite --test d04_proof_first
target/release/slime test std/utf8.slime
SLIME_BIN=target/release/slime SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
```

| Check | Result | Timing / Rate |
| --- | --- | --- |
| Exhaustive `(?i)[A-\u00B5]` (all `1,112,064` scalars vs UCD 17.0.0 `C+S`) | `hits=121, bad=0` | `373.5 ms` |
| Exhaustive `(?i)[\x7f-\u017f]` (all `1,112,064` scalars) | `hits=263, bad=0` | `376.0 ms` |
| Exhaustive `(?i)[a-z]` (all `1,112,064` scalars) | `hits=54, bad=0` | `383.1 ms` |
| Exhaustive `\p{C}` (all `1,112,064` scalars incl. `Cn`) | `hits=952,433, bad=0` | `537.5 ms` |
| Exhaustive `(?i)\p{Lu}` / `(?i)\p{Ll}` / `(?i)\p{Lt}` | `3,322` / `3,729` / `66`, all `bad=0` | `446.5` / `453.7` / `414.1 ms` |
| Invalid ranges `[a-\d]`, `[a-\D]`, `[a-\w]`, `[a-\W]`, `[a-\s]`, `[a-\S]`, `[a-\p{L}]`, `[a-\P{L}]` | **8/8** rejected (`InvalidRange`) | — |
| `Regex.find_all("[a]")` (`2k`/`4k`/`8k`/`16k`/`64k`) | exact counts, flat `O(n)` | `0.79` / `1.60` / `3.80` / `5.89` / `23.42 ms` (`365.9 ns/ch` @ 64k) |
| `Regex.find_all("\X")` (`1k`/`2k`/`4k`/`8k`/`16k`) | exact counts, flat `O(n)` | `0.52` / `0.99` / `1.97` / `4.12` / `8.25 ms` (`515.9 ns/ch` @ 16k) |
| `Collation` R2 matrix (Swedish/Danish/Egyptian/Greek, GermanPhonebook case, Primary..Identical, Shifted, backward) | **25/25** passed | — |
| `LB30a` RI runs (`4k`/`8k`/`16k`/`64k` copies of `🇺`) | exact `n/2` breaks, flat `O(n)` | `0.23` / `0.43` / `0.81` / `3.36 ms` (`52.5 ns/ch` @ 64k) |
| `wrap_lines` (`width=0` `"a\nb"`, `U+2028`, `U+2029`, `U+0085`, `VT`, `FF`) | **PASS** (6/6) | — |
| Official `run_conformance.py` (all 7 suites + `(a+)+b` 1 KiB–1 MiB + 1 MiB literal + `a{1000}{1000}`) | **ALL PASSED** (`766/766`, `20,034/20,034`, `19,338/19,338`, Case `0/0`, Width `15/15`, `208,039/208,039`, `229,829/229,829`, `1 MiB` `176.15 ms / 168.0 ns/B`, literal `2.92 ms`) | — |
| `d04_proof_first` / `d04_text_suite` / `std/utf8.slime` | **3/3**, **2/2** (VM/JIT/native), **9/9** | `0.69 s` / `3.41 s` / `93.56 ms` |
| Lazy load & zero-byte `hello` (macOS ARM64) | `libcase_only.o` **`16,072 B`** (`nm` clean), `case_only.wasm` **`26,811 B`**, `hello.wasm` **`93 B`** | — |
| `check_docs_codeblocks.sh` | **95/95 OK** | — |
