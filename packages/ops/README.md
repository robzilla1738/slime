# ops

Standard service operations primitives (`packages/ops`). Pure, capability-free building blocks shared by native processes, small containers, and request-driven hosts: - W3C Trace Context (`traceparent`) validation, formatting, and child spans. - Health and readiness state machine with dependency degradation & drain. - Restart supervision policy with bounded exponential backoff & breaker. - Structured JSON log formatting with default sensitive-key redaction. - OpenMetrics/Prometheus label escaping and bounded cardinality tracking. - Typed service configuration and explicit host provider validation.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`TRACEPARENT_LEN`, `TRACE_FLAG_SAMPLED`, `REDACTED_VALUE`, `TraceContext`, `TraceError`, `parse_traceparent`, `format_traceparent`, `child_span`, `ServicePhase`, `DependencyStatus`, `evaluate_readiness`, `readiness_http_status`, `liveness_http_status`, `SupervisionPolicy`, `RestartDecision`, `decide_restart` (+7 more)

## Usage

```sh
slime check packages/ops --offline
slime verify packages/ops --json
slime test packages/ops --offline --no-record --json
```
