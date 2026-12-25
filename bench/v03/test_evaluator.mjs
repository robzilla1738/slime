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
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createDraw, verifyDraw } from "./reviewer_draw.mjs";
import { developmentSeedPolicy } from "./verify_dev_seeds.mjs";
import { developmentGraphs } from "./fixtures/w6_development.mjs";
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
assert.equal(manifest.contract_revision, "v0.3-contract-3");
assert.equal(Object.keys(manifest.contracts).length, 10);

// Missing entries must fail even if the remaining file digests match.
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "slime-contract-"));
try {
  const dir = path.join(scratch, "bench/v03");
  // Generate from only the registered inputs, with no expected files in
  // place. A changed generator must not silently rewrite the frozen kit.
  for (const entry of Object.values(manifest.contracts)) {
    fs.cpSync(path.join(repoRoot, entry.file), path.join(scratch, entry.file));
  }
  for (const name of ["fixtures/generate_fixtures.mjs", "oracles/oracles.mjs"]) {
    fs.cpSync(path.join(__dirname, name), path.join(dir, name));
  }
  for (const entry of Object.values(manifest.contracts)) {
    const c = JSON.parse(fs.readFileSync(path.join(repoRoot, entry.file), "utf8"));
    if (c.eval_generator) {
      fs.cpSync(path.join(repoRoot, c.eval_generator.file), path.join(scratch, c.eval_generator.file));
    }
  }
  const generator = await import(pathToFileURL(path.join(dir, "fixtures/generate_fixtures.mjs")));
  generator.writePublicDevFixturesAndManifest();
  const outputs = [
    "bench/v03/contracts/manifest.json",
    ...Object.values(manifest.public_dev_fixtures).map(entry => entry.file),
  ];
  for (const output of outputs) {
    assert.ok(fs.readFileSync(path.join(repoRoot, output)).equals(
      fs.readFileSync(path.join(scratch, output)),
    ), `fixture regeneration differs for ${output}`);
  }
  assert.deepEqual(verifyContractManifest(scratch), manifest);
  for (const [mutate, code] of [
    [m => delete m.contracts.W9, "CONTRACT_MISSING"],
    [m => { m.tuning_person_minutes_per_ecosystem_per_workload++; }, "CONTRACT_TAMPERED"],
    [m => delete m.contracts.W2, "CONTRACT_MISSING"],
    [m => delete m.public_dev_fixtures.expected_oracles, "FIXTURE_MISSING"],
    [m => { m.contracts.W2 = m.contracts.W3; }, "CONTRACT_TAMPERED"],
    [m => { m.contract_revision = "wrong"; }, "CONTRACT_TAMPERED"],
    [m => { m.statistical_protocol.formal_min_blocks = 1; }, "CONTRACT_TAMPERED"],
    [m => { m.public_dev_fixtures.w1_sample = m.public_dev_fixtures.w6_graphs; }, "CONTRACT_TAMPERED"],
    [m => {
      // Simulate accidental re-registration after editing a contract. All
      // individual file digests match, but the revision was never advanced.
      const entry = m.contracts.W3;
      const file = path.join(scratch, entry.file);
      const w3 = JSON.parse(fs.readFileSync(file, "utf8"));
      w3.required_features.pop();
      const bytes = JSON.stringify(w3);
      fs.writeFileSync(file, bytes);
      entry.sha256 = createHash("sha256").update(bytes).digest("hex");
    }, "CONTRACT_TAMPERED"],
  ]) {
    const changed = structuredClone(manifest);
    mutate(changed);
    fs.writeFileSync(path.join(dir, "contracts/manifest.json"), JSON.stringify(changed, null, 2) + "\n");
    assert.throws(() => verifyContractManifest(scratch), { code });
  }
  // Tampered pinned eval generator must fail even when contracts/manifest.json is intact.
  fs.cpSync(path.join(repoRoot, manifest.contracts.W3.file), path.join(scratch, manifest.contracts.W3.file));
  fs.writeFileSync(path.join(dir, "contracts/manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  const w1GenPath = path.join(scratch, "bench/v03/generators/w1_eval_gen.mjs");
  const origW1Gen = fs.readFileSync(w1GenPath);
  fs.appendFileSync(w1GenPath, "// tampered\n");
  assert.throws(() => verifyContractManifest(scratch), { code: "CONTRACT_TAMPERED" });
  fs.writeFileSync(w1GenPath, origW1Gen);
  assert.deepEqual(verifyContractManifest(scratch), manifest);
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}

const w3Contract = JSON.parse(
  fs.readFileSync(path.join(repoRoot, manifest.contracts.W3.file), "utf8"),
);
const expectedDev = JSON.parse(
  fs.readFileSync(path.join(repoRoot, manifest.public_dev_fixtures.expected_oracles.file), "utf8"),
);

// Retire every exposed seed. Newly drawn inputs must also fail the development allowlist.
assert.ok(!("held_out_eval_seeds_preview" in expectedDev));
const digestDraw = bytes => createHash("sha256").update(bytes).digest("hex");
const draw = createDraw();
const seeds = verifyDraw(draw, digestDraw(draw));
assert.equal(Object.keys(seeds).length, 7);
assert.throws(() => verifyDraw(draw + " ", digestDraw(draw)), /commitment/);
for (const invalid of [0, 2 ** 32, 0.5, "1", 1234567, manifest.evaluation.retired_public_seeds[0], seeds.W4[0]]) {
  const changed = JSON.parse(draw);
  changed.seeds.W2[0] = invalid;
  const bytes = JSON.stringify(changed);
  assert.throws(() => verifyDraw(bytes, digestDraw(bytes)), /seed/);
}
const policy = developmentSeedPolicy();
const checkParticleSeed = seed => policy.check({ workload_id: "W3_particles", seed });
for (const seed of w3Contract.public_dev_seeds) checkParticleSeed(seed);
for (const seed of manifest.evaluation.retired_public_seeds) {
  assert.throws(() => checkParticleSeed(seed), /evaluation seed in development run/);
}
for (const seed of Object.values(seeds).flat()) {
  assert.throws(() => checkParticleSeed(seed), /outside public workload/);
}

function evidence(id) {
  const contract = JSON.parse(fs.readFileSync(path.join(repoRoot, manifest.contracts[id].file)));
  return { contract, declaredFeatures: contract.required_features, oracleChecks: [{ expected: 1, observed: 1 }] };
}
const clients = evidence("W8");
assert.equal(evaluateSubmission(clients).passed, false);
clients.clientChecks = clients.contract.required_clients.map(name => ({ name, passed: true }));
assert.equal(evaluateSubmission(clients).passed, true);
for (const platform of evidence("W9").contract.platforms) {
  for (const bytes of [0, 999999, 1000000]) {
    const byteLedger = { platform, reported_total_bytes: bytes, items: [{ id: "app", bytes }] };
    assert.equal(evaluateSubmission({ ...evidence("W9"), byteLedger }).passed, bytes === 999999);
  }
}
assert.throws(() => checkParticleSeed(424242), /outside public workload/);
assert.throws(() => checkParticleSeed("1234567"), /malformed seed/);
assert.throws(() => checkParticleSeed(undefined), /missing or malformed/);
assert.throws(() => policy.check({ workload_id: "unknown", seed: 1234567 }), /unregistered/);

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


// A separate Bellman-Ford reference relaxes edges without a queue or a
// visited set. Check overflow against final distances, not tentative routes.
function bellmanFord({ v_count: n, source, edges }) {
  const max = (1n << 63n) - 1n;
  const d = Array(n).fill(null);
  d[source] = 0n;
  for (let pass = 1; pass < n; pass++) {
    let changed = false;
    for (const [u, v, weight] of edges) {
      if (d[u] === null) continue;
      const next = d[u] + BigInt(weight);
      if (next <= max && (d[v] === null || d[v] > next)) {
        d[v] = next;
        changed = true;
      }
    }
    if (!changed) break;
  }
  const reachable = d.filter(x => x !== null).length;
  const checksum = d.reduce((h, x, i) => h * 31n + (x ?? 1000003n * BigInt(i + 1)), 0n);
  return {
    reachable, unreachable: n - reachable,
    overflow_detected: edges.some(([u, , w]) => d[u] !== null && d[u] + BigInt(w) > max),
    checksum: String(BigInt.asIntN(64, checksum)),
  };
}

const graphs = [...developmentGraphs()];
assert.equal(graphs.length, 10);
const serialized = graphs.map(g => JSON.stringify(g) + "\n").join("");
// Prior v0.3-contract-2 payloads hashed to 7b2de200a7a4b11804e20ddde0d11c770f8cbc26b81af206b4ae1b58514c391c.
assert.equal(createHash("sha256").update(serialized).digest("hex"),
  "f4b0613102addbe286970cb6c639712c539eb626653ea68067352b7939cd4d74",
  "full development graph payloads changed");
const legacySerialized = graphs.map(g => JSON.stringify({ ...g, contract_revision: "v0.3-contract-2" }) + "\n").join("");
assert.equal(createHash("sha256").update(legacySerialized).digest("hex"),
  "7b2de200a7a4b11804e20ddde0d11c770f8cbc26b81af206b4ae1b58514c391c",
  "underlying development graph payloads changed across revision bump");
assert.deepEqual(new Set(graphs.map(g => g.seed)), new Set([66001, 66002]));
const sizes = { sparse_random: 200, dense_grid: 256, disconnected: 120, equal_cost_ties: 100, overflow_edge: 64 };
for (const seed of [66001, 66002]) {
  const batch = graphs.filter(g => g.seed === seed);
  assert.deepEqual(batch.map(g => g.family).sort(), Object.keys(sizes).sort());
  for (const g of batch) {
    assert.equal(g.v_count, sizes[g.family]);
    for (const [u, v, w] of g.edges) {
      assert.ok(u >= 0 && u < g.v_count && v >= 0 && v < g.v_count && u !== v && BigInt(w) >= 0n);
    }
    if (g.family === "sparse_random") {
      assert.equal(g.edges.length, 800);
      assert.equal(new Set(g.edges.map(([u,v]) => u * g.v_count + v)).size, 800);
    }
    const got = oracleW6Dijkstra(g.v_count, g.edges, g.source);
    assert.deepEqual(got, bellmanFord(g), g.family);
    assert.equal(got.overflow_detected, g.family === "overflow_edge");
    if (g.family === "disconnected") assert.equal(got.unreachable, 80);
  }
}

console.log(
  "PASS: bench/v03/test_evaluator.mjs (byte-identical fixture regeneration + contract manifest SHA-256 + positive + 5/5 negative rejections + W1/W2/W3/W4/W6 oracles)",
);
