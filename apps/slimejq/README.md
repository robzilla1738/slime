# slimejq

Filter JSON arrays and streams of JSON records with a small, native command-line tool written in Slime. [See the three Boat benchmarks](../../bench/slimejq/).

## Build and try it

Use the compiler in this checkout. Tested on Apple silicon macOS and x86-64 Linux. The compiler includes the native byte comparisons used by the scanner.

```fish
cargo build --release --locked -p slime-cli
bash apps/slimejq/build.sh
set sj target/slimejq/bin/slimejq
echo '[{"name":"oak","price":3},{"name":"elm","price":9}]' | $sj -r '.[] | select(.price >= 5) | .name'
printf '%s\n' '{"id":4,"level":"warn"}' '{"id":5,"level":"info"}' | $sj -c 'select(.level == "warn") | {event: .id, level}'
python3 -B apps/slimejq/test.py
```

The examples print `elm` and `{"event":4,"level":"warn"}`. Tests use jq as an independent reference. The program runs without jq. By default the build tunes the binary for this computer. Set `CPU=x86-64-v3` on a compatible Linux host to match the benchmark.

## Filter language

`slimejq [-cr] [--] FILTER [FILE|-]` reads one file or standard input. It prints each result with two-space indentation by default. Use `-c` for compact output or `-r` to print string results without quotes. These flags can be combined.

The supported pipeline has three optional steps in order. Supply at least one, with a pipe between steps.

| Step | Example | Effect |
|---|---|---|
| Iterate | `.[]` | Read one array element or object value at a time |
| Filter | `select(.total > 0)` | Compare a top-level field with a JSON scalar using `==`, `!=`, `<`, `<=`, `>` or `>=` |
| Project | `.`, `.name`, `{name, cost: .total}` | Return the input, one field or an object with up to 16 distinct output labels |

Field names in filters are ASCII identifiers. Missing fields read as null. Escaped input keys and string values are decoded. Field lookup takes the last occurrence of a repeated key. Whole values preserve duplicate members and number spelling, so formatting may differ from jq. Decimal comparisons use the input digits directly. Query strings must fit in 8,191 bytes. Nested paths, arithmetic, arbitrary jq programs, additional jq flags and multiple file operands are outside this subset.

The reader uses a 256 KiB buffer and keeps partial values between reads. It grows up to 64 MiB for an individual buffered value, including its delimiter and any trailing whitespace needed to finish parsing. Use `.[]` on larger arrays so each element can be processed independently. Nested values are limited to 128 recursive levels. A stream can produce results before a later record fails. The CLI returns 0 on success, 2 on usage or I/O errors, 3 on filter errors, 4 on malformed or oversized input and 5 on an incompatible input type.

## Implementation

- [query.slime](query.slime) parses the filter once and assigns a slot to each unique key.
- [json.slime](json.slime) validates values, including fields the query skips. It stores requested fields as spans into the read buffer. For repeated object layouts it checks the exact bytes of each cached short key including its closing quote. A miss falls back to ordinary key lookup.
- [numbers.slime](numbers.slime) scans small unsigned integers a word at a time. Signed numbers, fractions and exponents use the full decimal parser.
- [render.slime](render.slime) emits results through a 64 KiB buffer. [main.slime](main.slime) handles CLI options, input windows and iteration.
- [native.slime](native.slime) declares the trusted OS and memory boundary. Raw addresses must stay within the lifetime and bounds of their buffers. The compiler provides checked unaligned loads and 32-byte equality and less-than masks. The app uses POSIX file calls and memory copying. No other language implements the JSON processing.
