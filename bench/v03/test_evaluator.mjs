#!/usr/bin/env node
// Ticket 03 Evaluator Negative & Positive Self-Test Suite.
// Proves all 5 mandatory rejection classes from `docs/v0.3-method.md` §7:
// 1. Known wrong answer / checksum drift (`WRONG_ANSWER`)
// 2. Missing required feature (`MISSING_FEATURE`)
// 3. Duplicated embedded asset byte double-counting (`DUPLICATED_ASSET`)
// 4. Broken client integration (`BROKEN_CLIENT`)
// 5. Hung / timed-out process watchdog (`TIMEOUT`)
// Plus verifies frozen contract manifest integrity and W1/W2/W3/W4/W6 oracle sanity.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { evaluateSubmission, verifyContractManifest } from "./evaluate.mjs";
import {
  oracleW1JsonlLog,
  oracleW2StableFilter,
  oracleW3Particles,
  oracleW4OrderPolicy,
  oracleW6Dijkstra,
} from "./oracles/oracles.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..", "..");

// 0. Verify frozen contract manifest SHA-256 digests.
const manifest = verifyContractManifest(repoRoot);
assert.equal(manifest.contract_revision, "v0.3-contract-1");
assert.equal(Object.keys(manifest.contracts).length, 7);

// Missing entries must fail even if the remaining file digests match.
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "slime-contract-"));
try {
  const dir = path.join(scratch, "bench/v03");
  for (const name of ["contracts", "fixtures"]) {
    fs.cpSync(path.join(__dirname, name), path.join(dir, name), { recursive: true });
  }
  for (const [mutate, code] of [
    [m => delete m.contracts.W2, "CONTRACT_MISSING"],
    [m => delete m.public_dev_fixtures.expected_oracles, "FIXTURE_MISSING"],
    [m => { m.contracts.W2 = m.contracts.W3; }, "CONTRACT_TAMPERED"],
    [m => { m.contract_revision = "wrong"; }, "CONTRACT_TAMPERED"],
  ]) {
    const changed = structuredClone(manifest);
    mutate(changed);
    fs.writeFileSync(path.join(dir, "contracts/manifest.json"), JSON.stringify(changed));
    assert.throws(() => verifyContractManifest(scratch), { code });
  }
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}

const w3Contract = JSON.parse(
  fs.readFileSync(path.join(repoRoot, manifest.contracts.W3.file), "utf8"),
);
const expectedDev = JSON.parse(
  fs.readFileSync(path.join(repoRoot, manifest.public_dev_fixtures.expected_oracles.file), "utf8"),
);

// Positive baseline check: passing contract submission succeeds.
const goodW3 = oracleW3Particles(64, 10, 1234567);
const positive = {
  contract: w3Contract,
  declaredFeatures: w3Contract.required_features,
  oracleChecks: [
    {
      label: "W3_n64_t10",
      observed: goodW3.checksum,
      expected: expectedDev.w3_dev_strata["n=64_ticks=10_seed=1234567"].checksum,
    },
  ],
  byteLedger: {
    budget_bytes: 1_000_000,
    reported_total_bytes: 52_819,
    items: [
      { id: "main.html", bytes: 52_819, embeds: ["main.wasm"], counted_in_total: true },
      { id: "main.wasm", bytes: 10_702, counted_in_total: false },
    ],
  },
  clientChecks: [
    { name: "c11", passed: true },
    { name: "cpp17", passed: true },
    { name: "wasm_node", passed: true },
  ],
  commands: [
    {
      label: "quick_echo_ok",
      cmd: process.execPath,
      args: ["-e", "console.log('ok')"],
      timeoutMs: 2000,
      expectedStdout: "ok",
    },
  ],
};
const posRes = evaluateSubmission(positive);
assert.equal(posRes.passed, true, `positive submission failed: ${JSON.stringify(posRes.failures)}`);

// Negative 1: Known wrong answer / checksum drift.
const control = { ...positive, commands: [] };
for (const oracleChecks of [
  [], [{}], [null], [{ expected: 1, observed: "1" }],
  [{ expected: { rows: [1, 2] }, observed: { rows: [2, 1] } }],
]) {
  const result = evaluateSubmission({ ...control, oracleChecks });
  assert.deepEqual(result.failures.map(f => f.code), ["WRONG_ANSWER"]);
}
const rows = { rows: [1, 2] };
assert.ok(evaluateSubmission({
  ...control, oracleChecks: [{ expected: rows, observed: structuredClone(rows) }],
}).passed);
assert.equal(evaluateSubmission({
  ...control, clientChecks: [{ name: "c11", passed: "false" }],
}).failures[0].code, "BROKEN_CLIENT");
assert.equal(evaluateSubmission({
  ...control, commands: [{ cmd: process.execPath, args: ["--version"], timeoutMs: 0 }],
}).failures[0].code, "TIMEOUT");

const negWrong = evaluateSubmission({
  ...control,
  oracleChecks: [
    {
      label: "W3_corrupted_life",
      observed: String(Number(goodW3.checksum) + 1),
      expected: goodW3.checksum,
    },
  ],
});
assert.equal(negWrong.passed, false);
assert.ok(
  negWrong.failures.some((f) => f.code === "WRONG_ANSWER"),
  `expected WRONG_ANSWER, got ${JSON.stringify(negWrong.failures)}`,
);

// Negative 2: Missing required feature (e.g., omitted `full_pos_vel_life_checksum`).
const negMissing = evaluateSubmission({
  ...control,
  declaredFeatures: w3Contract.required_features.filter((f) => f !== "full_pos_vel_life_checksum"),
});
assert.equal(negMissing.passed, false);
assert.ok(
  negMissing.failures.some(
    (f) => f.code === "MISSING_FEATURE" && f.message.includes("full_pos_vel_life_checksum"),
  ),
  `expected MISSING_FEATURE, got ${JSON.stringify(negMissing.failures)}`,
);

// Negative 3: Duplicated asset double-counting (counting both main.html AND its embedded main.wasm!).
const negDup = evaluateSubmission({
  ...control,
  byteLedger: {
    budget_bytes: 1_000_000,
    reported_total_bytes: 63_521,
    items: [
      { id: "main.html", bytes: 52_819, embeds: ["main.wasm"], counted_in_total: true },
      { id: "main.wasm", bytes: 10_702, counted_in_total: true },
    ],
  },
});
assert.equal(negDup.passed, false);
assert.ok(
  negDup.failures.some((f) => f.code === "DUPLICATED_ASSET"),
  `expected DUPLICATED_ASSET, got ${JSON.stringify(negDup.failures)}`,
);

for (const byteLedger of [
  { items: [], reported_total_bytes: 0 },
  { items: [{ id: "x", bytes: -1 }], reported_total_bytes: -1 },
  { items: [{ id: "x", bytes: 0.5 }], reported_total_bytes: 0.5 },
  { items: [{ id: "x", bytes: 1 }], reported_total_bytes: "1" },
  { items: [{ id: "x", bytes: 1, counted_in_total: false }], reported_total_bytes: 0 },
  { items: [{ id: "x", bytes: 1, embeds: ["lost"] }], reported_total_bytes: 1 },
]) {
  const result = evaluateSubmission({ ...control, byteLedger });
  assert.deepEqual(result.failures.map(f => f.code), ["INVALID_LEDGER"]);
}

// Negative 4: Broken client integration.
const negClient = evaluateSubmission({
  ...control,
  clientChecks: [
    { name: "c11", passed: true },
    { name: "cpp17", passed: false, reason: "ABI offsetof static_assert failed" },
  ],
});
assert.equal(negClient.passed, false);
assert.ok(
  negClient.failures.some((f) => f.code === "BROKEN_CLIENT" && f.message.includes("cpp17")),
  `expected BROKEN_CLIENT, got ${JSON.stringify(negClient.failures)}`,
);

// Negative 5: Hung / timed-out benchmark process killed cleanly by watchdog.
const negTimeout = evaluateSubmission({
  ...control,
  commands: [
    {
      label: "intentional_hang",
      cmd: process.execPath,
      args: ["-e", "setTimeout(() => {}, 10000)"],
      timeoutMs: 150,
    },
  ],
});
assert.equal(negTimeout.passed, false);
assert.ok(
  negTimeout.failures.some((f) => f.code === "TIMEOUT"),
  `expected TIMEOUT, got ${JSON.stringify(negTimeout.failures)}`,
);

// Also verify W1, W2, W4, W6 dev fixture oracle reproducibility.
const w1Text = fs.readFileSync(path.join(repoRoot, manifest.public_dev_fixtures.w1_sample.file), "utf8");
const w1Got = oracleW1JsonlLog(w1Text, { minLevel: 2, bucketMs: 1000 });
assert.equal(w1Got.digest, expectedDev.w1_dev_sample.digest);
assert.equal(w1Got.matched_count, 5);
assert.equal(w1Got.error_count, 2);

const w2Got = oracleW2StableFilter(257, 50, 0, 424242);
assert.equal(w2Got.handle_checksum, expectedDev.w2_dev_strata["n=257_pct=50_pat=0_seed=424242"].handle_checksum);
assert.equal(w2Got.predicate_calls, 257);

const w4Got = oracleW4OrderPolicy(10000, 1, 314159);
assert.equal(w4Got.checksum, expectedDev.w4_dev_strata.skewed_10000_314159.checksum);

const w6File = JSON.parse(fs.readFileSync(path.join(repoRoot, manifest.public_dev_fixtures.w6_graphs.file), "utf8"));
for (const g of w6File.graphs) {
  const got = oracleW6Dijkstra(g.v_count, g.edges, g.source);
  assert.deepEqual(got, expectedDev.w6_dev_families[g.family]);
}
assert.equal(expectedDev.w6_dev_families.overflow_edge.overflow_detected, true);
assert.ok(expectedDev.w6_dev_families.disconnected.unreachable > 0);

console.log(
  "PASS: bench/v03/test_evaluator.mjs (contract manifest SHA-256 + positive + 5/5 negative rejections + W1/W2/W3/W4/W6 oracles)",
);
