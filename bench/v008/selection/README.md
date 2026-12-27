# Generated watch and selection differential

From the repository root, use a fixed CLI binary throughout the run.

```fish
cargo build --locked --release -p slime-cli
node bench/v008/selection/run.mjs target/release/slime 1000 8401 > target/selection-8401.jsonl
```

Arguments are the executable, edit count and unsigned 32-bit seed. The first record is a baseline, so 1,000 edits yield 1,001 comparisons. Each line identifies the edit and SHA-256 of the changed file. The final record includes the executable digest, number of restarts, expected failing test results, diagnostic generations, test executions and reused results. A mismatch exits nonzero and reports a temporary directory, seed and revision for reproduction.

Each generated package has a changing graph of 6–12 function calls rooted in a dependency, an embedded data file and an independent constant test. The driver computes each expected value and the set of descendants affected by a changed private function. It changes the input and dependency while failures are present, restores them in stages, introduces a type error, shifts source locations and undoes edits. All saves replace an actual file. A forced watcher restart between selected edits checks the next generation against the same staged inputs.

The resident `test --watch --reuse` process and a separate `test --fresh --all` process use distinct working directories and cache roots. Every generation must agree on ordered test names, pass/fail results and errors, or on the complete diagnostic array. The runner also checks the predicted failure set and rejects any reused failed result.

This extends the [selection campaign](../../v06/selection/README.md). The restart occurs between completed generations. Keep the existing interruption and corruption checks for writes in progress, and run full CI for release qualification.

## Mixed histories

Run ten independent 10,000-edit sessions from the repository root. Adjust concurrency to keep the host responsive. The runner verifies the compiler digest before and after, rejects missing generations, and reports only after all histories finish. Each history deliberately crosses restart boundaries. It does not measure uninterrupted daemon memory growth.

```fish
python3 -B bench/v008/selection/campaign.py target/release/slime target/mixed-history --jobs 3
```

### Rechecking saved observations

Each edit records the fresh and selected failure names, the complete test
name set and the reused names. For a diagnostic it records both lists of
diagnostic codes. During receipt verification the Python checker regenerates
the files from the seed, walks each dependency path, and recomputes their
hashes, failing tests, restart generations and execution totals. It checks
each mixed-history report entry against its underlying trace. The live
driver still compares complete errors and diagnostic objects. The saved
summary alone cannot establish their contents.

Each trace also records the selected watcher's revision token and a SHA-256
snapshot of the two manifests, two Slime sources and embedded asset. The
driver reads those inputs on disk in both workspaces. The independent
verifier derives the snapshot from the seed and checks that each token
corresponds to one snapshot and each restored snapshot returns to its
original token. Tokens include absolute paths, so this tests consistency
within a run. It does not reconstruct the watcher's token from scratch.

A test can reuse only a pass in the preceding completed plan with the same
generated dependency chain. Restoring a failed test requires executing it.
A compile-time diagnostic publishes no plan, so undo may still reuse the
last successful observation. Use the verifier from the recording revision
for earlier traces without these fields.
