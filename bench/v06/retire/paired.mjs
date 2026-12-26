// Reuse the same W2 harness and oracle for both optimized native builds.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { oracleW2StableFilter } from "../../v03/oracles/oracles.mjs";

const bins = process.argv.slice(2,4);
const phase = process.argv[4] ?? "predicate_and_compact";
assert(["predicate_and_compact","combined"].includes(phase));
assert.equal(bins.length,2,"expected two harness_3way_w2 binaries");
const contract = JSON.parse(readFileSync(new URL("../../v03/contracts/w2_stable_filter.json",import.meta.url)));
const n = contract.default_n;
const emit = data => console.log(JSON.stringify(data));
emit({n, phase, harnesses:bins.map(path=>createHash("sha256").update(readFileSync(path)).digest("hex"))});
let rng = 38172;
function random() {
  rng ^= rng << 13; rng ^= rng >>> 17; rng ^= rng << 5;
  return rng >>> 0;
}
const strata = Object.entries(contract.patterns_by_survival_pct).flatMap(([pct,patterns]) =>
  patterns.map(({id,name})=>({pct:Number(pct),id,name})));
const q = (values,p) => values.toSorted((a,b)=>a-b)[Math.ceil(p*values.length)-1];
for (const {pct,id,name} of strata) {
  const ratios = [];
  for (let block=0;block<30;block++) {
    const seed = random(), first = random() % 2;
    const expected = oracleW2StableFilter(n,pct,id,seed);
    const times = [], rss = [];
    for (const k of [first,1-first]) {
      const [checksum,ns,kb] = execFileSync(bins[k],
        [phase,"slime_soa",String(n),String(pct),String(id),String(seed)],
        {encoding:"utf8",timeout:30000}).trim().split(" ").map(Number);
      assert.equal(checksum,Number(expected.plain_checksum));
      if (block === 0) {
        const [handles] = execFileSync(bins[k],
          ["verify_handles","slime_soa",String(n),String(pct),String(id),String(seed)],
          {encoding:"utf8",timeout:30000}).trim().split(" ");
        assert.equal(handles,expected.handle_checksum);
      }
      assert(ns > 0 && kb > 0);
      times[k]=ns; rss[k]=kb;
    }
    emit({pct,name,block,seed,first,times,rss});
    ratios.push(times[1]/times[0]);
  }
  emit({pct,name,medianRatio:q(ratios,.5)});
}
