# First-Use Task — Rust Developer (`rust_dev`)

You are coming from Rust. In Slime:
- `@linear` marks a must-consume resource token (similar to linear types without `Drop`!). Every path (including early returns and `Err`) must consume it explicitly.
- Effects appear in `uses { ... }` instead of implicit ambient OS access.
- Errors flow as plain values via `Result<T, E>` (no exceptions, no panics).

## Goal

Fix `process_job` in `broken.slime` so that:
1. The `@linear JobToken` is **always** consumed on both success and failure (`finish` vs `abort`).
2. `bytes > max_bytes` returns `Err(JobError.TooLarge)` **without** dropping the token unconsumed.
3. Do not modify `verify.slime`.

## Commands

```sh
slime check broken.slime --grouped --json
slime test fixed_plus_verify.slime --offline
```
