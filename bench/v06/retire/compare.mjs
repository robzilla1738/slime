// W2 all-dead slice only. Keep handles and plain arrays separate.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { oracleW2StableFilter } from "../../v03/oracles/oracles.mjs";

const [pairs, harness] = process.argv.slice(2);
const [{ n }, ...rows] = readFileSync(pairs, "utf8").trim().split("\n").map(line => JSON.parse(line));
const blocks = rows.filter(row => row.name === "all_dead" && row.block !== undefined);
assert.equal(blocks.length, 30);
const arms = ["slime_soa","blood_scalar_soa","blood_handle_soa","rust_scalar_soa","rust_handle_soa"];
const phases = ["predicate_and_compact","combined"];
console.log(JSON.stringify({n,arms,phases,harness:createHash("sha256").update(readFileSync(harness)).digest("hex")}));
for (const {seed,block} of blocks) {
  const expected = oracleW2StableFilter(n,0,0,seed);
  // Rotate the first arm and reverse direction on alternating cycles.
  const order = arms.map((_, i) => arms[(block + (block % 10 < 5 ? i : 5-i)) % 5]);
  for (const phase of phases) {
    for (const arm of order) {
      const run = mode => execFileSync(harness,[mode,arm,String(n),"0","0",String(seed)],
        {encoding:"utf8",timeout:30000}).trim().split(" ");
      const [checksum,ns,rss] = run(phase);
      assert.equal(checksum,expected.plain_checksum);
      assert(Number(ns) > 0 && Number(rss) > 0);
      if (phase === phases[0] && !arm.includes("scalar")) {
        assert.equal(run("verify_handles")[0],expected.handle_checksum);
      }
      console.log(JSON.stringify({block,seed,phase,arm,ns:Number(ns),rss:Number(rss)}));
    }
  }
}
