# rpc

Ordinary distributed RPC package (`packages/rpc`). Provides versioned `SRP2` framing, schema compatibility checks, bounded deadlines and child-span trace propagation, idempotency-gated retry policy, bounded deduplication with an explicit retention window, monotonic stream headers, and `@linear` explicit ownership transfer across nodes. Guarantees & explicit non-goals: - No transparent remote memory: payloads cross node boundaries by value. - No universal exactly-once delivery: at-most-one effect per idempotency key is promised ONLY within the declared retention window of the receiver. - Non-idempotent calls whose bytes may have left the client are never retried automatically (`LinkFailureKind.AmbiguousAfterSend`).

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`SRP2_HEADER_LEN`, `SRP2_SCHEMA_MAJOR`, `SRP2_SCHEMA_MINOR`, `FEATURE_REQUIRED_MASK`, `STREAM_FLAG_END`, `STREAM_FLAG_CANCEL`, `STREAM_FLAG_ERROR`, `FrameKind`, `to_u8`, `from_u8`, `SchemaVersion`, `CompatError`, `check_schema_compat`, `Srp2Header`, `CodecError`, `fnv1a_32` (+29 more)

## Usage

```sh
slime check packages/rpc --offline
slime verify packages/rpc --json
slime test packages/rpc --offline --no-record --json
```
