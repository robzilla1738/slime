# Slimecsv benchmark method

The benchmark uses a deterministic synthetic web request log. All five queries read the same unindexed CSV with 2,000,000 data rows and eight fields. The file includes quoted commas and doubled quotes. The four level values have uneven frequencies.

| Slimecsv arguments before the filename | Expected result |
| --- | --- |
| `count` | 2,000,000 |
| `filter level ERROR` | Header and 200,810 matching records in input order |
| `sum ms` | 1,501,377,256 |
| `group level` | Counts per level |
| `group-sum level ms` | Counts and sums per level |

[corpus.py](corpus.py) builds the 129,272,293-byte file with Python's CSV writer. It computes expected counts, sums and a SHA-256 digest of filtered output directly from generated records, then verifies the file on disk. The input digest is `3a0b337f8616d9b6412a4aa5692af990f6d5f3647671065d22f6dcc9298e9892`.

## Reproduce

Run from the repository root with the built Slimecsv executable, Python 3.10 or newer with Polars installed, the native DuckDB executable and xsv. If you installed duckdb-cli through pip, pass the full path to the native executable inside the package. The command installed on PATH starts a Python launcher. The runner generates the input in `target/slimecsv/corpus` by default. Pass `--corpus DIR` for a different input directory.

```fish
python3 -B bench/slimecsv/run.py --slimecsv ./target/slimecsv/bin/slimecsv \
    --duckdb duckdb --xsv xsv --runs 12 > results.json
```

[run.py](run.py) executes DuckDB SQL and Polars lazy scans using an explicit schema. Both read `ms` as a signed 64-bit integer and other columns as text. The filter writes every column. The xsv comparison covers `count`, a field-specific anchored `search`, and `frequency`. Its statistics command computes additional metrics, so the runner omits xsv for both sum queries.

Each invocation must exit successfully. The runner compares scalar outputs and the entire filtered CSV byte for byte via exact values or SHA-256. For grouped results it checks the header and every row irrespective of order, accounting for xsv's extra field-name column. Result checks happen after the wall timer stops and include the warmups.

## Timing

Each tool runs once per query to warm the file cache, then once per measured round. The runner rotates the starting tool and reverses the rotation sequence's direction every block. Use a multiple of 12 rounds to balance positions for both three- and four-tool queries. All samples are retained.

On Linux the benchmark pins each child to logical CPU 2 when available, otherwise the first permitted CPU. DuckDB and Polars use a single worker. The parent can drain stdout on other available cores. Wall time includes process startup, input, computation, CSV output through a pipe and process exit. The Polars wall time includes Python startup and imports. A separate `polars_after_import` sample measures just schema setup, query construction, execution and output through flush inside the same process. It excludes interpreter startup, imports and teardown.

The JSON contains per-round nanoseconds in execution order, median milliseconds, tool commands, executable hashes, versions, CPU and input metadata. Load and CPU steal counters cover each measured query. The workloads test a small set of operations on one generated log with four groups. Performance can differ for other schemas, group counts, file sizes and thread settings.


## Boat build and dependencies

Use a 64-bit Linux host with x86-64-v3 support, Clang and Rust 1.100.1. On Boat we used the compiler snapshot included in the Desktop package as `reference/boat-compiler-source.tar.gz`. To use that exact snapshot, extract it in a fresh folder and copy `apps/slimecsv` and `bench/slimecsv` there under their original paths. The Slime source used on both platforms is the concatenation produced by the build script. Its SHA-256 is `49afea691c5b01391bc789f706b7c55d7d29cd67ded992aab5971458d5031e53`.

```fish
env CARGO_PROFILE_DEV_DEBUG=0 cargo +1.100.1 build --locked -p slime-cli
env SLIME=target/debug/slime CPU=x86-64-v3 bash apps/slimecsv/build.sh --emit-llvm
python3 -B apps/slimecsv/test.py
cargo install xsv --version 0.13.0 --root target/xsv
python3 -m venv target/csv-env
set py target/csv-env/bin/python
$py -m pip install polars==2.2.0 duckdb-cli==2.0.1
set db ($py -c 'import duckdb_cli, pathlib; print(pathlib.Path(duckdb_cli.__file__).with_name("duckdb"))')
for trial in 1 2
    $py -B bench/slimecsv/run.py --duckdb "$db" --xsv target/xsv/bin/xsv --runs 12 > target/boat-$trial.json
end
$py -B bench/slimecsv/summarize.py target/boat-1.json target/boat-2.json
```

The wall time for Polars includes starting Python 3.12.3. The secondary measurement starts after the Polars import. The benchmark provides a schema to both engines and requests an integer column for `ms`. Slimecsv reads the bytes directly and converts that column only for sums. Slimecsv preserves matching CSV records, while the other engines may parse and reserialize them.
