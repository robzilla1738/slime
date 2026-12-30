# tools/hunt

Continuous bug hunting for Slime: parser/format fuzzing, crash sweeps,
available sanitizer builds, the independent interpreter comparison, the H07
whole-program generator checks, a known-failure register, planted-fault
detection in private copies, and a private planted-review queue.

Everything here runs with Python 3.11+ standard library, Git, and the built
`slime` CLI (plus `slime-fuzz` from the H03/H07 checkout for generator and
interpreter checks). Nothing pushes to a shared branch.

## Tools

| File | Purpose |
| --- | --- |
| `hunt.py` | Runs one cycle or watches `origin/v0.1.0/integration` for new commits. |
| `parser_format_fuzz.py` | Corpus, token-soup and mutation fuzzing of `slime check` and `slime fmt`; checks crashes, panics, timeouts and formatter idempotence; shrinks failures. |
| `crash_sweep.py` | Checks every `.slime` file, synthetic adversarial inputs and CLI error boundaries for signal exits, panics, overflows and timeouts. |
| `sanitizer_run.py` | Builds and runs the C runtime suites with clang ASan+UBSan and a focused Rust crate with `-Zsanitizer=address`; records Linux-only `check_jit_asan.sh` as blocked on macOS. |
| `interpreter_compare.py` | Runs the independent Core Slime interpreter/oracle, hand fixtures, four-engine sample, trap samples, rejection samples and uniqueness audit against the pinned CLI. |
| `plant_fault.py` | Plants a compiler fault in a private local commit, builds it, runs the generator detector, records shrink output and files a failing Slime test with an owner. |
| `known.py` / `known-failures.json` | Register of every historical failure and expected skip, each with an owner and test. `match-log` exits nonzero on any untracked failure or unrecorded ignore. |
| `review_faults.py` | Plants 200 review faults of ten kinds plus 20 clean controls on local throwaway branches in a bare repo with no remote and a push-rejecting hook; writes opaque review packets; scores reviewer decisions and appends slips to `REVIEW-GUIDE.md`. |
| `tests/test_hunt.py` | Unit and control tests including planted crash detection and review scoring/isolation. |

## Quick run

```sh
python3 -B -m unittest discover -s tools/hunt/tests -v
python3 -B tools/hunt/known.py verify
python3 -B tools/hunt/parser_format_fuzz.py --slime target/release/slime \
  --repo "$PWD" --out "$OUT/parser_format" --count 1500 --workers 8 --corpus-sweep
python3 -B tools/hunt/crash_sweep.py --slime target/release/slime \
  --repo "$PWD" --out "$OUT/crash_sweep" --workers 8
python3 -B tools/hunt/sanitizer_run.py --repo "$PWD" --out "$OUT/sanitizers"
python3 -B tools/hunt/interpreter_compare.py --semantics-repo "$NEXT" \
  --slime target/release/slime --out "$OUT/interpreter" --count 120000 \
  --reject-count 10000 --backend-cases 1000 --reject-samples 10000 --workers 4
python3 -B tools/hunt/hunt.py cycle --repo "$PWD" --slime target/release/slime \
  --fuzz "$SLIME_FUZZ" --semantics-repo "$NEXT" --out "$OUT/cycle"
```

Private review queue:

```sh
python3 -B tools/hunt/review_faults.py generate --repo "$PWD" \
  --base "$(git rev-parse HEAD)" --private-dir "$OUT/review-private" \
  --packets-dir "$OUT/review-packets" --base-tree "$OUT/review-base"
python3 -B tools/hunt/review_faults.py verify-isolation \
  --private-dir "$OUT/review-private" --packets-dir "$OUT/review-packets" \
  --main-repo "$PWD" --shared-remote https://github.com/robzilla1738/slime.git
python3 -B tools/hunt/review_faults.py score \
  --manifest "$OUT/review-private/manifest.json" \
  --decisions "$OUT/review-decisions" --json-out "$OUT/review-score.json" \
  --guide tools/hunt/REVIEW-GUIDE.md
```

## Boundaries

- The review queue is private: fault branches exist only as
  `refs/heads/hunt-throwaway/*` in a local bare repository with no remote and
  a `pre-receive` hook that rejects pushes. Review packets contain only an
  opaque case id and the diff; fault metadata stays in the private manifest.
- The interpreter/generator tools come from the H03/H07/H04 checkout at
  `v0.1.0/next`; the compiler under test is built from the pinned integration
  commit and its SHA-256 is recorded in every report.
- Linux-only checks (`tools/check_jit_asan.sh`) are recorded as open on macOS;
  they are not silently skipped or counted as passed.
