# Slime 0.0.8 source conformance

Both smoke and full qualification also run the [Unicode scalar and ownership](text.md)
and [exact floating-point](float.md) checks. Their results are separate from the
generated source counts. The receipt checks both evidence sets against the
same compiler used for the rest of the campaign.

Run from the checkout with a release CLI, Node 22+ and Clang. Use a new output directory each time.

```sh
node bench/v008/conformance/run.mjs target/release/slime target/conformance-smoke --smoke
node bench/v008/conformance/run.mjs target/release/slime target/conformance-full
```

The runner copies the input CLI, records its SHA-256 and uses that copy for all invocations. `SLIME_CONFORMANCE_JOBS` controls concurrency (1–32, default 6). `CC` selects a compatible C compiler. Keep the full run separate from timed benchmark trials.

- Smoke checks 24 generated positive functions and eight negative source files. Full mode checks 100,000 and 10,000 respectively. Both retain four hand-scored integer and text cases plus two moved-handle rejection cases. Run the [0.0.7 campaign](../../v06/conformance/v007-cross-backend.mjs) separately to preserve historical coverage, including floating-point edge cases.
- SHA-256 deduplication uses the source body before generated function names, call-site arguments and expected values. Distinct source programs can still be semantically equivalent. Six source families include signed arithmetic, generic higher-order calls, struct aliases, mutable slices, field loans and owned returns. Each positive function gets one input per campaign. Batches contain up to 128 functions.
- JavaScript calculates the expected output independently using exact bounded integer operations. VM and JIT run individual expected-value guards inside each batch. A nonzero guard returns the first mismatch index and triggers an isolated invocation. Native C consumers and Wasm callers return each individual value directly. Results from every supported backend must agree with the expected value.
- Each rejected program gets a fresh checker process. Require exit 1 plus a matching diagnostic code and source line. This distinguishes an intended rejection from an unrelated parse error or process crash. Negative checks are separate from backend executions.

Inspect `report.json` for unique counts, timings, compiler identity and corpus digest. Inspect `group_N.json` alongside `group_N.slime` for inputs, expected values and generated source. `rejections.jsonl` contains accepted rejection checks and the per-slot negative files preserve a failed case. The runner stops on errors. An absent report or a smoke verdict cannot qualify a full run.

After the run, use `python3 -B bench/v008/conformance/audit.py target/conformance-full` or add `--smoke` for the smoke directory. This independent checker reconstructs inputs and answers with Python integers, verifies that the Slime source contains the corresponding guards and functions, reconstructs source order from the seed, checks rejection categories and validates the compiler and corpus digests. It checks evidence consistency only. Running the actual compiler campaign is still required.

## Rotating million-case run

Choose and record a different decimal seed (1 through 4294967295) before each campaign. Reuse the original seed to investigate a failure. A date in YYYYMMDD form works for one daily run. The fixed qualification campaign above always uses its original seed and counts.

```sh
node bench/v008/conformance/run.mjs target/release/slime target/rotation-20261227 --million 20261227
python3 -B bench/v008/conformance/audit.py target/rotation-20261227 --million 20261227
```

This opt-in run checks 1,000,000 distinct generated positive function bodies, 10,000 rejected programs and the curated controls. It retains intermediate builds for each batch. Allow multiple gigabytes of free space. Four backends exercise each positive function on one generated input. The six templates still limit what this campaign can establish. Count uniqueness within each run. Never sum distinct counts across seeds without deduplicating the sources.

All three modes keep the VM and JIT guard results, each native and Wasm result and the diagnostic locations reported for negative tests. A batch missing its observations is incomplete. Use the matching revision of the auditor for older evidence.

## Floating point, text, aggregate and trap checks

The smoke and full commands both run [edges.slime](edges.slime). For a development check with an existing debug CLI, use a fresh output path and run both commands from the repository root.

```sh
node bench/v008/conformance/run.mjs target/debug/slime target/conformance-dev --smoke
python3 -B bench/v008/conformance/audit.py target/conformance-dev --smoke
```

The additional module has nine exported probes with 20 successful calls and four expected traps per backend. The six nearby invalid modules each change one fragment of that same checked source. These add seven source records and 96 backend executions. Separate inputs to a function never count as new programs. The smoke totals are 45 unique source records and 208 executions. Full totals are 110,013 and 400,112. Existing generated and historical curated counts remain separate in the report. The new counts are under `edges`.

| Area | Independent expectation |
| --- | --- |
| Floating point | Nearest-even rounding around 2²⁴ and 2⁵³. Compare binary32 bits or the high word of binary64 after subtraction. Classify signed zero, a quiet NaN, infinity, the least positive subnormal and a normal number. |
| Text | Return an owned string after appending multibyte characters. Check the weighted sum of its UTF-8 bytes in order and the byte length on the successful assertion path. |
| Aggregates | Return a nested record, copy it, update one nested field and check both records through a weighted sum on positive and negative inputs. |
| Runtime failures | Check assertion, division by zero, out-of-bounds indexing and propagation of a child-task panic. Invoke the same probes successfully on other inputs. |
| Static errors | Require exit 1 and exactly one diagnostic with the expected severity, code, line and column for each mutation. Reject missing or extra diagnostics. |

`edges.json` contains the per-backend observations and complete checker diagnostics. VM and JIT run individual calls. A release C consumer links the repository task runtime for native values. Native traps use isolated `slime run --backend native` processes. VM, JIT and native must report the correct named trap and numeric code. VM and JIT must also retain the child assertion cause. Each Wasm call starts with a new instance. Its observable trap is `unreachable`, which does not distinguish causes. These cases exercise owned text at a trap boundary but cannot establish leak freedom.

The Python audit rebuilds the expected bit patterns, byte sums and record values, checks all observations against them, and compares the source and mutations with the current fixtures. Keep the compiler and repository revision with the evidence. Reports predating these cases require the auditor from their original revision.

## Standalone generated records, binary32 and UTF-8

Both qualification modes now run the mixed corpus alongside the original suite. Receipt verification repeats the independent audit and requires the same compiler. To run just this corpus, use Node 22+, Clang, Python 3 and a fresh output directory. Omit `--smoke` from both commands for the full corpus.

```sh
node bench/v008/conformance/mixed.mjs target/release/slime target/conformance-mixed --smoke
python3 -B bench/v008/conformance/mixed_audit.py target/conformance-mixed --smoke
```

| Mode | Distinct passing modules | Rejected variants | Backend calls |
| --- | ---: | ---: | ---: |
| Smoke | 2 | 2 | 344 |
| Full | 24 | 24 | 4,020 |

These are separate counts from `run.mjs`. Each generated source exports two probes. The full corpus rotates through all six field orders for a mixed integer and binary32 record. The first probe copies a returned record, edits two fields and combines original and edited values. Compare exact result bits with rounding after each operation. The second returns the length and every three-byte chunk of a dynamically assembled UTF-8 string through separate calls, including chunks across code point boundaries. Each variant removes mutability and must produce exactly two E0405 errors at the assignments.

The runner exercises VM, JIT, release C object code and release Wasm. It saves the compiler copy, generated sources, diagnostics, calls and observed values under the output directory. The audit pins the source digests and recomputes expectations from the source with Python binary32 packing and UTF-8 encoding. It checks saved evidence only. To reproduce a discrepancy, retain the output directory and inspect the named module, function and argument. The generated floating values are finite and normal. See the fixed probes above for special values and traps.

## Channels and effect-only parallel loops

Use a fresh output directory for each run. For the short check add
`--smoke` to both commands.

```fish
set cli target/release/slime
set trial (mktemp -d)
python3 -B bench/v008/conformance/channels.py --slime $cli --out $trial/channels
python3 -B bench/v008/conformance/channels_audit.py --slime $cli --out $trial/channels --self-test
```

Every probe combines atomic effects in an empty and a nonempty parallel
range, an empty queue, a later delivery, a task join and two items drained
in FIFO order after close. The bounded program runs on VM, JIT, native and
freestanding Wasm. The second program uses a rendezvous to coordinate the
producer and consumer. It runs on JIT and native. VM execution and Wasm
compilation must explicitly refuse parked waits with `E0426`.

Four smoke probes or 64 full probes run per supported path. Count their
outputs separately from distinct source files. The offline audit checks
the reviewed source hashes, web exports, binaries, compiler and transcripts
against independent calculations. Its negative controls alter copies in
memory. These cases check observable semantics. They cannot show which
thread ran first or establish a bound on scheduling latency.

## VM callback scaling

```fish
python3 -B bench/v008/conformance/preflight.py --before /path/to/previous/slime --after /path/to/candidate/slime --out target/retain-comparison
```

Compare release compilers on one host. The driver starts a new VM process
for each observation and includes parsing and lowering. It runs the
[same ten retention passes](retain.slime) alone and with 2,000 unrelated
functions. After a warmup pair it alternates arm order over ten measured
pairs per program. Each pass increments the surviving rows and removes
any value reaching 10,001. Every invocation must print 9,991. The report
records all observations, including warmups. This local scaling diagnostic
has no release threshold.

## Generated boundary cases with multiple inputs

Run this independent addition to the fixed corpus on one release CLI.

```sh
python3 -B bench/v008/conformance/boundary_test.py
python3 -B bench/v008/conformance/boundary.py target/release/slime target/boundary
python3 -B bench/v008/conformance/boundary.py target/release/slime target/boundary --verify
```

The full run uses two fixed seeds and 16 generated programs. Each program
has 48 calls split among signed division and remainder on nested records,
bounded shifts, slices including the empty prefix, and binary32 halving
including signed zero, subnormals, infinity and NaN classification.
The reference uses integer arithmetic and Python binary packing. Native,
Wasm, VM and JIT must match all 3,072 results. Each program has a companion
with an immutable accumulator. Require E0405 at the compound assignment.
Smoke keeps the first program of each seed and 384 results. The verifier
regenerates the sources, call order and expectations, and checks the
compiler digest. These are finite cases and do not establish trap reasons.
