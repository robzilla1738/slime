#!/usr/bin/env node
// Deterministic public development fixture generator + held-out seed calculator
// for Slime v0.3 Frozen Contracts (`v0.3-contract-1`).

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  deriveHeldOutSeed,
  oracleW1JsonlLog,
  oracleW2StableFilter,
  oracleW3Particles,
  oracleW4Legacy,
  oracleW4OrderPolicy,
  oracleW6Dijkstra,
  xorshift32,
} from "../oracles/oracles.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const contractsDir = path.resolve(__dirname, "..", "contracts");

export const CONTRACT_REVISION = "v0.3-contract-1";

export function generateW1SampleJsonl() {
  const lines = [
    JSON.stringify({ ts_ms: 1000, level: "INFO", component: "net", msg: "listener started" }),
    JSON.stringify({ ts_ms: 1120, level: "WARN", component: "auth", msg: "token near expiry: café-α" }),
    "",
    '{"ts_ms": 1250, "level": "ERROR", "component": "db", "msg": "broken json',
    JSON.stringify({ ts_ms: 1500, level: "ERROR", component: "db", msg: "retry committed ✓" }) + "\r",
    JSON.stringify({ ts_ms: 1999, level: "DEBUG", component: "net", msg: "keepalive ping" }),
    JSON.stringify({ ts_ms: 2100, level: "ERROR", component: "auth", msg: "rejected invalid signature" }),
    JSON.stringify({ ts_ms: -5, level: "WARN", component: "bad", msg: "negative timestamp" }),
    JSON.stringify({ ts_ms: 2400, level: "WARN", component: "worker", msg: "queue watermark 80%" }),
    JSON.stringify({ ts_ms: 3050, level: "ERROR", component: "storage", msg: "short read at offset 4096 — 🚀" }),
  ];
  return `${lines.join("\n")}\n`;
}

export function generateW6GraphFamilies(seed = 66001) {
  let rng = seed >>> 0;
  const next = () => {
    rng = xorshift32(rng);
    return rng;
  };

  // 1. sparse_random (V=60, E=240 for fast dev fixture)
  const sparseV = 60;
  const sparseEdges = [];
  for (let i = 0; i < sparseV - 1; i++) {
    sparseEdges.push([i, i + 1, (next() % 50) + 1]);
  }
  for (let i = 0; i < 181; i++) {
    const u = next() % sparseV;
    const v = next() % sparseV;
    if (u !== v) sparseEdges.push([u, v, (next() % 100) + 1]);
  }

  // 2. dense_grid (8x8 = 64 nodes)
  const side = 8;
  const gridV = side * side;
  const gridEdges = [];
  for (let r = 0; r < side; r++) {
    for (let c = 0; c < side; c++) {
      const u = r * side + c;
      if (c + 1 < side) gridEdges.push([u, u + 1, ((u * 7 + 3) % 19) + 1]);
      if (r + 1 < side) gridEdges.push([u, u + side, ((u * 11 + 5) % 17) + 1]);
      if (c > 0) gridEdges.push([u, u - 1, ((u * 5 + 2) % 13) + 1]);
    }
  }

  // 3. disconnected (3 components, unreachable nodes)
  const discV = 36;
  const discEdges = [];
  for (let i = 0; i < 11; i++) discEdges.push([i, i + 1, (i % 7) + 2]);
  for (let i = 12; i < 23; i++) discEdges.push([i, i + 1, (i % 5) + 3]);
  for (let i = 24; i < 35; i++) discEdges.push([i, i + 1, (i % 3) + 1]);

  // 4. equal_cost_ties (diamond chains with identical path weights testing tie-breaking)
  const tieV = 32;
  const tieEdges = [];
  for (let i = 0; i + 3 < tieV; i += 3) {
    tieEdges.push([i, i + 1, 10]);
    tieEdges.push([i, i + 2, 10]);
    tieEdges.push([i + 1, i + 3, 10]);
    tieEdges.push([i + 2, i + 3, 10]);
  }

  // 5. overflow_edge (weights near i64::MAX exercising checked addition overflow)
  const ovfV = 8;
  const ovfEdges = [
    [0, 1, "9223372036854775800"],
    [1, 2, "100"], // overflows i64::MAX!
    [0, 3, "500"],
    [3, 2, "700"], // valid alternative path to node 2
    [2, 4, "9223372036854775000"], // overflows i64::MAX!
    [3, 5, "10"],
  ];

  return [
    { family: "sparse_random", v_count: sparseV, source: 0, edges: sparseEdges },
    { family: "dense_grid", v_count: gridV, source: 0, edges: gridEdges },
    { family: "disconnected", v_count: discV, source: 0, edges: discEdges },
    { family: "equal_cost_ties", v_count: tieV, source: 0, edges: tieEdges },
    { family: "overflow_edge", v_count: ovfV, source: 0, edges: ovfEdges },
  ];
}

function sha256File(p) {
  return crypto.createHash("sha256").update(fs.readFileSync(p)).digest("hex");
}

export function writePublicDevFixturesAndManifest() {
  // 1. W1 dev sample JSONL
  const w1Text = generateW1SampleJsonl();
  const w1Path = path.join(__dirname, "w1_dev_sample.jsonl");
  fs.writeFileSync(w1Path, w1Text);
  const w1Oracle = oracleW1JsonlLog(w1Text, { minLevel: 2, bucketMs: 1000 });

  // 2. W6 dev graphs
  const w6Graphs = generateW6GraphFamilies(66001);
  const w6Path = path.join(__dirname, "w6_dev_graphs.json");
  fs.writeFileSync(w6Path, `${JSON.stringify({ contract_revision: CONTRACT_REVISION, graphs: w6Graphs }, null, 2)}\n`);
  const w6Oracles = {};
  for (const g of w6Graphs) {
    w6Oracles[g.family] = oracleW6Dijkstra(g.v_count, g.edges, g.source);
  }

  // 3. W2, W3, W4 expected dev oracle digest table
  const w3Oracles = {};
  for (const n of [63, 64, 65, 1023, 1024]) {
    w3Oracles[`n=${n}_ticks=10_seed=1234567`] = oracleW3Particles(n, 10, 1234567);
  }
  w3Oracles["n=10000_ticks=5_seed=9876543"] = oracleW3Particles(10000, 5, 9876543);

  const w2Oracles = {};
  for (const pct of [0, 1, 10, 50, 90, 99, 100]) {
    for (const pat of [0, 1, 2]) {
      w2Oracles[`n=257_pct=${pct}_pat=${pat}_seed=424242`] = oracleW2StableFilter(257, pct, pat, 424242);
    }
  }

  const w4Oracles = {
    balanced_10000_314159: oracleW4OrderPolicy(10000, 0, 314159),
    skewed_10000_314159: oracleW4OrderPolicy(10000, 1, 314159),
    legacy_10000_314159: oracleW4Legacy(10000, 314159),
  };

  const heldOutSeeds = {};
  for (const wid of ["W1", "W2", "W3", "W4", "W5", "W6", "W10"]) {
    heldOutSeeds[wid] = deriveHeldOutSeed(CONTRACT_REVISION, wid);
  }

  const expectedPath = path.join(__dirname, "expected_dev_oracles.json");
  fs.writeFileSync(
    expectedPath,
    `${JSON.stringify(
      {
        contract_revision: CONTRACT_REVISION,
        note: "Public development fixture expected outputs generated by independent JS reference oracles. Held-out seeds are derived deterministically and kept separate from tuning.",
        held_out_seed_derivation: "u32_le(sha256('slime-v0.3-heldout:' + contract_revision + ':' + workload_id)[0..4])",
        held_out_eval_seeds_preview: heldOutSeeds,
        w1_dev_sample: w1Oracle,
        w2_dev_strata: w2Oracles,
        w3_dev_strata: w3Oracles,
        w4_dev_strata: w4Oracles,
        w6_dev_families: w6Oracles,
      },
      null,
      2,
    )}\n`,
  );

  // 4. Freeze contract manifest with exact SHA-256 digests of all contract JSON files.
  const contractFiles = [
    "w1_stream_log.json",
    "w2_stable_filter.json",
    "w3_particles.json",
    "w4_order_policy.json",
    "w5_service.json",
    "w6_graph_pq.json",
    "w10_dsp.json",
  ];
  const entries = {};
  for (const f of contractFiles) {
    const fp = path.join(contractsDir, f);
    const parsed = JSON.parse(fs.readFileSync(fp, "utf8"));
    entries[parsed.workload_id] = {
      file: `bench/v03/contracts/${f}`,
      name: parsed.name,
      sha256: sha256File(fp),
    };
  }
  const manifest = {
    schema_version: 1,
    contract_revision: CONTRACT_REVISION,
    frozen_status: "frozen_prior_to_tickets_05_07",
    methodology_doc: "docs/v0.3-method.md",
    byte_accounting_unit: "decimal_bytes (1 MB = 1,000,000 B; count embedded resources once)",
    statistical_protocol: {
      three_way_blocking: "6-permutation Latin-complete blocks",
      two_way_blocking: "balanced AB/BA blocks",
      formal_min_blocks: 30,
      dev_pilot_min_blocks: 6,
      bootstrap_resamples: 10000,
      family_correction: "Holm-Bonferroni (alpha = 0.05)",
    },
    comparators_available: ["slime", "rust"],
    comparators_unavailable: ["blood"],
    contracts: entries,
    public_dev_fixtures: {
      w1_sample: {
        file: "bench/v03/fixtures/w1_dev_sample.jsonl",
        sha256: sha256File(w1Path),
      },
      w6_graphs: {
        file: "bench/v03/fixtures/w6_dev_graphs.json",
        sha256: sha256File(w6Path),
      },
      expected_oracles: {
        file: "bench/v03/fixtures/expected_dev_oracles.json",
        sha256: sha256File(expectedPath),
      },
    },
  };
  const manifestPath = path.join(contractsDir, "manifest.json");
  fs.writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
  return { manifestPath, expectedPath, w1Path, w6Path };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const res = writePublicDevFixturesAndManifest();
  console.log(`Generated v0.3 public dev fixtures and frozen contract manifest: ${res.manifestPath}`);
}
