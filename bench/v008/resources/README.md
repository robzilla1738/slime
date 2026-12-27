# Dispatch resource ledger

Run in a checkout with a release CLI, Python 3.11+, uv, Node, LLVM tools on PATH and platform native build prerequisites. The scripts pin psutil. Use a new output directory. The ledger builds private copies of the native server and browser bundle and leaves the artifacts, symbol inventory, served dataset, database and report there.

```fish
uv run --script bench/v008/resources/ledger.py target/release/slime target/dispatch-ledger
uv run --script bench/v008/resources/audit.py target/dispatch-ledger
```

If you built the incident demo, add `--proof target/dispatch/proof.json` to the first command. This includes the actual retained case and measured proof fields in the browser budget.

The [profile](profile.toml) defines two download ceilings, stretch targets and an idle CPU guard of 5% of one core for this local test. The report records the revision, dirty flag, hashes of the staged inputs and actual CLI. A dirty revision alone cannot reproduce these bytes.

- Native download counts a stripped executable compressed with gzip level 9. The ledger measures it after signing on macOS. Direct dynamic dependencies outside the system allowlist fail. On Linux include SQLite in the stripped executable with `--sqlite-archive /path/to/libsqlite3.a`. The ledger stages and hashes the archive, passes the staged absolute path to the compiler via `SLIME_SQLITE_ARCHIVE` and verifies the SQLite definition and direct dependencies. Use matching SQLite development headers. Comparisons require identical archives. The inventory rejects matching recorder, GPU, TLS, planner and profiler symbols in the unstripped binary. Absent names alone cannot exclude inlined code.
- Installed size uses logical file lengths. Reported storage includes the database after shutdown. Unstripped code, compiler, generated bindings, shaders, symbols and support files are separate build artifacts. The standalone HTML embeds its loader, Wasm, JS and shader. Count it once. The native service generates its fixture at startup. The report also shows the combined cost of HTML and the uncompressed connected-client points payload.
- File ranges exclude memory-only sections. Headers, alignment, signing metadata and other uncovered ranges are marked unknown. Each byte belongs to one range. Section membership cannot establish a source-level cause.
- Startup runs from launch through the first health response against a fresh large database. CPU time sums user and system time at readiness. Idle sampling precedes the active workload. Activity includes reading 100,003 points and five full-radius reservations with answers checked by independent integer ranking and a subsequent database read. The client calculates each answer between requests.
- Sampling includes the service PID and recursive descendants. The driver, compiler and shell stay outside the tree. Peak sums simultaneous RSS samples. Shared pages can appear multiple times. Linux additionally reports proportional set size. macOS leaves PSS unavailable. Sampling can miss short peaks and children. Inspect timestamps and the longest gap.
- Required missing counters, excessive sample gaps, changing tree membership and incomplete workloads prevent a pass. Measurement errors leave an inconclusive report when possible. Known violations fail. Stretch misses remain visible independently. The audit recomputes sizes, validates contiguous section ranges, checks receipts and real child discovery and injects missing data, a busy worker, an oversized download, an unbudgeted dependency and a TLS symbol.

This local check cannot qualify a quiet host, establish a pinned baseline delta or measure scoped allocations, energy, device memory or browser RSS. Preserve the evidence with any published figures.

## Compare two audited runs

Supply two complete output directories built from clean checkouts and the full
Git revision you picked as a baseline. Use the same host, system version, dataset
and profile. Include proof in both bundles or neither. For a feature introduced
in 0.0.8, pin an earlier working Dispatch build and identify it explicitly.
The 0.0.7 repository baseline predates this workload.

```fish
uv run --script bench/v008/resources/compare.py target/baseline target/candidate --pin (git rev-parse 8937260)
uv run --script bench/v008/resources/test_compare.py
```

The comparator checks both ledgers and the saved input files, reports compressed
download and process-tree RSS deltas, and breaks native file changes down by
section. A rise greater than 5% returns REVIEW (exit 1). A failed audit or
incomparable input returns INCONCLUSIVE (exit 2). Underlying absolute-limit
failures still block the release. Inspect the original reports for those failures.
A clean comparison describes two observations. Establish reproducibility before
assigning a cause. Platform strings alone cannot establish the physical host.

The standalone audit verifies the stored verdict against the raw measurements.
A verified resource miss prints the recomputed failure summary and exits 1.
An inconsistent summary or unsupported input exits 2. Only a pass can enter
the baseline comparison. See the [local review](../verify/local.md) for
combining these results with other checks on the same revision.

## Self-contained Linux build

The dynamic profile still requires every linked library to be on the
profile's system list. On Linux x86-64, a fully provisioned alternative is
a static position-independent executable. Supply the target's SQLite archive
and a toolchain with static libc, libm, compiler support libraries and
static PIE startup objects.

```sh
python3 -B bench/v008/resources/ledger.py target/release/slime target/dispatch-static \
  --static-pie --sqlite-archive /usr/lib/x86_64-linux-gnu/libsqlite3.a
python3 -B bench/v008/resources/audit.py target/dispatch-static
```

The ledger retains the Clang invocation in the output's `native-link`
directory. Only the server receives the static link settings. All linked
code counts toward the existing download budget. SQLite must define
`sqlite3_open_v2` inside the program. An empty dependency list requires
an ELF inspection tied to the exact shipped bytes. The audit repeats the
inspection on both files and rejects an interpreter, dynamic library
dependencies or unresolved dynamic imports. It also reruns the existing
failure controls. Compare only builds made with the same link mode.
