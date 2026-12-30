# slimecsv

A single-threaded, streaming CSV command-line tool written in Slime. It reads a header once, validates every row, and extracts only the requested columns. See the [Boat results](../../bench/slimecsv/README.md) and [benchmark method](../../bench/slimecsv/METHOD.md).

## Build and try

From the repository root on Apple silicon macOS or x86-64 Linux, use the compiler in this checkout.

```sh
cargo build --release --locked -p slime-cli
bash apps/slimecsv/build.sh
python3 -B apps/slimecsv/test.py
sc=target/slimecsv/bin/slimecsv
printf '%s\n' 'route,ms' 'home,125' 'cart,70' 'home,95' | "$sc" group-sum route ms
```

```csv
key,count,total
"home",2,220
"cart",1,70
```

## Commands

Each command accepts `--` before the filename and one optional filename as its final argument (omit or pass `-` for stdin). Header names are exact and case-sensitive. `--help` (top-level or right after the command name) exits `0`; `--version` prints `slimecsv 0.1.0` and exits `0`.

| Command | Output |
| --- | --- |
| `slimecsv count [--] [FILE\|-]` | Number of data records, excluding the header |
| `slimecsv filter COLUMN TEXT [--] [FILE\|-]` | Original header and records whose decoded field equals `TEXT` |
| `slimecsv sum COLUMN [--] [FILE\|-]` | Sum of signed 64-bit base-10 integers in `COLUMN` |
| `slimecsv group KEY [--] [FILE\|-]` | One CSV row per distinct key, with its count |
| `slimecsv group-sum KEY COLUMN [--] [FILE\|-]` | Each key with its count and sum, computed in one pass |

Groups appear in first-seen order. Quoted and unquoted spellings of the same value share a group. Group keys are always quoted on output. `filter` preserves original field spelling (including doubled quotes and embedded line breaks) and ends each output record with LF.

```sh
"$sc" filter level ERROR events.csv | "$sc" group-sum service ms
```

## Input rules, pipes, diagnostics, and exits

- Comma-separated byte fields with a required header (empty input exits `4`). Requested names must appear exactly once. Accepts LF or CRLF, optional trailing newline on the last record, quoted commas, doubled quotes, and multiline quoted fields. Bare CR outside quotes and inconsistent field counts fail with exit `4`.
- Comparison is bytewise with no trimming, case folding, Unicode normalization, or encoding conversion. Blank lines are records with one empty field. Empty keys are valid.
- Because POSIX argv entries are NUL-terminated, `filter` cannot pass a NUL byte in `TEXT` and never matches a field containing NUL; `count`, `sum`, `group`, and `group-sum` are binary-safe for NUL bytes and arbitrary invalid UTF-8 bytes.
- Sums require base-10 integers with an optional leading sign. Empty values, fractions, out-of-range values, and overflowing intermediate sums fail with exit `5`. A header without data yields `0` for `count` or `sum`.
- The read buffer starts at 256 KiB (output buffer 64 KiB) and grows only for records exceeding 256 KiB up to 64 MiB. Grouping stores only distinct keys and their aggregates, so bounded-cardinality streams run in constant RSS across multi-gigabyte inputs.
- `SIGPIPE` is ignored; broken stdout (`EPIPE`) exits `0` with no stderr. `EINTR` is retried on `read`/`write`. Slow downstream pipes apply kernel backpressure with bounded buffers.
- `filter` flushes any buffered earlier matching rows before emitting a later error diagnostic. Column, CSV, and numeric errors report the 1-based data row, global byte offset, and 1-based line/column (via `std.csv.csv_locate_offset`).
- Exit codes: `0` success (or broken pipe), `2` usage or I/O error, `3` missing or ambiguous column, `4` CSV format or 64 MiB buffer limit error, `5` numeric parse or overflow error.

## How it works

- Uses ordinary Slime standard library modules `std.csv.{csv_locate_offset}` for error locations and `std.hash.{siphash24}` (fixed explicit key) for deterministic, collision-resistant group hashing.
- [scan.slime](scan.slime) combines two 32-byte SIMD comparisons into each 64-bit delimiter mask with prefix XOR quote parity.
- [aggregate.slime](aggregate.slime) uses an open-addressed hash table, shared byte arena for unique keys, SipHash-2-4 hashing, and checked `i64` parsing and addition.
- [output.slime](output.slime) batches writes in a 64 KiB buffer. [main.slime](main.slime) handles arguments, `--`, `--help`/`--version`, streaming windows, and error reporting.
- [native.slime](native.slime), [linux.slime](linux.slime), and [darwin.slime](darwin.slime) declare the minimal POSIX I/O, `signal`, `errno`, and checked SIMD intrinsic boundary.
