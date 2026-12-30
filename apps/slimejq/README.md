# slimejq

Filter JSON arrays and streams of JSON records with a small, native command-line tool written in Slime. [See the three Boat benchmarks](../../bench/slimejq/).

## Build and try it

Use the compiler in this checkout. Tested on Apple silicon macOS and x86-64 Linux.

```sh
cargo build --release --locked -p slime-cli
bash apps/slimejq/build.sh
sj=target/slimejq/bin/slimejq
echo '[{"name":"oak","price":3},{"name":"elm","price":9}]' | "$sj" -r '.[] | select(.price >= 5) | .name'
printf '%s\n' '{"id":4,"level":"warn"}' '{"id":5,"level":"info"}' | "$sj" -c 'select(.level == "warn") | {event: .id, level}'
python3 -B apps/slimejq/test.py
```

Set `CPU=x86-64-v3` on a compatible Linux host to match the benchmark.

## Filter language

`slimejq [-cren] [--] FILTER [FILE|- ...]` reads zero or more files (defaulting to stdin; `-` reads stdin) and prints each result with two-space indentation by default.

- `-c` emits compact single-line JSON.
- `-r` prints top-level string results without quotes (raw bytes, including decoded `\u0000`).
- `-e` sets exit status from the last output (`1` if `false` or `null`, `4` if no outputs were produced, `0` otherwise); input/filter errors take precedence.
- `-n` evaluates the filter against a single `null` value without reading input (rejects file operands with exit `2`).
- `--help` prints usage and exits `0`. `--version` prints `slimejq 0.1.0` and exits `0`.
- Flags may be combined (e.g., `-cr`, `-cer`).

The supported pipeline has three optional steps in order (supply at least one, separated by `|`):

| Step | Example | Effect |
| --- | --- | --- |
| Iterate | `.[]` | Stream one array element or object value at a time |
| Filter | `select(.total > 0)` | Compare a top-level field with a JSON scalar using `==`, `!=`, `<`, `<=`, `>`, or `>=` |
| Project | `.`, `.name`, `{name, cost: .total}` | Return the input, one field, or an object with up to 16 distinct output labels (no trailing comma) |

Field names in filters are ASCII identifiers. Missing fields read as `null`. Escaped input keys and string values are decoded. Field lookup takes the last occurrence of a repeated key. Whole values preserve duplicate members and number spelling, so formatting may differ from `jq`. Decimal comparisons use the input digits directly. Query strings must fit in 8,191 bytes (longer filters exit `3` with a diagnostic). Nested paths, arithmetic, arbitrary `jq` programs, and additional `jq` flags are outside this subset.

### Streaming, pipes, diagnostics, and exits

- The reader uses a 256 KiB buffer (and a 64 KiB output buffer) and keeps partial values between reads. It grows up to 64 MiB only for an individual buffered value. Use `.[]` on larger arrays so elements stream in constant memory.
- Nested values are limited to 128 recursive levels. A stream can emit earlier committed results before a later record fails.
- `SIGPIPE` is ignored; broken stdout (`EPIPE`) exits `0` with no stderr. `EINTR` is retried on `read`/`write`. Slow downstream pipes apply kernel backpressure while userspace buffers stay bounded.
- Parse and type diagnostics report exact global byte offset and 1-based line/column (computed with `std.json.json_locate_offset` on the failing window).
- Exit codes: `0` success (or broken pipe), `1` falsy last output (`-e`), `2` usage or I/O error, `3` filter error, `4` malformed/oversized JSON (or empty output with `-e`), `5` incompatible input type.

## Implementation

- Uses ordinary Slime standard library modules `std.utf8.{validate_utf8_slice, unescape_json_bytes}` for UTF-8 and JSON escape decoding and `std.json.{json_locate_offset}` for error locations.
- [query.slime](query.slime) compiles the filter once (rejecting trailing commas such as `{a,}`).
- [json.slime](json.slime) validates every value (including skipped fields) and caches short key layouts safely.
- [numbers.slime](numbers.slime) scans small unsigned integers a word at a time and compares arbitrary decimals directly from digits.
- [render.slime](render.slime) writes through a 64 KiB buffer and tracks `-e` falsy state. [main.slime](main.slime) handles CLI flags, multiple files, streaming windows, and error reporting.
- [native.slime](native.slime), [linux.slime](linux.slime), and [darwin.slime](darwin.slime) declare the minimal POSIX I/O, `signal`, `errno`, and checked SIMD intrinsic boundary.
