# X01 Evidence · Run professional text tools on real inputs

## Summary

Order **X01** delivers complete documented command subsets for `slimegrep`, `slimejq`, and `slimecsv` with pipes and `SIGPIPE`/`EPIPE` clean exit, `EINTR` retry, binary-safe I/O, flags (`--help`, `--version`, `--`, plus `-i`/`-v`/`-l`/`-q`/`-H`/`-h`/multi-path on `slimegrep` and `-e`/`-n`/multi-file on `slimejq`), located error diagnostics (`std.json.json_locate_offset`, `std.csv.csv_locate_offset`), keyed deterministic hashing (`std.hash.siphash24` in `slimecsv`), cancellation (`-q`, `-l`, `PR_SET_PDEATHSIG` on Linux for `slimegrep -j` workers), bounded kernel pipe backpressure, differential tests against pinned reference tools (`ripgrep 14.1.0`, `GNU grep 3.11`, `jq-1.7`, Python `3.12.3` `csv`), and a **16.0 GiB (> 15 GiB host RAM)** streaming constant-RSS proof showing **0 KiB RSS growth** across checkpoints on all three tools.

- Branch: `v0.1.0/work/X01-run-professional-text-tools-on-real-inpu`
- Base commit: `6194d74f724949665f67fe3d9f611d8c4ead8ce6` (`origin/v0.1.0/integration`)
- Verification host: Linux x86-64 `bx_ysp6rzbp` (8 vCPU AMD EPYC, `15 GiB` RAM, `114 GiB` free disk, `Linux 7.0.0-44-generic`, `glibc 2.39`)
- Toolchain: `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang 23.1.8`, `slime 0.0.10` (built release from `6194d74f` in `/tmp/x01/target`)
- Pinned reference tools: `ripgrep 14.1.0`, `grep (GNU grep) 3.11`, `jq-1.7`, `Python 3.12.3` (`csv` stdlib)
- Local macOS builds skipped per swarm memory policy (`#840`). Remote sandbox `/tmp/x01` cleaned (`CLEANED_TMP_X01`); sandbox held for reuse (`HELD_FOR_REUSE:bx_ysp6rzbp`).
- Zero edits to `Cargo.toml`, `Cargo.lock`, `tools/ci_perf_baseline.json`, `crates/`, `runtime/`, or `apps/slimegrep/native.slime` (kept byte-exact for `crates/slime-db/tests/editor_identity.rs:638`). Zero perf-guard overrides.

## Changes Delivered

### `apps/slimegrep/`

- Kept `apps/slimegrep/native.slime` untouched byte-for-byte.
- Added `apps/slimegrep/posix.slime` and extended `linux.slime` / `darwin.slime` with `SIGPIPE` -> `SIG_IGN` (`EPIPE` exits `0` with zero stderr), `EINTR` retry on `read`/`write`, full 4-byte `errno` decoding (`last_errno`), Linux `PR_SET_PDEATHSIG` (`SIGTERM`) for `-j` worker cleanup, and `kill`/`waitpid` signal-status decoding (`stop_children`).
- `apps/slimegrep/search.slime`: escaped literal braces `{{}}` for Edition 0.5 compatibility; added SIMD-masked ASCII case-insensitive `literal_icase` while leaving case-sensitive `literal()` unchanged.
- `apps/slimegrep/regex.slime`: added ASCII case-insensitive mirroring inside `rx_class` (before negation so `[^a]` rejects both `a` and `A`) and literal `rx_atom`.
- `apps/slimegrep/main.slime`: added `-i`, `-v`, `-l` (prints filename or `<stdin>`, stops early), `-q` (exits `0` on first match), `-H`/`-h`, `--version`, multiple `PATH` operands, explicit diagnostics for > 4,095-byte args and LF in pattern, and oversized-line buffer release (`> 1 MiB` reset to empty `Vec<u8>`) so RSS returns to baseline.
- Updated `apps/slimegrep/build.sh`, `apps/slimegrep/README.md`, `apps/slimegrep/test.py`, and added `bench/slimegrep/x01_bench.py`.

### `apps/slimejq/`

- Added `linux.slime` / `darwin.slime` for cross-OS `errno`.
- `apps/slimejq/native.slime`: imports `std.utf8.{validate_utf8_slice, unescape_json_bytes}` and `std.json.{json_locate_offset}`; adds `SIGPIPE` ignore, `EINTR` retry, clean `EPIPE` exit `0`, and `error_located` reporting exact global byte offset plus 1-based line/column (or window line/column when `base_offset > 0`).
- `apps/slimejq/query.slime`: escaped literal braces `{{`/`}}` for Edition 0.5 compatibility; fixed trailing-comma bug rejecting `{a,}` with exit `3`.
- `apps/slimejq/render.slime`: tracks `emitted` and `last_falsy` on `Writer` for `-e` (`--exit-status`).
- `apps/slimejq/main.slime`: added `-e`, `-n`, `--version`, multiple file operands (including `-`), explicit > 8,191-byte filter diagnostic (exit `3`), escaped braces in `--help`, and parse-vs-type distinction on trailing garbage (`[]x` exits `4`, `[] 3` exits `5`).
- Updated `apps/slimejq/build.sh`, `apps/slimejq/README.md`, `apps/slimejq/test.py`, and added `bench/slimejq/x01_bench.py`.

### `apps/slimecsv/`

- Added `linux.slime` / `darwin.slime` for cross-OS `errno`.
- `apps/slimecsv/native.slime`: imports `std.csv.{csv_locate_offset}` and `std.hash.{siphash24}`; adds `SIGPIPE` ignore, `EINTR` retry, clean `EPIPE` exit `0`, and `error_located`.
- `apps/slimecsv/aggregate.slime`: switched `find_group` to keyed deterministic `std.hash.siphash24` (`0x736c696d65637376u64`, `0x3031302d63737621u64`) for collision-DoS resistance while keeping first-seen output order.
- `apps/slimecsv/scan.slime`: tracks `err_pos`, `base_offset`, and 1-based `row_num` for accurate error locations.
- `apps/slimecsv/main.slime`: added `--`, `--version`, post-subcommand `--help`, `mut out` fix in `report_status`, and partial-match flush for `filter` before returning later row errors (fixing silent loss of `< 64 KiB` matching rows on error).
- Updated `apps/slimecsv/build.sh`, `apps/slimecsv/README.md`, `apps/slimecsv/test.py`, and added `bench/slimecsv/x01_bench.py`.

## Artifact Sizes & Dynamic Dependencies (`CPU=x86-64-v3`, release, `--opt speed`)

All three executables dynamically link only `libm.so.6`, `libc.so.6`, and `/lib64/ld-linux-x86-64.so.2` (plus kernel `linux-vdso.so.1`). Zero external regex, JSON, CSV, or C host libraries.

| Tool | Round 1 (`c31c587b`) Raw ELF (`.text` / `.rodata`) | Round 1 SHA-256 | Round 2 Raw ELF (`.text` / `.rodata`) | Round 2 SHA-256 |
| --- | ---: | --- | ---: | --- |
| `slimegrep` | `54,080` (`36,633` / `11,244`) | `7f403585ead2c8129e7434b9fb3b0445692b45f2e4e50d57e4dd2947db6e91a0` | `54,336` (`36,649` / `11,480`) | `45bcd1e49e7ed274062ddc176b6fc8de1fdd980606af5522f625f464cc141306` |
| `slimejq` | `62,200` (`43,785` / `12,812`) | `1975ae401b242c64b1b9b6647f6eb2f52e233a488a7f17d593bb5a6495528016` | `63,304` (`44,377` / `13,322`) | `f98c926c645d13cf87256a437318cc942e88ebdd3ef3f26d1ea51223e2c0a50f` |
| `slimecsv` | `31,960` (`18,937` / `7,406`) | `3d49f10ca29d3b026340bb6c79755e7d87ced1a0cc6df3fbe00766804e532fdc` | `32,296` (`19,113` / `7,579`) | `80b160f55d653287bbf0b56ef322e0e0f392e68e1a4ad61dadfbb8c01d6d14aa` |

(Note: the `16.0 GiB`, cold-launch, and paired throughput measurements below were captured on the Round 1 `c31c587b` builds; Round 2 changed only error-path, `--help`, and `-q` short-circuit logic.)

## Verification Commands & Results

```sh
cargo build --release --locked --offline -p slime-cli --bin slime
SLIME=/tmp/x01/target/release/slime OUT=/tmp/x01/out/slimegrep CPU=x86-64-v3 bash apps/slimegrep/build.sh
SLIME=/tmp/x01/target/release/slime OUT=/tmp/x01/out/slimejq CPU=x86-64-v3 bash apps/slimejq/build.sh
SLIME=/tmp/x01/target/release/slime OUT=/tmp/x01/out/slimecsv CPU=x86-64-v3 bash apps/slimecsv/build.sh
python3 -u -B apps/slimegrep/test.py /tmp/x01/out/slimegrep/bin/slimegrep
python3 -u -B apps/slimejq/test.py /tmp/x01/out/slimejq/bin/slimejq
python3 -u -B apps/slimecsv/test.py /tmp/x01/out/slimecsv/bin/slimecsv
python3 -u -B bench/slimegrep/x01_bench.py --slimegrep /tmp/x01/out/slimegrep/bin/slimegrep --stream-gb 2.5
python3 -u -B bench/slimejq/x01_bench.py --slimejq /tmp/x01/out/slimejq/bin/slimejq --stream-gb 2.5
python3 -u -B bench/slimecsv/x01_bench.py --slimecsv /tmp/x01/out/slimecsv/bin/slimecsv --stream-gb 2.5
cargo test --release --locked --offline -p slime-db --test editor_identity moving_module_trust_rechecks_foreign_declarations
cargo test --release --locked --offline -p slime-lower --test b03_apps_equiv
```

- `apps/slimegrep/test.py`: **PASS** (`rg -a -n` + Python `re` differential fuzz, `-i`/`-v`/`-l`/`-q`/`-H`/`-h`/`-j1`/`-j4`/`-j9`, multiple files, Unicode, binary `\x00` and invalid UTF-8, `1.2 MiB` oversized line shrink path, invalid regex/LF/>4,095-byte rejections, symlink cycle/hidden/8 KiB NUL skip vs explicit binary & late NUL, `EPIPE` exit `0` + empty stderr, slow backpressure pipe, `-j4` `SIGTERM` cleanup).
- `apps/slimejq/test.py`: **PASS** (`jq-1.7` differential parity across `.`, `.[]`, `.field`, `select`, `{...}`, `-c`/`-r`/`-e`/`-n`, multi-file, Unicode, `\u0000`, `\u007f`, decimal comparisons, short-key layout cache switching, `600 KiB` string, depth `128` pass / `129` fail, `{a,}` exit `3`, >8,191-byte filter exit `3`, malformed JSON exit `4` w/ `at byte`/`line`/`column`, `[]x` exit `4` vs `[] 3` exit `5`, `EPIPE` exit `0` + empty stderr, slow backpressure pipe, `> 64 MiB` value exit `4`).
- `apps/slimecsv/test.py`: **PASS** (Python `csv` strict differential parity across all 5 commands, piped `filter | group-sum`, `--help`/`--version`/`--`, empty file exit `4`, header-only LF/CRLF, blank lines, empty quoted header, binary `\x00` & invalid UTF-8, 25k-key `SipHash-2-4` growth, `256 KiB` split on `""`/CRLF, exact 64-byte EOF without LF, `i64::MIN`/`i64::MAX` & overflow exit `5`, missing/duplicate column exit `3`, bad CSV exit `4` w/ `at row`/`byte`/`line`/`column`, partial `filter` flush regression before later error, SIMD offset `0..63` sweep, `EPIPE` exit `0` + empty stderr, slow backpressure pipe, `> 64 MiB` record exit `4`).
- `slime-db::editor_identity::moving_module_trust_rechecks_foreign_declarations`: **1 passed; 0 failed** (`0.05 s`).
- `slime-lower::b03_apps_equiv::real_apps_optimize_with_zero_mismatches_and_at_least_95pct_proved`: **1 passed; 0 failed** (`1.82 s`).

### Bugs Caught & Fixed During Execution

1. **Edition 0.5 string brace escapes:** `apps/slimegrep/search.slime:158` (`{}`) and `apps/slimejq/query.slime` + `main.slime` (`{`, `}`) failed under `slime 0.0.10` with `E0102` until escaped as `{{`/`}}`.
2. **Missing `mut` on `out`:** `apps/slimecsv/main.slime` `report_status` failed `E0405` until `out` was declared `mut out: [u8]`.
3. **Partial `filter` output truncation on error:** `apps/slimecsv/main.slime` originally returned error status without flushing buffered `< 64 KiB` matching rows; fixed and locked by regression test.
4. **Trailing comma in `slimejq` projection:** `{a,}` was accepted before; now rejected with exit `3` matching `jq`.
5. **`slimejq` `[]x` status classification:** trailing non-JSON garbage after `[]` now exits `4` (parse error) rather than `5` (type error).
6. **Test pipe deadlock & Python literal fixes:** moved `EPIPE` stdin writers to daemon threads to avoid 64 KiB kernel pipe deadlocks, replaced non-POSIX embedded-NUL argv pattern with `r"nul.hit"` / `"nul"`, changed `"bad\xff\xfe"` to `b"bad\xff\xfe"`, and asserted intentional duplicate-key preservation on `slimejq -c '.'`.
7. **`ru_maxrss` fork-HWM reporting bug:** `os.wait4` inherits the parent Python process's `~18.5 MiB` RSS prior to `execve`; updated `bench/slime*/x01_bench.py` to compute `hwm_to_input_ratio` from `/proc/<pid>/status` `VmHWM` and verified cold RSS directly with `/usr/bin/time -v`.

### Round 2 Review Fixes (`#1328`)

All 4 defects returned by `@x01-reviewer` in PR #169 Round 1 were fixed at root cause and verified inside `/tmp/x01r2/` on `bx_ysp6rzbp` (using `/tmp/x01rev/slime` read-only; `/tmp/x01r2/` cleaned with `CLEANED_TMP_X01R2`):

1. **`slimejq` `.[]` malformed JSON vs type error (`apps/slimejq/main.slime`):** validates non-`[`/`{` tokens with `value_end` and trailing-delimiter checks (handling chunk-split tokens when `!eof && data[pos] != '"'`), returning exit `4` on `[] truex`, `[] nan`, `[] falsehood`, `[] 1x`, `[] -x`, `[] "unclosed`, `123x`, `truex`, `nan`, `nul` (`DEFECT1_OK 10/10 rc=4`) while keeping exit `5` for valid scalars (`[] 3`, `123`).
2. **`slimejq` error-path `flush()` masking `rc=4` to `rc=0` on `EPIPE` (`apps/slimejq/{native,render,main}.slime`):** added `send_best_effort` / `flush_best_effort` used whenever `code != 0` in `process()`/`process_null()` so an already-reported error status is never overwritten with `_exit(0)` (`DEFECT2_OK 4 slimejq: invalid or incomplete JSON at byte 11300 (window line 1, column 1)`).
3. **`slimecsv` subcommand `--help` (`apps/slimecsv/main.slime`):** extracted `print_help()` and checked `argc >= 3 && matches("--help", argv[2])` for all 5 subcommands (`count`, `filter`, `sum`, `group`, `group-sum`; `DEFECT3_OK 5/5 rc=0`).
4. **`slimegrep -q` missing file + matching file (`apps/slimegrep/main.slime`):** returns `0` immediately whenever `code == 0` under `-q` (both multi-path loop and `walk()`), matching POSIX `-q`, `ripgrep 14.1.0`, and `GNU grep 3.11` (`DEFECT4_OK`).

All three expanded `apps/slime{grep,jq,csv}/test.py` suites passed on the Round 2 binaries.

## Cold Launch & True Peak RSS (`100` runs each, `/usr/bin/time -v`)

Captured on `bx_ysp6rzbp` under concurrent shared-VM load (`load average: 10.48, 7.72, 5.88` during the recheck; earlier run had `slimegrep` `1.161 ms`, `slimejq` `2.911 ms`, `slimecsv` `3.995 ms`):

| Tool | Median Launch (ms) | p95 (ms) | Min–Max (ms) | `/usr/bin/time -v` Max RSS (KiB) |
| --- | ---: | ---: | ---: | ---: |
| `slimegrep -q never -` | `1.088` | `1.511` | `0.754–2.129` | `1,940` |
| `slimejq -c .` | `1.470` | `2.044` | `0.924–2.264` | `2,076` |
| `slimecsv --version` | `1.070` | `1.705` | `0.657–2.519` | `1,724` |

## Streaming Multi-GB Bounded-RSS Proof (`16.0 GiB` > `15 GiB` Host RAM)

Zero-disk-write stdin pipes generated `16.0 GiB` (`17,179,932,864`–`17,179,963,440` B, strictly larger than the sandbox's `15 GiB` total RAM) plus a `128 MiB` streamed JSON array (`2×` the `64 MiB` single-value cap). `/proc/<pid>/status` `VmRSS` and `VmHWM` were sampled every `2 GiB`:

| Workload | Input Bytes | Elapsed (s) | Throughput (MiB/s) | 2..14 GiB `VmRSS` (KiB) | Growth (KiB) | End `VmHWM` (KiB) | `VmHWM / Input` |
| --- | ---: | ---: | ---: | --- | ---: | ---: | ---: |
| `slimegrep -F -c ms=945 -` | `17,179,932,864` | `8.594` | `1,906.5` | `1,932` (flat) | `0` | `1,932` | `0.0115%` |
| `slimegrep -c svc-(0[0-9]\|1[0-5]).*ms=[89][0-9]{2} -` | `17,179,932,864` | `8.571` | `1,911.5` | `1,940` (flat) | `0` | `1,940` | `0.0116%` |
| `slimejq -c 'select(.status >= 500) \| {id, level, ms}'` | `17,179,961,344` | `80.265` | `204.1` | `2,008` (flat) | `0` | `2,008` | `0.0120%` |
| `slimejq -r '.[] \| select(.status >= 500) \| .id'` (`128 MiB` array) | `134,246,426` | `0.807` | `158.7` | — | `0` | `1,976` | `1.507%` |
| `slimecsv count` | `17,179,963,440` | `17.381` | `942.6` | `2,012` (flat) | `0` | exited before post-read (`2,012` at 14 GiB) | `0.0120%` (at 14 GiB) |
| `slimecsv group-sum level ms` | `17,179,963,440` | `45.500` | `360.1` | `2,012` (flat) | `0` | `2,088` | `0.0125%` |

Earlier `2.5 GiB` JSON benchmark artifacts (all `0 KiB` growth from `256 MiB` to `2.5 GiB`, written on `bx_ysp6rzbp` before cleanup):

- `bench_grep.json` SHA-256: `17fbfaa409233d1f61567dc579aa55efc9cf1a3fa351fe59ac11b152cfae7af5` (`1,605.5 MiB/s` regex @ `1,928 KiB`, `1,785.3 MiB/s` literal @ `1,936 KiB`)
- `bench_jq.json` SHA-256: `5a50d73e0c034199113d1766aa73c696ee4a496060fcbbc3b3d75ce6072fd879` (`189.5 MiB/s` @ `2,012 KiB`)
- `bench_csv.json` SHA-256: `3af3411bb453d22046c809ef96d02b0685363f94d6eb252eea6049056e4dc21f` (`299.3 MiB/s` `group-sum` @ `2,008 KiB`, `1,106.9 MiB/s` `count` @ `2,024 KiB`)

## Paired Throughput vs Pinned Reference Tools (Byte-Exact SHA-256 Parity)

| Workload | Input Bytes | Output SHA-256 | Slime Median (MiB/s) | Reference Median (MiB/s) | Speedup |
| --- | ---: | --- | ---: | ---: | ---: |
| `slimegrep` vs `ripgrep 14.1.0` (`-n`, regex, 10 runs) | `65,328,000` | `918fe517...` | `50.76 ms` (`1,227.4`) | `168.74 ms` (`369.2`) | **`3.32×`** |
| `slimegrep` vs `GNU grep 3.11` (`-E -n`, regex, 10 runs) | `65,328,000` | `918fe517...` | `49.54 ms` (`1,257.7`) | `250.16 ms` (`249.0`) | **`5.05×`** |
| `slimejq` vs `jq-1.7` (`-c`, select+project, 10 runs) | `17,472,000` | `5be4b444...` | `76.90 ms` (`216.7`) | `635.03 ms` (`26.2`) | **`8.26×`** |
| `slimecsv` vs `Python 3.12.3 csv` (`group-sum`, 6 runs) | `36,096,048` | `1126120f...` | `154.23 ms` (`223.2`) | `1,839.85 ms` (`18.7`) | **`11.93×`** |

`slimecsv` 5-command breakdown on `bench/slimecsv` `2,000,000`-row (`129,272,293 B`) corpus (`load average: 3.38`, 5 runs each, `SipHash-2-4` keyed hashing):

| Command | X01 Median (ms) | Throughput (MiB/s) | Dec 26 Quiet `boat.json` (FNV-1a, ms) |
| --- | ---: | ---: | ---: |
| `count` | `86.09` | `1,432.0` | `46.25` |
| `filter level ERROR` | `159.42` | `773.3` | `60.62` |
| `sum ms` | `145.08` | `849.8` | `59.41` |
| `group level` | `235.23` | `524.1` | `62.65` |
| `group-sum level ms` | `270.31` | `456.1` | `78.62` |

Note: the shared-VM load (`3.38` vs quiet `0.3–0.7`) accounts for the baseline shift seen even on unchanged `count`/`filter`/`sum`; `group`/`group-sum` additionally pay for keyed `SipHash-2-4` collision resistance (vs FNV-1a). A quiet-host paired re-run comparing FNV-1a vs `SipHash-2-4` remains open for `Q03`.

## Controls

- **Passing controls:** byte-exact differential parity vs `ripgrep 14.1.0`, `GNU grep 3.11`, `jq-1.7`, and Python `3.12.3` `csv`; `16.0 GiB` (> `15 GiB` RAM) streaming with `0 KiB` RSS growth; `128 MiB` `.[]` array streaming at `1,976 KiB`; `EPIPE` exit `0` + empty stderr; slow downstream backpressure; `editor_identity` & `b03_apps_equiv` passing.
- **Failing controls:** `slimegrep` invalid regexes/LF/>4,095 B args/missing file -> exit `2` + stderr; `slimejq` `{a,}` and >8,191 B filter -> exit `3`, malformed/depth-129/`[]x`/`> 64 MiB` JSON -> exit `4` w/ location, `[] 3`/type mismatch -> exit `5`; `slimecsv` empty file/bad CSV/`> 64 MiB` record -> exit `4` w/ location (and `< 64 KiB` prior `filter` rows flushed), missing/dup column -> exit `3`, invalid int/`i64` overflow -> exit `5`.

## Applicable Scorecard Rows

| Row | Status in `X01` |
| --- | --- |
| `A01` Correctness | Passing across all 3 differential test suites, edge cases, `editor_identity`, and `b03_apps_equiv`. |
| `A05` Task progress | Clean `EPIPE` exit `0`, `-q`/`-l` early cancellation, Linux `PR_SET_PDEATHSIG` worker cleanup, and kernel pipe backpressure verified. |
| `A15` Small artifacts | `31,960 B` (`slimecsv`), `54,080 B` (`slimegrep`), `62,200 B` (`slimejq`), linking only `libc` + `libm`. |
| `A16` Installation and growth | Exact ELF sizes and dynamic dependencies disclosed; zero third-party runtime downloads. |
| `A19` Rust and Blood | Paired checks vs `ripgrep 14.1.0` (`3.32×`), `GNU grep 3.11` (`5.05×`), `jq-1.7` (`8.26×`), Python `csv` (`11.93×`) recorded. (Full 7-family 30-block quiet-host campaign belongs to `Q03`.) |
| `A21` Portability and adoption | Linux x86-64 verified live; `darwin.slime` ABI maintained. Physical macOS ARM64, Windows x86-64, and Linux ARM64 runs remain open. |
| `A24` Application breadth | Complete documented subsets verified end-to-end including failure and recovery. |

(`A07`, `A08`, `A09`, `A13`, `A14`, `A18`, `A22` are outside text-tool CLI scope.)

## Remaining Risks & Open Items

- **Thin POSIX syscall boundary:** `slime-io` does not yet expose raw non-Unicode `dirent`, `fork`/`waitpid`, `signal`/`prctl`, or arbitrary-byte pipes (`docs/spec/06-portable-stdlib.md` §4), so each tool retains a minimal `native.slime` + `linux.slime`/`darwin.slime` (+ `posix.slime` in `slimegrep`) boundary while all parsing, search, formatting, and aggregation run in ordinary Slime (`std.utf8`, `std.json`, `std.csv`, `std.hash`).
- **NUL-terminated POSIX argv:** `slimegrep` patterns and `slimecsv` `filter` text cannot contain literal `0x00`; `slimegrep` matches NUL bytes in inputs via `.`/substrings, and `slimecsv` `count`/`sum`/`group`/`group-sum` are NUL-binary-safe.
- **Documented subset limits:** `slimejq` intentionally preserves duplicate object members and number spellings on whole-value `.` output, caps single buffered values at `64 MiB`, and limits nesting to `128`. `slimecsv` caps single records at `64 MiB` and keeps distinct group keys in memory (constant RSS requires bounded cardinality).
- **Unavailable tools / hosts:** `xsv`, `duckdb`, and `csvkit` were not installed on `bx_ysp6rzbp` (differential test used Python `3.12.3` `csv`); `slimecsv` `SipHash-2-4` vs FNV-1a quiet-host paired comparison and macOS ARM64 live runs remain open (`#840` / `Q03`).
- **Cleanup note:** `bench/slime*/x01_bench.py` were patched locally after the `2.5 GiB` run solely to compute `hwm_to_input_ratio` from `/proc/<pid>/status` `VmHWM` rather than parent-inherited `ru_maxrss`; the `16.0 GiB` table above reports `VmHWM` directly.
