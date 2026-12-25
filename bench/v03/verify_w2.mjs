// Reconstruct the expected coverage independently of the runner. Only read
// recorded data and registered inputs. Never execute the recorded commands.
import { parserCases, verifyParserInputs } from "./w4_inputs.mjs";
import { historicalProtocols, protocol, verifyProtocolManifest } from "./protocol.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseTrialsJsonl, summarizeRunData } from "../summarize_run.mjs";
import { dspLog, parseDspAudit } from "../lib/dsp_audit.mjs";
import { sha256File } from "../lib/provenance.mjs";
import {
  historicalManifestSha256,
  historicalV2PostW7ContractSha256s,
  historicalV2PostW7ManifestSha256,
  historicalW7ContractSha256,
  registeredManifestSha256,
  verifyContractManifest,
} from "./evaluate.mjs";
import { oracleW2StableFilter } from "./oracles/oracles.mjs";

export function verifyFilterCoverage(w2, manifest, summary) {
  const config = manifest.config;
  if (manifest.publishable) assert.equal(config.full_strata, true, "incomplete W2 publication");
  const groups = summary.groups.filter(g => g.workload_id === "W2_stable_filter");
  const probes = manifest.invocations.filter(i => i.kind === "verify_handles");
  const [mainSeed, altSeed] = w2.public_dev_seeds;
  const n = w2.default_n;
  const arms = [...new Set([...w2.arms.plain, ...w2.arms.identity_preserving])].sort();
  const seen = new Set(), checked = new Set();
  for (const pct of w2.survival_pct_strata) {
    const patterns = w2.patterns_by_survival_pct[pct];
    for (const pat of config.full_strata ? patterns : patterns.slice(0, 1)) {
      const stratum = `n=${n}_pct=${pct}_pat=${pat.name}`;
      const main = oracleW2StableFilter(n, pct, pat.id, mainSeed);
      for (const phase of ["setup", "predicate_and_compact", "combined"]) {
        const modes = phase === "combined" && config.warm_process_reps > 0
          ? ["cold_process", "warm_process"] : ["cold_process"];
        for (const mode of modes) {
          const group = groups.find(g => g.stratum === stratum && g.phase === phase && g.process_mode === mode);
          assert.ok(group, `missing W2 ${phase} ${mode} ${stratum}`);
          assert.equal(group.seed, mainSeed);
          assert.deepEqual(Object.keys(group.variants).sort(), arms, "incorrect W2 arms");
          assert.equal(group.checksum, phase === "setup" ? main.setup_checksum : main.plain_checksum,
            `incorrect W2 checksum for ${phase} ${stratum}`);
          seen.add(group);
        }
      }
      for (const [rows, seed] of [[n, mainSeed], [503, altSeed]]) {
        const oracle = seed === mainSeed ? main : oracleW2StableFilter(rows, pct, pat.id, seed);
        for (const variant of w2.arms.identity_preserving) {
          const record = probes.find(p => p.stratum === stratum && p.seed === seed && p.variant === variant);
          assert.ok(record, `missing W2 handle probe ${variant} ${seed} ${stratum}`);
          assert.equal(record.workload_id, "W2_stable_filter");
          assert.deepEqual(record.argv, ["harness_v03_w2", "verify_handles", variant,
            String(rows), String(pct), String(pat.id), String(seed)], "incorrect W2 handle probe command");
          assert.equal(record.checksum, oracle.handle_checksum, "incorrect W2 handle checksum");
          checked.add(record);
        }
      }
    }
  }
  assert.equal(seen.size, groups.length, "unexpected or duplicate W2 group");
  assert.equal(checked.size, probes.length, "unexpected or duplicate W2 probe");
  return { groups: seen.size, handle_probes: checked.size };
}

function expectedHistoricalContracts(registration, preW7 = false) {
  return Object.fromEntries(Object.entries(registration.contracts).map(([wid, entry]) => [
    wid,
    {
      ...entry,
      sha256: preW7 && wid === "W7"
        ? historicalW7ContractSha256
        : historicalV2PostW7ContractSha256s[wid],
    },
  ]));
}

export function readVerifiedRun(dir) {
  assert.ok(dir, "provide a benchmark run directory");
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const registration = verifyContractManifest(root);
  const contract = id => JSON.parse(fs.readFileSync(path.join(root, registration.contracts[id].file), "utf8"));
  const manifest = JSON.parse(fs.readFileSync(path.join(dir, "manifest.json"), "utf8"));
  if (manifest.schema_version === 5) {
    const historical = manifest.protocol_id !== protocol.id
      ? historicalProtocols[manifest.protocol_id]
      : null;
    if (historical) {
      assert.equal(manifest.protocol_sha256, historical.protocol_sha256, "historical protocol digest mismatch");
      assert.equal(manifest.contract_manifest_sha256, historical.inputs_sha256, "historical manifest pin mismatch");
      assert.equal(manifest.contract_revision, manifest.protocol_id);
      assert.equal(manifest.base_contract_revision, historical.base_contract_revision);
      assert.equal(manifest.input_class, "public_development");
      const preW7 = historical.inputs_sha256 === historicalManifestSha256;
      assert.deepEqual(manifest.contracts, expectedHistoricalContracts(registration, preW7),
        "historical schema 5 contracts mismatch");
    } else {
      verifyProtocolManifest(manifest);
      assert.equal(manifest.base_contract_revision, registration.contract_revision);
      assert.equal(manifest.contract_manifest_sha256, registeredManifestSha256);
      assert.deepEqual(manifest.contracts, registration.contracts);
    }
    if (manifest.cranelift_jit_dsp_release || manifest.dsp_log_sha256) {
      const log = path.join(dir, dspLog);
      assert.equal(sha256File(log), manifest.dsp_log_sha256, "DSP audit log digest");
      assert.deepEqual(parseDspAudit(fs.readFileSync(log, "utf8")), manifest.cranelift_jit_dsp_release);
    }
    const directory = path.join(dir, "artifacts");
    const probes = verifyParserInputs(directory, parserCases());
    assert.deepEqual(manifest.parser_probes, probes, "W4 tuple evidence");
    for (const name of ["harness_v03_w2", "harness_v03_w3", "harness_v03_w4"]) {
      assert.equal(sha256File(path.join(directory, name)), manifest.kernel_executables[name], name);
    }
  } else {
    assert.equal(manifest.schema_version, 4);
    assert.equal(manifest.protocol_id, undefined);
    // Archived schema 4 runs may match the active v0.3-contract-3 pin or either
    // exact historical v0.3-contract-2 pin. Never accept other digests or revisions.
    if (manifest.contract_manifest_sha256 === historicalManifestSha256) {
      assert.equal(manifest.contract_revision, "v0.3-contract-2");
      assert.deepEqual(manifest.contracts, expectedHistoricalContracts(registration, true),
        "historical schema 4 pre-W7 contracts mismatch");
    } else if (manifest.contract_manifest_sha256 === historicalV2PostW7ManifestSha256) {
      assert.equal(manifest.contract_revision, "v0.3-contract-2");
      assert.deepEqual(manifest.contracts, expectedHistoricalContracts(registration, false),
        "historical schema 4 post-W7 contracts mismatch");
    } else {
      assert.equal(manifest.contract_revision, registration.contract_revision);
      assert.equal(manifest.contract_manifest_sha256, registeredManifestSha256);
      assert.deepEqual(manifest.contracts, registration.contracts);
    }
  }
  assert.ok(["v03", "all"].includes(manifest.suite));
  assert.ok(Number.isSafeInteger(manifest.config.blocks_requested) && manifest.config.blocks_requested >= 2);
  assert.ok(Number.isSafeInteger(manifest.config.warm_process_reps) && manifest.config.warm_process_reps >= 0);
  verifyRecordedEligibility(manifest, registration);
  const trials = path.join(dir, "trials.jsonl");
  assert.equal(sha256File(trials), manifest.trials_sha256);
  const summary = summarizeRunData(manifest, parseTrialsJsonl(fs.readFileSync(trials, "utf8")),
    { resamples: manifest.config.bootstrap_resamples });
  assert.equal(fs.readFileSync(path.join(dir, "summary.json"), "utf8"), JSON.stringify(summary, null, 2) + "\n");
  return { manifest, summary, contract };
}

export function verifyRecordedEligibility(manifest, registration) {
  if (!manifest.publishable) return false;
  assert.equal(manifest.run_class, "clean_verified", "publishable run class");
  assert.equal(manifest.input_class, "public_development", "public kernel input class");
  assert.deepEqual(manifest.unavailable_comparators,
    registration.comparators_unavailable, "registered unavailable comparators");
  assert.deepEqual(manifest.comparators, ["slime", "rust"], "recorded comparison arms");
  assert.equal(manifest.config.full_strata, true, "complete registered strata");
  assert.ok(manifest.config.warmup_blocks >= 2, "at least two warmup blocks");
  assert.ok(manifest.config.warm_process_reps >= 2, "at least two warm process repetitions");
  assert.ok(manifest.config.bootstrap_resamples >= 10000, "registered bootstrap count");
  const { git, cli, harness } = manifest.provenance ?? {};
  assert.equal(manifest.provenance?.publishable, true, "provenance eligibility");
  assert.equal(git?.git_dirty, false, "clean compiler tree");
  assert.equal(harness?.git_dirty, false, "clean harness tree");
  assert.equal(cli?.stale, false, "fresh compiler");
  assert.equal(cli?.rebuilt, true, "compiler rebuild recorded");
  assert.equal(cli?.profile, "release", "release compiler");
  assert.equal(git?.git_rev, manifest.git_sha, "compiler revision");
  assert.equal(git?.git_tree_sha, manifest.git_tree_sha, "compiler tree");
  assert.equal(cli?.sha256, manifest.cli_sha256, "compiler binary digest");
  return true;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { manifest, summary, contract } = readVerifiedRun(process.argv[2]);
  console.log(JSON.stringify(verifyFilterCoverage(contract("W2"), manifest, summary)));
}
