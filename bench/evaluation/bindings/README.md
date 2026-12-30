# Immutable evaluation bindings

Bindings add a frozen external artifact's hash to the register without editing
`register.json`. They are written once and never replaced.

- `exam-v010.json` is pending H05. When H05 freezes `exam/v010/`, call
  `custody.bind_exam` with its manifest and private hidden-test directory, then
  commit the resulting binding here. The binding records the manifest SHA-256,
  hidden tree SHA-256, frozen rules digest, independent custodian and freeze
  timestamp.
- `r02-failure-holdout.json` is reserved for R02's private holdout.

No hidden test content or personal path may appear in a binding.
