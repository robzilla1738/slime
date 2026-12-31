# retry_backoff

Pure `@copy` deterministic exponential backoff and circuit breaker.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 2 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`BreakerState`, `CircuitBreaker`, `new`, `allow`, `record_success`, `record_failure`, `backoff_delay_ms`

## Usage

```sh
slime check packages/retry_backoff --offline
slime verify packages/retry_backoff --json
slime test packages/retry_backoff --offline --no-record --json
```
