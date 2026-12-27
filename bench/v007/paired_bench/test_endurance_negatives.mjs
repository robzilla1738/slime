#!/usr/bin/env node
// Negative-case self-test for run_endurance_2h.mjs evaluateEndurance().
// Proves missing telemetry, missing 429/503/disconnects, failed recovery,
// startup-skewed receipt sampling, FD leaks, and RSS growth can never pass.
import assert from "node:assert/strict";
import { evaluateEndurance } from "./run_endurance_2h.mjs";

function baseInput() {
  return {
    samples: [
      { phase: "measured", window_index: 0, rss_bytes: 20_000_000, os_threads: 5, open_fds: 28, active_connections: 16 },
      { phase: "measured", window_index: 1, rss_bytes: 20_500_000, os_threads: 5, open_fds: 28, active_connections: 16 },
    ],
    quietBaseline: { rssBytes: 20_000_000, osThreads: 5, openFds: 12, activeConns: 0 },
    quietEnd: { rssBytes: 20_500_000, osThreads: 5, openFds: 12, activeConns: 0 },
    totals: { overload_429: 12, overload_503: 4, disconnect_probes: 8, unexpected_errors: 0 },
    recoveryEvents: [
      { kind: "disconnect_storm", recovered: true },
      { kind: "overload_burst", recovered: true },
    ],
    receiptSamples: [
      { id: "1", body: "{}", window_index: 0 },
      { id: "2", body: "{}", window_index: 1 },
    ],
    integrityOk: true,
    shopChecks: [{ check: 1, ok: true }],
  };
}

// Positive control
const ok = evaluateEndurance(baseInput());
assert.equal(ok.verdict, "pass");
assert.equal(ok.passed, true);
assert.deepEqual(ok.inconclusive_reasons, []);

// (a) Missing each required telemetry field -> inconclusive (never pass)
for (const field of ["rssBytes", "osThreads", "openFds", "activeConns"]) {
  const inp = baseInput();
  inp.quietEnd[field] = null;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "inconclusive", `expected inconclusive when quietEnd.${field}=null`);
  assert.equal(res.passed, false);
  assert.equal(res.checks.telemetry_complete, false);
}
for (const field of ["rss_bytes", "os_threads", "open_fds", "active_connections"]) {
  const inp = baseInput();
  inp.samples[1][field] = null;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "inconclusive", `expected inconclusive when sample.${field}=null`);
  assert.equal(res.passed, false);
  assert.equal(res.checks.telemetry_complete, false);
}

// (b) overload_429 == 0 -> inconclusive
{
  const inp = baseInput();
  inp.totals.overload_429 = 0;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "inconclusive");
  assert.equal(res.passed, false);
  assert.equal(res.checks.overload_429_observed, false);
}

// (c) overload_503 == 0 -> inconclusive
{
  const inp = baseInput();
  inp.totals.overload_503 = 0;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "inconclusive");
  assert.equal(res.passed, false);
  assert.equal(res.checks.overload_503_observed, false);
}

// (d) Missing disconnect probes -> inconclusive
{
  const inp = baseInput();
  inp.totals.disconnect_probes = 0;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "inconclusive");
  assert.equal(res.passed, false);
  assert.equal(res.checks.disconnects_observed, false);
}

// (e) Failed post-overload recovery check -> fail
{
  const inp = baseInput();
  inp.recoveryEvents[1].recovered = false;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "fail");
  assert.equal(res.passed, false);
  assert.equal(res.checks.recovery_verified, false);
}

// (f) Startup-only receipt sample skew (missing late window 1) -> inconclusive
{
  const inp = baseInput();
  inp.receiptSamples = [
    { id: "1", body: "{}", window_index: -1 },
    { id: "2", body: "{}", window_index: 0 },
  ];
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "inconclusive");
  assert.equal(res.passed, false);
  assert.equal(res.checks.receipt_window_coverage_ok, false);
  assert.deepEqual(res.missing_receipt_windows, [1]);
}

// (g) Net FD leak & retained RSS growth >= 10% -> fail
{
  const inp = baseInput();
  inp.quietEnd.openFds = 13;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "fail");
  assert.equal(res.checks.no_net_fd_leak, false);
}
{
  const inp = baseInput();
  inp.samples[1].rss_bytes = 22_500_000;
  const res = evaluateEndurance(inp);
  assert.equal(res.verdict, "fail");
  assert.equal(res.checks.retained_rss_growth_under_10pct, false);
}

console.log("PASS test_endurance_negatives: positive + 14 negative cases rejected cleanly");
