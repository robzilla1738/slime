# Lens Parser & Query Contract (`lens-contract-v1`)

**Status:** Frozen (`LENS_CONTRACT_VERSION = 1`)  
**Owner:** `packages/lens_core`  
**Consumers:** Slime CLI (`apps/lens`), X11 desktop (`apps/lens`), offline browser WASM (`apps/lens`), C11/C++17/TypeScript embedders.

All Lens clients MUST share `packages/lens_core` as the single authoritative implementation of parsing, validation, component hashing, filtering, time-histogram bucketing, stable selection ordering, and digesting. No client may re-implement divergent parsing or filtering logic.

---

## 1. Input Framing & Limits (JSON Lines / `.jsonl`)

- **Encoding:** UTF-8 byte stream delimited by ASCII Line Feed (`0x0A`, `\n`).
- **Line numbering (`line_num: u64`):** 1-based physical line counter. Every `\n` advances `line_num` by 1, including empty and malformed lines.
  - An empty input (0 bytes) contains 0 lines.
  - A trailing `\n` at EOF terminates the final line and does NOT create an extra empty line.
  - A final line without a trailing `\n` is valid and processed identically.
- **Byte offsets & lengths:**
  - `byte_offset: u64`: 0-based byte offset of the first byte of the line in the source stream/file.
  - **CRLF stripping:** At most one trailing Carriage Return (`0x0D`, `\r`) immediately preceding `\n` (or EOF) is stripped from logical record content before validation.
  - `byte_len: u32`: Exact byte length of the raw JSON line payload **excluding** trailing `\r\n` or `\n`.
  - All offsets (`byte_offset`, `error_byte_offset`, `comp_offset`, `msg_offset`) and lengths (`byte_len`, `comp_len`, `msg_len`) are measured in **raw UTF-8 bytes**, never UTF-16 code units or Unicode scalar counts.
- **Hard bounds:**
  - `LENS_MAX_RECORD_BYTES = 65536` (64 KiB payload excluding trailing `\r\n` or `\n`).
  - `LENS_MAX_JSON_DEPTH = 16` (top-level JSON object is depth 1; nested extra objects/arrays may reach depth 16; entering depth 17 fails with `ERR_NESTING_TOO_DEEP`).
  - `LENS_MAX_OBJECT_KEYS = 64` (maximum top-level keys per log object).
  - `LENS_MAX_TS_MS = 9223372036854775807` (`2^63 - 1`, lossless across `u64`, `i64`, SQLite `INTEGER`, C `int64_t`/`uint64_t`, and JS `BigInt`).

---

## 2. Deterministic Validation Precedence

Every line is validated in the following exact order so all implementations agree on status code, field code, and `error_byte_offset`:

1. **Oversized pre-check:** If caller-supplied `byte_len > LENS_MAX_RECORD_BYTES + 1`, fail immediately with `ERR_RECORD_TOO_LONG` (`FIELD_RECORD`, `error_byte_offset = byte_offset + 65536`). This permits bounded-memory callers to reject oversized lines without buffering the entire line.
2. **Buffer-length check (packed API):** For `lens_parse_record_packed(words, byte_len, ...)`, let `needed_words = (byte_len == 0) ? 0 : ((byte_len - 1) >> 2) + 1`. If `words.len() < needed_words`, fail with `ERR_BUFFER_TOO_SHORT` (`FIELD_RECORD`, `error_byte_offset = byte_offset`).
3. **Byte-range check (uncompressed `u32` API):** For `lens_parse_record_u32(bytes, ...)`, any element `bytes[i] > 255` fails with `ERR_INVALID_UTF8` (`FIELD_RECORD`, `error_byte_offset = byte_offset + i`) during UTF-8 validation.
4. **CRLF strip & exact length check:** Strip at most one trailing `0x0D` byte. Let `eff_len` be the remaining length.
   - If `eff_len > LENS_MAX_RECORD_BYTES`, fail with `ERR_RECORD_TOO_LONG` (`FIELD_RECORD`, `error_byte_offset = byte_offset + 65536`, `result.byte_len = eff_len`).
   - If `eff_len == 0`, fail with `ERR_EMPTY_LINE` (`FIELD_RECORD`, `error_byte_offset = byte_offset`).
5. **Strict UTF-8 validation (RFC 3629):** Scan `0..eff_len` strictly:
   - Reject continuation bytes `0x80..=0xBF` as sequence starters.
   - Reject overlong encodings (`0xC0`, `0xC1`, 3-byte `< U+0800`, 4-byte `< U+10000`).
   - Reject UTF-16 surrogates (`U+D800..=U+DFFF`).
   - Reject scalars `> U+10FFFF` (`0xF4 0x90..`, `0xF5..=0xFF`) and truncated sequences at end of line.
   - On failure, return `ERR_INVALID_UTF8` (`FIELD_RECORD`, `error_byte_offset = byte_offset + seq_start_offset`).
   - Valid non-ASCII UTF-8 (2-, 3-, and 4-byte scalars, e.g. `é`, `日本語`, `🚀`) is explicitly permitted inside JSON string values.
6. **Whitespace-only check:** Skip ASCII JSON whitespace (`0x20`, `0x09`, `0x0D`). If cursor reaches `eff_len`, return `ERR_EMPTY_LINE` (`FIELD_RECORD`, `error_byte_offset = byte_offset`).
7. **Top-level JSON object check:** First non-whitespace byte MUST be `{` (`0x7B`).
   - If the byte starts another JSON value (`[`, `"`, `-`, `0..9`, `t`, `f`, `n`), return `ERR_NOT_OBJECT` (`FIELD_RECORD`, `error_byte_offset = byte_offset + pos`).
   - Otherwise return `ERR_MALFORMED_JSON` (`FIELD_RECORD`, `error_byte_offset = byte_offset + pos`).
8. **Strict RFC 8259 object member parsing:**
   - Keys may appear in any order.
   - All JSON strings reject unescaped control characters (`0x00..=0x1F`), invalid escapes, malformed `\uXXXX` hex digits, and unpaired UTF-16 surrogates (`ERR_MALFORMED_JSON`). Valid surrogate pairs (`\uD800..\uDBFF` + `\uDC00..\uDFFF`) decode to their 4-byte UTF-8 Unicode scalar.
   - **Duplicate top-level keys:** Compared by exact **decoded UTF-8 key bytes** (so `"level"` and `"\u006cevel"` are duplicates). Any duplicate top-level key (required or extra) fails with `ERR_DUPLICATE_KEY` at the duplicate key's opening `"` byte offset (`error_field` = corresponding required field or `FIELD_EXTRA`).
   - **Top-level key count limit:** More than `LENS_MAX_OBJECT_KEYS` (64) top-level keys fails with `ERR_MALFORMED_JSON` (`FIELD_RECORD`).
   - **Trailing commas** (`{...,}` or `[...,]`) are rejected with `ERR_MALFORMED_JSON`.
   - **Required fields:**
     - `"ts_ms"`: Strict JSON non-negative integer (`0` or `[1-9][0-9]*`) in `[0, 9223372036854775807]`. Rejects negative values, leading zeros (`01`), fractions (`1.0`), exponents (`1e3`), strings, booleans, `null`, and overflow (`ERR_INVALID_TS`, `FIELD_TS_MS`).
     - `"level"`: Strict JSON string whose decoded UTF-8 bytes equal one of `"DEBUG"` (`0`), `"INFO"` (`1`), `"WARN"` (`2`), `"ERROR"` (`3`) (case-sensitive). Anything else fails with `ERR_INVALID_LEVEL` (`FIELD_LEVEL`).
     - `"component"`: Strict JSON string whose decoded UTF-8 byte length is `>= 1`. Empty `""` or non-string fails with `ERR_INVALID_COMPONENT` (`FIELD_COMPONENT`).
     - `"msg"`: Strict JSON string (empty `""` allowed, valid non-ASCII UTF-8 and escapes allowed). Non-string fails with `ERR_INVALID_MSG` (`FIELD_MSG`).
   - **Extra fields:** Permitted and strictly validated according to RFC 8259 (strings, numbers, `true`, `false`, `null`, nested arrays/objects up to `LENS_MAX_JSON_DEPTH = 16`). Invalid syntax fails with `ERR_MALFORMED_JSON` (`FIELD_EXTRA`); depth `> 16` fails with `ERR_NESTING_TOO_DEEP` (`FIELD_EXTRA`).
9. **Trailing data check:** After the closing `}`, skip ASCII JSON whitespace (`0x20`, `0x09`, `0x0D`). Any remaining byte fails with `ERR_TRAILING_DATA` (`FIELD_RECORD`, `error_byte_offset = byte_offset + pos`).
10. **Missing required fields check:** If any required field was absent, fail with `ERR_MISSING_FIELD` (`error_byte_offset = byte_offset + close_brace_pos`) reporting the first missing field in canonical order: `FIELD_TS_MS` (1) → `FIELD_LEVEL` (2) → `FIELD_COMPONENT` (3) → `FIELD_MSG` (4).

---

## 3. Canonical Codes & Identifiers

### Severity Levels & Bitmasks
| Symbol | Code (`u32`) | Bitmask (`1 << code`) |
| --- | ---: | ---: |
| `LEVEL_DEBUG` | `0` | `1` (`0x1`) |
| `LEVEL_INFO` | `1` | `2` (`0x2`) |
| `LEVEL_WARN` | `2` | `4` (`0x4`) |
| `LEVEL_ERROR` | `3` | `8` (`0x8`) |
| `LEVEL_MASK_ALL` | — | `15` (`0xF`) |

### Parse Status Codes (`u32`)
| Code | Constant | Meaning |
| ---: | --- | --- |
| `0` | `STATUS_OK` | Valid log record parsed |
| `1` | `ERR_EMPTY_LINE` | Empty or whitespace-only line |
| `2` | `ERR_RECORD_TOO_LONG` | Line payload exceeds 65,536 bytes |
| `3` | `ERR_INVALID_UTF8` | Invalid UTF-8 byte sequence (or `u32 > 255`) |
| `4` | `ERR_NOT_OBJECT` | Top-level JSON value is not `{...}` |
| `5` | `ERR_MALFORMED_JSON` | JSON syntax error / bad escape / trailing comma / >64 keys |
| `6` | `ERR_NESTING_TOO_DEEP` | Nesting depth exceeds 16 |
| `7` | `ERR_DUPLICATE_KEY` | Duplicate top-level key in JSON object |
| `8` | `ERR_MISSING_FIELD` | Missing required schema field |
| `9` | `ERR_INVALID_TS` | `ts_ms` invalid type, negative, float/exp, leading zero, or > `i64::MAX` |
| `10` | `ERR_INVALID_LEVEL` | `level` not `"DEBUG"`, `"INFO"`, `"WARN"`, or `"ERROR"` |
| `11` | `ERR_INVALID_COMPONENT` | `component` empty or not a string |
| `12` | `ERR_INVALID_MSG` | `msg` not a string |
| `13` | `ERR_TRAILING_DATA` | Trailing non-whitespace bytes after closing `}` |
| `14` | `ERR_BUFFER_TOO_SHORT` | Packed `[u32]` buffer shorter than declared `byte_len` |

### Field Codes (`u32`)
`0 = FIELD_RECORD`, `1 = FIELD_TS_MS`, `2 = FIELD_LEVEL`, `3 = FIELD_COMPONENT`, `4 = FIELD_MSG`, `5 = FIELD_EXTRA`.

### Deterministic `component_id: u32`
Computed by **32-bit FNV-1a** over the **decoded UTF-8 bytes** of `"component"`:
- `h = 0x811C9DC5` (`2166136261`)
- For each decoded UTF-8 byte `b`: `h = ((h ^ b) * 0x01000193) mod 2^32`
- **Zero-avoidance:** If `h == 0`, return `1`. Thus every valid component has `component_id >= 1`, and `0` is strictly reserved as the "all components" wildcard in filter queries.

### String Slice Offsets (`comp_offset`, `comp_len`, `msg_offset`, `msg_len`)
- `comp_offset` / `msg_offset`: 0-based byte offset **relative to the start of the line** (`byte_offset`) of the first raw byte immediately after the opening `"` of the JSON string value. File-relative offset is `byte_offset + msg_offset`.
- `comp_len` / `msg_len`: exact byte length of the raw JSON string content between the opening `"` and closing `"` (excluding the quotes).
- Raw message bytes NEVER enter the hot SoA filter/histogram columns.

---

## 4. SoA Layout, Filtering, Histogram & Deterministic Export

### Hot SoA Columns (`table<LogRow>`)
Hot scan operates exclusively on numeric columns:
- `ts_ms: u64`, `level: u32`, `component_id: u32`, `byte_offset: u64`, `byte_len: u32`, `comp_offset: u32`, `comp_len: u32`, `msg_offset: u32`, `msg_len: u32`, `line_num: u64`.

### Filter Predicate (`lens_matches_filter`)
A valid record matches `(level_mask, filter_component_id, win_start_ms, win_end_ms)` iff:
1. `level <= 3 && (level_mask & (1 << level)) != 0` (`level_mask == 0` matches 0 rows).
2. `filter_component_id == 0 || component_id == filter_component_id`.
3. `win_start_ms <= win_end_ms && ts_ms >= win_start_ms && ts_ms <= win_end_ms` (inclusive-inclusive).

### Fixed-Bucket Time Histogram
Given `(hist_start_ms: u64, bucket_width_ms: u64, bin_count: u32)`:
- If `bucket_width_ms == 0 || bin_count == 0 || ts_ms < hist_start_ms`, bin index is `-1` (out of range).
- Otherwise `bin = (ts_ms - hist_start_ms) / bucket_width_ms`; if `bin >= bin_count`, index is `-1`, else `bin`.
- **Bin-to-window invariant:** Bin `k` covers `[bin_window_start(k), bin_window_end(k)]` inclusive, where:
  - `bin_window_start(k) = hist_start_ms + k * bucket_width_ms` (saturating at `LENS_MAX_TS_MS`)
  - `bin_window_end(k) = bin_window_start(k) + (bucket_width_ms - 1)` (saturating at `LENS_MAX_TS_MS`)
- Selecting spike bin `k` sets the time filter to `[bin_window_start(k), bin_window_end(k)]`, guaranteeing exact equality between the histogram bin count and the selected/exported row count.
- Only rows passing the active filter are binned; rows passing the active filter with `bin_index < 0` increment `out_of_range`, preserving `sum(all bins) + out_of_range == total_matched`.

### Stable Record Keys, Selection Digest & Canonical Export
- **Stable key:** `(line_num, byte_offset, byte_len)`. Surviving rows strictly preserve ascending original input order.
- **Selection Digest (`u64`):** Standard byte-wise little-endian 64-bit FNV-1a (`offset_basis = 0xCBF29CE484222325`, `prime = 0x00000100000001B3`) over each matched row's 36 deterministic bytes in order:
  1. `line_num` (8 bytes LE)
  2. `ts_ms` (8 bytes LE)
  3. `level` (4 bytes LE)
  4. `component_id` (4 bytes LE)
  5. `byte_offset` (8 bytes LE)
  6. `byte_len` (4 bytes LE)
- **Canonical Export Format:** For each matched row in ascending input order, emit the exact original raw bytes `source[byte_offset .. byte_offset + byte_len]` followed by a single LF (`0x0A`).
  - `matched_payload_bytes = sum(byte_len)`
  - `matched_export_bytes = sum(byte_len + 1)`

---

## 5. Packed Little-Endian Byte Buffer Convention

For zero-expansion streaming across C11/C++17 and WASM32:
- `words: [u32]` packs 4 bytes per `u32` in little-endian order: byte `i` is `(words[i >> 2] >> ((i & 3) * 8)) & 0xFF`.
- Trailing padding bytes in the final `u32` word (beyond `byte_len`) are ignored by the parser and should be zero-filled by callers.
- An uncompressed 1-byte-per-`u32` entry point (`lens_parse_record_u32`, `lens_component_id_u32`) is also exported for direct compatibility with `std/io.slime` and `std/utf8.slime`.

---

## 6. Lens Feature Covenant (Wave 2 Release Gate)

Before any size or throughput comparison (Roadmap Section 9 & W1/W9):
1. **Complete functionality across all four paths:** CLI, Linux x86-64 X11 desktop, offline browser WASM, and standalone C11/C++17/TS embedders consume `packages/lens_core` without importing UI into embedders.
2. **Strict decimal 1 MB budget:** Both the X11 desktop binary (with any required private resources) and the complete offline single-file browser bundle MUST be `< 1,000,000 B` decimal raw bytes with transparent byte ledger and zero double-counting.
3. **Virtualized rows & bounded memory:** Desktop and browser render only the visible viewport via `lens_select_page16` (no per-row widget instantiation). CLI streams 1 GiB inputs (W1) with first result before EOF, graceful broken-pipe handling, and fixed bounded RSS.
4. **Error display & recovery:** Invalid/empty/non-UTF-8/oversized lines produce structured diagnostics with exact line & byte offsets without halting valid record ingestion.
5. **Interactive histogram & exact export:** Histogram spike selection updates filter window, visible rows, summary counts, and canonical `.jsonl` export bytes identically across CLI, X11, browser, and the independent oracle (`packages/lens_core/fixtures/oracle.mjs`).
6. **Offline browser verification:** Zero network requests, chunked file ingestion, and forced WASM linear-memory growth with view refresh.
