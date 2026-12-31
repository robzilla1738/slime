# queue

Ordinary Slime durable queue package (`packages/queue`): at-least-once delivery with visibility timeouts, priority ordering, explicit ACK/NACK with capped exponential backoff, dead-letter queue (DLQ), idempotent deduplication keys, poison-pill quarantine, and exposed semantics.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`QueueSemantics`, `default_queue_semantics`, `MsgState`, `QueueMsg`, `EnqueueResult`, `retry_backoff_ms`, `DurableQueue16`, `new`, `enqueue`, `dequeue`, `ack`, `nack`

## Usage

```sh
slime check packages/queue --offline
slime verify packages/queue --json
slime test packages/queue --offline --no-record --json
```
