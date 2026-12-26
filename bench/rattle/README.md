# Slime on the Rattle benchmarks

Slime rejected **0 of 6** planted bugs before execution. All six passed
`slime check` without diagnostics and built in release mode. The five clean
tests passed. Each isolated edit then failed its targeted assertion. On all
six recordings, `slime prove` reported `still_broken` on the edited source
and `fixed` on the original.

The [independent benchmark](https://rattle.fast/Benchmarks) reports that
Rattle's prover rejected 6 of 6 with handwritten specifications and proofs.
Blood's build and lint rejected 0 of 6. Slime's replay checks a particular
recorded execution. It gives no guarantee about untested inputs.

| One change per run | What the Slime test checks |
| --- | --- |
| Lowercase percent escape | Signature of a query containing a plus sign |
| Keep leading header whitespace | Signature with a padded header value |
| Shorten padding by one byte | SHA-256 digest of `abc` |
| Rotate by 14 instead of 13 | SHA-256 digest of `abc` |
| Keep a space after the colon | Event payloads and offsets |
| Treat CRLF as two line endings | A multiline event stays together |

## Native speed

The [local run](results.json) used an Apple M5 Max on December 25, 2026
(Central), Slime at `a489b6f`, LLVM 23.1.8, and the default release target
(`apple-m1`, `-O3`). The [published results](https://rattle.fast/Benchmarks)
came from a busy Xeon W-2191B. The workloads and hardware differ, so these
columns cannot establish a speed ranking.

| Workload | Slime best | Slime median | Published Rattle best | Published Blood best |
| --- | ---: | ---: | ---: | ---: |
| SHA-256, 64 bytes | 301 ns | 324 ns | 702 ns | 675 ns |
| SHA-256, 1 MiB | 2.42 ms | 2.60 ms | 4.43 ms | 2.25 ms |
| One SigV4 request | 4.18 µs | 4.26 µs | 9.3 µs | 6.4 µs |
| 10,000 short events | 89.7 µs | 92.4 µs | 1,340 µs | 1,150 µs |
| 500 long events | 747 µs | 753 µs | 2,380 µs | 390 µs |

The page lists sizes but omits the complete timing fixtures. This adaptation
uses the following inputs and boundaries.

- Hash inputs use byte `(7 * i + 3) % 256` from the
  [Rattle signing package's tests](https://den.rattle.fast/p/aws_sigv4.html).
- Slime builds a fixed GET request with presorted fields, escapes the query,
  normalizes a header, hashes the empty body and canonical request, derives
  the signing key and returns the raw signature. It uses a dummy key and
  omits final Authorization header formatting. No network calls are made.
- Slime reads a complete buffer of LF-delimited `data:` events containing
  either `{"a":1}` or 4,096 copies of `x`. It writes joined data and end
  offsets into reusable buffers. This covers less work than the general
  [Rattle stream reader](https://den.rattle.fast/p/sse_events.html), which
  also handles metadata, incremental input and owned event objects.

All timed algorithms are written in Slime. A C driver calls the compiled
library with a monotonic clock, discards two warmup batches and times 11
batches per workload. Each sample is elapsed time divided by repetitions.
Input setup, buffer allocation by the driver and validation are outside
the timer. Node checks the hashes and signature with `node:crypto`. The
driver checks every event boundary and payload after each batch.

## Reproduce

From the repo root with the project Rust and LLVM tools on PATH and Node 22+
installed, run `node bench/rattle/run.mjs`. With this Mac's direnv setup, use
`direnv exec . node bench/rattle/run.mjs`.

The runner rebuilds the CLI, combines the three Slime sources into one
standalone module, verifies the clean control, applies each edit separately
and times the clean native library. Each run writes a fresh
`target/rattle-*/` directory with the sources, native artifacts, failure
recordings and raw JSON. The saved [results.json](results.json) remains
unchanged.
