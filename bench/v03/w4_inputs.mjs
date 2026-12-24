import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { oracleW4ParseFixture } from "./oracles/oracles.mjs";
import { protocol } from "./protocol.mjs";

const digest = data => createHash("sha256").update(data).digest("hex");
const contract = JSON.parse(readFileSync(new URL("contracts/w4_order_policy.json", import.meta.url)));

// Generate once, check both native arms on both inputs before entering any
// timed W4 loop, and bind the retained bytes to the independent oracle.
export function parserCases() {
  return contract.strata.map(({ id, name, n }) => {
    const inputs = contract.public_dev_seeds.map((seed, index) => {
      const rows = index === 0 ? n : protocol.w4_parser.alternate_n;
      const { csv, prior, checksum, tuple, first_error } = oracleW4ParseFixture(rows, id, seed);
      const stem = ["w4", name, rows, seed].join("-");
      return {
        seed, rows, checksum, expected: { tuple, first_error },
        files: { [stem + ".csv"]: csv, [stem + ".bin"]: prior },
      };
    });
    return { stratum: "n=" + n + "_" + name, variants: contract.arms, inputs };
  });
}

export function verifyParserInputs(directory, cases, invoke) {
  const probes = [];
  for (const { stratum, variants, inputs } of cases) {
    for (const { seed, rows, files, checksum, expected } of inputs) {
      const hashes = {};
      for (const [name, bytes] of Object.entries(files)) {
        const file = path.join(directory, name);
        if (invoke) writeFileSync(file, bytes, { flag: "wx" });
        hashes[name] = digest(bytes);
        assert.equal(digest(readFileSync(file)), hashes[name], "W4 input mismatch " + name);
      }
      for (const variant of variants) {
        const args = ["verify_parse_tuple", variant, ...Object.keys(files).map(f => path.join(directory, f))];
        const observed = invoke ? JSON.parse(invoke(args)) : expected;
        assert.deepEqual(observed, expected, "W4 tuple mismatch " + variant + " " + seed);
        probes.push({ stratum, seed, rows, variant, hashes, checksum, observed });
      }
    }
  }
  return probes;
}

export function parserWorkloads(directory, cases) {
  const args = input => variant => ["parse_and_decide", variant,
    ...Object.keys(input.files).map(f => path.join(directory, f))];
  return cases.map(({ stratum, variants, inputs: [main, alt] }) => ({
    workloadId: "W4_order_policy", phase: "parse_and_decide", stratum, variants,
    seed: main.seed, buildArgs: args(main), altBuildArgs: args(alt),
    expectedOracleChecksum: main.checksum, altExpectedOracleChecksum: alt.checksum,
  }));
}
