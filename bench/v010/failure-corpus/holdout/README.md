# R02 private holdout

This directory is a **separate private holdout** for the failure corpus.  It is
not part of `../manifest.json`, is never included in the public counts, and is
loaded only when the runner is asked explicitly with `--holdout`.

- **Custodian:** independent reviewer / project owner (not the R02 author).
- **Cases:** unseen ownership invalid/valid pairs that are not byte duplicates of
  any public fixture and do not reuse the supplied report programs.
- **Expected results:** frozen in `manifest.json` (diagnostic, span for rejected
  cases; check, output, and final state for accepted cases), sealed by
  `SHA256SUMS`.
- **Custody rule:** implementation agents must not read this directory while
  repairing the compiler.  Before this branch is used to score work, the
  custodian should move the holdout out of builder workspaces; committing it on
  the review branch lets the independent reviewer reproduce the seal.

True privacy against a public Git reader requires the custodian to keep the
holdout outside the public repository.  This directory is the sealed copy for
review; the public manifest and default runner treat it as separate.
