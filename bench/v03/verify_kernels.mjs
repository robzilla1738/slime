// Replay the measured W2, W3 and W4 kernels without running a compiler or
// trusting agreement between measured variants as a correctness oracle.
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { readVerifiedRun, verifyFilterCoverage } from "./verify_w2.mjs";
import { oracleW3Particles, oracleW4OrderPolicy, oracleW4Legacy, oracleW4ParseFixture } from "./oracles/oracles.mjs";

export function verifyKernelGroups(w3, w4, config, groups, schema = 4) {
  const seen = new Set();
  function check(workload, phase, stratum, seed, variants, checksum) {
    const modes = phase !== "construction_only" && config.warm_process_reps > 0
      ? ["cold_process", "warm_process"] : ["cold_process"];
    for (const mode of modes) {
      const group = groups.find(g => g.workload_id === workload && g.phase === phase &&
        g.stratum === stratum && g.process_mode === mode);
      const label = [workload, phase, stratum, mode].join("/");
      assert.ok(group, `missing group ${label}`);
      assert.equal(group.seed, seed, `wrong seed ${label}`);
      assert.deepEqual(Object.keys(group.variants).sort(), [...variants].sort(), `wrong arms ${label}`);
      assert.equal(group.checksum, checksum, `wrong checksum ${label}`);
      const perBlock = { 2: 4, 3: 18, 4: 16 }[variants.length];
      const repeats = mode === "cold_process" ? 1 : config.warm_process_reps;
      assert.equal(group.trial_count, perBlock * config.blocks_requested * repeats, `wrong count ${label}`);
      seen.add(group);
    }
  }
  // Explicit registration mapping independent of the runner's group generator.
  const ticks = w3.default_ticks;
  const [particleSeed] = w3.public_dev_seeds;
  for (const n of config.full_strata ? w3.row_count_strata : [100000]) {
    const oracle = oracleW3Particles(n, ticks, particleSeed);
    for (const phase of ["combined_full", "update_only", "construction_only", "checksum_only"]) {
      const checksum = phase === "construction_only" ? oracle.construction_checksum : oracle.checksum;
      const stratum = `n=${n}_ticks=${ticks}`;
      check("W3_particles_primary_3way", phase, stratum, particleSeed, w3.arms.primary_3way, checksum);
      check("W3_particles", phase, stratum, particleSeed, w3.arms.layout_4way, checksum);
      check("W3_particles_identity_2way", phase, stratum, particleSeed, w3.arms.identity_2way, checksum);
    }
  }
  const [seed] = w4.public_dev_seeds;
  for (const { n, id, name } of w4.strata) {
    if (schema === 5) {
      check("W4_order_policy", "parse_and_decide", `n=${n}_${name}`, seed, w4.arms,
        oracleW4ParseFixture(n, id, seed).checksum);
    }
    check("W4_order_policy", "decision_kernel_only", `n=${n}_${name}`, seed, w4.arms,
      oracleW4OrderPolicy(n, id, seed).checksum);
  }
  check("W4_order_policy", "combined_legacy", "n=100000_legacy", seed, w4.arms,
    oracleW4Legacy(100000, seed).checksum);
  assert.equal(seen.size, groups.length, "unexpected or duplicate kernel group");
  return seen.size;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { manifest, summary, contract } = readVerifiedRun(process.argv[2]);
  const w2 = verifyFilterCoverage(contract("W2"), manifest, summary);
  const others = summary.groups.filter(g => g.workload_id !== "W2_stable_filter" &&
    !(manifest.suite === "all" && g.workload_id.startsWith("legacy_")));
  const count = verifyKernelGroups(contract("W3"), contract("W4"), manifest.config, others, manifest.schema_version);
  console.log(JSON.stringify({ kernel_groups: w2.groups + count, handle_probes: w2.handle_probes }));
}
