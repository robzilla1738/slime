# Independent single-file diagnostic comparison

I reviewed `a953d2591d0458b2129dfedf8a69d1058df33b03` in a detached
checkout on macOS ARM64 with two Cargo jobs and the default debug worker
stack. None of the Slime inputs were executed.

The control constructs a fresh editor database, adds a file with the
given edition and target, reads its diagnostics and appends unresolved
imports in the same order as the original CLI. The test requires exact
equality of the complete ordered diagnostic records, including labels,
notes, help and replacement suggestions, against `SlimeDb::check_once`.

Both editions passed all 30 independent comparisons apiece. Each set
covered 17 native repository files across applications, examples, CLI
fixtures, packages and six standard library modules. Four GPU files
were also checked for Web and again on native after truncating the last
body. All truncations produced errors. The remaining five cases per
edition checked the following outcomes.

- Two unresolved imports produce exactly two E0211 diagnostics.
- A misspelled local still yields a suggestion before an unresolved import.
- W0101 appears for interpolation only in edition 0.4.
- Embedding the existing Cargo manifest is clean.
- Embedding a missing file yields E0333.

The original 18 comparisons passed too. The reviewed branch skips
fingerprints and reuse caches on the fresh database. Existing diagnostics
still trigger index construction. Unresolved imports are appended later
from HIR and do not require the navigation index.

```sh
cargo test --locked -p slime-db --test r18_single_file_review \
  --test r18_check_once -- --test-threads=1
cargo clippy --locked -p slime-db --test r18_single_file_review --no-deps -- -D warnings
```

These checks cover single-file diagnostic parity. They do not measure
performance or replace the package and incremental editing campaigns.
