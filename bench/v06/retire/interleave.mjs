// Repeat each recorded pair in both orders, with a fresh table for each run.
import { readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { oracleW2StableFilter } from "../../v03/oracles/oracles.mjs";

const [pairs, driver, ...libs] = process.argv.slice(2);
assert.equal(libs.length, 2);
const hash = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const contract = JSON.parse(readFileSync(new URL("../../v03/contracts/w2_stable_filter.json",import.meta.url)));
const [{ n }, ...rows] = readFileSync(pairs, "utf8").trim().split("\n").map(line => JSON.parse(line));
assert.equal(n,contract.default_n);
const cases = rows.filter(row => row.block !== undefined).map(({pct,name,seed,first,block}) => {
  const {id} = contract.patterns_by_survival_pct[pct].find(p => p.name === name);
  const {plain_checksum} = oracleW2StableFilter(n,pct,id,seed);
  return {pct,name,seed,first,block,id,plain_checksum};
});
assert.equal(cases.length,30*contract.strata_count);
const trials = [];
for (let round = 0; round < 6; ++round) {
  for (const row of cases) trials.push({...row,first:row.first ^ (round % 2),round});
}
const input = trials.map(({pct,id,seed,first,plain_checksum}) =>
  [n,pct,id,seed,first,plain_checksum].join(" ")).join("\n")+"\n";
const lines = execFileSync(driver,libs,{input,encoding:"utf8"}).trim().split("\n");
assert.equal(lines.length,trials.length);
console.log(JSON.stringify({n,pairs:hash(pairs),driver:hash(driver),libs:libs.map(hash)}));
for (const [i,line] of lines.entries()) {
  const times = line.split(" ").map(Number);
  assert.equal(times.length,4);
  assert(times.every(t => t > 0));
  console.log(JSON.stringify({...trials[i],filter:times.slice(0,2),combined:times.slice(2)}));
}
