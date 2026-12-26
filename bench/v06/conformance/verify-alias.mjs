// Replay archived checks with the same race, size and watch validators as CI.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {verifyRace} from "../showcase/race-contract.mjs";

const path = name => fileURLToPath(new URL(name, import.meta.url));
const text = name => readFileSync(path(name),"utf8");
const read = name => JSON.parse(text(name));
const result = read("mac-alias.json");
for (const [name, sha] of Object.entries(result.drivers)) {
  assert.equal(createHash("sha256").update(text(name)).digest("hex"),sha);
}
const packages = read("mac-package-checks.json");
assert.equal(packages.compiler,result.fixed);
assert.deepEqual(packages.checks.map(p => p.root),text("package-roots.txt").trim().split("\n"));
for (const p of packages.checks) {
  if (p.root === "packages/priority_queue/tests/invalid") {
    assert.deepEqual(p.diagnostics,["E0301","E0404","E0404","E0318"]);
  } else {
    assert(p.ok && p.packages >= 1 && p.package);
  }
}
const alias = result["alias-calls"];
assert.deepEqual([alias.edits, alias.failed, alias.rejected, alias.reused, alias.incremental],[18,3,7,10,2]);
const transfers = result["package-transfers"];
assert.deepEqual([transfers.edits, transfers.rejected, transfers.diagnostics, transfers.restored],[20,10,11,4]);
assert.equal(result["context-sites"].sites,2);
assert(result["context-sites"].repaired);
assert.equal(result.shop.passed,11);
assert.equal(result.shop.failed,0);
assert.equal(result.pub.journal_prefixes,22);
for (const check of [alias, transfers, result["context-sites"]]) assert.equal(check.compiler,result.fixed);

const sizes = name => "../showcase/mac-alias-"+name+".json";
for (const [name, sha] of [["host",result.before],["combined",result.integrated],["fixed",result.fixed]]) {
  assert.equal(read(sizes(name)).compiler,sha);
  if (name !== "host") execFileSync("python3",["-B",path("../showcase/compare.py"),path(sizes("host")),path(sizes(name))]);
}
const apps = read(sizes("fixed")).apps;
const offline = read("../showcase/mac-alias-offline.json");
assert.deepEqual(offline.requests,["./Apex-Vela.html","./Studio.html"]);
const race = text("../showcase/mac-alias-race.jsonl").trim().split("\n").map(JSON.parse);
assert.equal(race.length,3);
assert.equal(race[0].page,apps["Apex-Vela"].client.files[0].sha256);
assert.equal(offline.apps.racer.sha256,race[0].page);
assert.equal(offline.apps.studio.sha256,apps.Studio.client.files[0].sha256);
verifyRace(...race);
const watch = execFileSync(process.execPath,[path("../f100/width/compare-sequence.mjs"),
  path("../f100/width/mac-alias-final.jsonl.gz")],{encoding:"utf8"});
const final = JSON.parse(watch.trim().split("\n").at(-1));
assert.equal(final.identity,result.fixed);
assert.equal(final.verified,109000);
console.log(JSON.stringify({compiler:result.fixed, roots:packages.checks.length, edits:alias.edits+transfers.edits,
  verdicts:final.verified, raceFrames:race[1].raceFrames, audioSamples:race[1].outcome.samples}));
