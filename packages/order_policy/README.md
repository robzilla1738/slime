# order_policy

Shared Order Import Policy Library (`packages/order_policy`). Implements the exact Section 6 roadmap contract: checked totals, explicit Decision outcomes, streaming CSV/line parser with record number, byte range, and field error diagnostics, old-vs-new policy diffing, and C/WASM @export APIs.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`Order`, `Decision`, `LegacyDecision`, `ParseField`, `ParseErrorKind`, `ParseError`, `PolicyDiff`, `decide`, `decide_legacy`, `decision_code`, `legacy_code`, `diff_policy`, `checked_add_total`, `decide_code_ffi`, `diff_cents_ffi`, `parse_order_line`

## Usage

```sh
slime check packages/order_policy --offline
slime verify packages/order_policy --json
slime test packages/order_policy --offline --no-record --json
```
