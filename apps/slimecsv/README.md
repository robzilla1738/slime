# slimecsv

A single-threaded, streaming CSV command-line tool written in Slime. It reads a header once, validates every row and extracts only the requested columns. See the [Boat results](../../bench/slimecsv/README.md) and [benchmark method](../../bench/slimecsv/METHOD.md).

## Build and try

From the repository root on Apple silicon macOS or x86-64 Linux, use the compiler in this checkout. The integration tests use only Python's standard library.

```fish
cargo build --release --locked -p slime-cli
bash apps/slimecsv/build.sh
python3 -B apps/slimecsv/test.py
set sc target/slimecsv/bin/slimecsv
printf '%s\n' 'route,ms' 'home,125' 'cart,70' 'home,95' | $sc group-sum route ms
```

The two visits to home took a combined 220 ms.

```csv
key,count,total
"home",2,220
"cart",1,70
```

## Commands

Each command accepts one optional filename as its final argument. Omit the filename or pass `-` for standard input. Use exact, case-sensitive header names.

| Command | Output |
| --- | --- |
| `slimecsv count` | Number of data records, excluding the header |
| `slimecsv filter COLUMN TEXT` | Original header and records whose decoded field equals the supplied text |
| `slimecsv sum COLUMN` | Sum of the signed decimal integers in a column |
| `slimecsv group KEY` | One CSV row per distinct key, with its count |
| `slimecsv group-sum KEY COLUMN` | Each key with its count and sum, computed in one pass |

Groups appear in first-seen order. A quoted and unquoted spelling of the same value share a group. Group keys are always quoted on output. Filter preserves original field spelling, including doubled quotes and embedded line breaks, and ends each output record with LF. You can pipe commands together.

```fish
$sc filter level ERROR events.csv | $sc group-sum service ms
```

## Input rules

- Comma-separated byte fields with a required header. Requested names must each appear exactly once. The parser accepts LF or CRLF, a final record without a newline, quoted commas, doubled quotes and multiline text. Bare CR outside quotes and inconsistent record widths are errors.
- Comparison is bytewise with no trimming, case folding, Unicode normalization or encoding conversion. Blank lines are records with one empty field. Empty keys are valid.
- Sums require base-10 integers with an optional leading sign. Empty values, fractions, out-of-range values and overflowing intermediate sums fail. A header without data yields zero for count or sum.
- The read buffer starts at 256 KiB and grows for long records up to 64 MiB, including the line ending or space to detect EOF. Grouping also stores each distinct key and its aggregate in memory.
- Exit status 2 indicates usage or I/O errors, 3 a missing or ambiguous column, 4 a CSV format or buffer limit error, and 5 a numeric error. Filter can emit earlier matches before a later error.

## How it works

[scan.slime](scan.slime) combines two 32-byte SIMD comparisons into each 64-bit delimiter mask. Prefix XOR tracks which separators are inside quotes. The scanner checks quote placement and CRLF boundaries, then counts fields with population counts. Only selected cells need byte ranges.

[aggregate.slime](aggregate.slime) uses an open-addressed hash table and a shared byte buffer for unique group keys. Key comparisons check the actual bytes on a hash match. It also checks integer conversions and additions. [output.slime](output.slime) batches writes. [main.slime](main.slime) handles arguments and partial records across input buffers. [native.slime](native.slime) declares Slime intrinsics and the trusted interface to POSIX I/O and memory copying.
