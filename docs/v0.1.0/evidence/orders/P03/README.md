# P03 · Check an upgrade before writing it

[Brief](../../../work/P03.md) · [Executable campaign](../../../../../bench/v010/upgrade/prove.py)

Build `9a95769b05bd8f927591374d4e9be244f5a53917` on integration `6788a5b27a52cc5809d277e7c8baacfcb5461771`. Apple M5 Max, arm64 macOS 27.3.1, rustc 1.100.1, Clang 23.1.8, Python 3.15.3. Local debug CLI with symbols and incremental builds disabled. SHA-256 `ea17cd0ac1447745cc849973d3dc75bd182b510e4e85986abe31992b4c5a9555`, 146,892,240 bytes. Paths in this recipe use a dedicated Cargo target directory. Build paths can affect the digest.

## Replay and reversal

Run a comparison with any number of consumers. Use one direct path dependency for an edit. Plan and apply both recompile and replay the edited consumer in memory. Omit the edition option to keep the existing edition. Exit 3 blocks a breaking upgrade. A malformed history, unsupported baseline or unverifiable edit fails closed.

```fish
slime upgrade-diff OLD NEW --consumer APP --history requests.jsonl --json
slime upgrade-diff OLD NEW --consumer APP --plan --edition 0.5 --json
slime upgrade-diff OLD NEW --consumer APP --history requests.jsonl --apply --edition 0.5 --json
slime upgrade-diff APP --restore DIGEST --json
```

Use the returned `proposal.restore` digest for reversal. Retain the local `.slime-upgrade-DIGEST.json` privately. It contains full before and after text. Apply rechecks content digests and the installed graph. Each file is replaced individually with rollback on a reported failure. An interruption between files may require restore. Restore verifies the journal digest, path and current bytes, and refuses later edits. Avoid concurrent writers. The edit path supports single-line direct path entries, ordinary source files, and matching existing unsigned locks. It leaves absent locks absent. Signed registry constraints remain enforced. The existing vendor `--repin` is a preview.

Each JSONL line describes one explicit invocation. The first example accepts only the exact stated replacement result. The second replays one input from task zero.

```jsonl
{"id":"n1","package":"counter","function":"count","args":["u32:7"],"expect":"u32:7","wanted":"u32:8"}
{"id":"t1","package":"counter","function":"tick","args":[],"expect":"u64:5","calls":[{"task":0,"cap":"Clock","method":"now_ns","args":[],"result":"u64:5"}]}
```

Use unique IDs, MIR names and explicit unit, bool, i32, i64, u32, u64, f32 or f64 scalars. Optional `stdout` defaults to empty. Optional `max_steps` and `max_peak_bytes` bound the baseline and candidate. Any higher observed VM memory peak still blocks. Results, call arguments and wanted values compare bitwise. An added call cannot consult the live host. The report groups differences by target, function, cause and wanted status and retains the first ID and count. Only an exact requested result qualifies as wanted. A deployment can require exit zero. Downstream tests with a fixed clock tape or release guard keep their checks. Quantified tests require concrete recorded inputs. Secret-bearing, foreign-call and fast-math modules cannot use this deterministic VM replay. This input format covers typed calls, not arbitrary historical binary recordings.

## Reproduce

With a populated Cargo cache, Rust stable and LLVM 23 on PATH, run from the repository root. On macOS the Rust toolchain's lib directory was on DYLD_FALLBACK_LIBRARY_PATH.

```fish
set -gx CARGO_PROFILE_DEV_DEBUG 0
set -gx CARGO_INCREMENTAL 0
set -gx CARGO_BUILD_JOBS 1
set -gx CARGO_TARGET_DIR "$PWD/target/p03"
set -gx SLIME "$CARGO_TARGET_DIR/debug/slime"
cargo test --locked --offline -p slime-cli --test p03_replay --test upgrade
cargo test --locked --offline -p slime-pkg --test p03_index --test p03_ownership --test upgrade
cargo clippy --locked --offline -p slime-pkg --lib --test p03_ownership --test p03_index --no-deps -- -D warnings
cargo clippy --locked --offline -p slime-cli --test p03_replay --no-deps -- -D warnings
"$SLIME" --help | cmp - crates/slime-cli/tests/golden/help.txt
"$SLIME" completions bash | cmp - crates/slime-cli/tests/golden/commands/completions/output.txt
"$SLIME" upgrade-diff --help | cmp - crates/slime-cli/tests/golden/commands/upgrade_diff/help.txt
pushd crates/slime-cli/tests/golden/commands/upgrade_diff/fixtures
"$SLIME" upgrade-diff ok.slime --json | cmp - ../json.txt
popd
shasum -a 256 "$SLIME"
wc -c "$SLIME"
/usr/bin/time -lp python3 -Bu bench/v010/upgrade/prove.py --slime "$SLIME"
```

For the failing control run in a separate checkout at `773daa0a2bdb177a9bd16792a7c53869c9c87335`.

```fish
cargo test --locked --offline -p slime-pkg --test p03_ownership
```

The old comparator reported an empty change set for a return loan widened from the first parameter to either of two parameters. The new comparator rejects the widening and accepts narrowing on both targets. A same-output vector change from capacity 4 to 70 increased charged VM peak from 80 to 1,400 bytes. The new check blocked it. Two signed fixture releases were published only to an isolated temporary test index. The log and installation pins verified, the same consumer compiled against both signed releases, and the original signed lock remained byte-identical.

## Results

- 10 package tests and 8 CLI tests passed. Both focused strict Clippy commands passed. Four byte comparisons checked actual executable output. Commit `8e70db63` adds the new upgrade options to help and completions. The original single-path help and JSON match unchanged. A separate binary-wide strict Clippy attempt on this isolated base reported a pre-existing collapsible match at `v05_cli.rs:416`.
- The real Slime Importer passed four tests before, after and following reversal of an Order Policy upgrade. Preview left the app untouched. Native and web VM graphs contributed eight downstream checks each time the proposal ran. The applied manifest and lock both changed. Restoration matched every tracked byte.
- A simulated 24-hour Order Service history contains 2,880 saved invocations at 30-second intervals, alternating deadline decisions with four order outcomes. Each of 40 different versions replayed the day on both target graphs with up to eight workers. All 20 incorrect changes were detected, each affecting 360 results per target. All 20 equivalent changes passed. Slowest day **0.143 seconds** against a 60-second ceiling. All 40 took 4.593 seconds.
- Ten real repository packages supplied 100 staged version transitions. The harness exposes 70 existing API implementations successively and applies and restores each compatible change through the CLI. It separately changes an observed result, removes the called function and adds a Clock requirement in each package. All 30 breaks blocked writes for the expected reason. No false positives. Versions and requests were generated locally. These samples do not represent 100 historical published releases or customer traffic.
- Total campaign wall time 20.11 s, user 22.91 s, system 1.45 s. The macOS time tool reported maximum RSS 50,020,352 bytes for this invocation. VM budget peaks above use Slime's allocator accounting.

The focused measurements contribute to A01, A02, A03, A21, A24 and A26 only within the tested scope. Independent review is pending. Cross-engine and full corpus conformance, release sizes and growth (A15/A16), peer measurements (A19/A25), physical hosts and independently maintained deployments remain separate release work. No full gate or release qualification is claimed.
