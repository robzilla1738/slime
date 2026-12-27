# Slime 0.0.8 source conformance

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
