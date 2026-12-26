// Check the counters, latency quantiles and memory windows from watch.mjs.
// The driver compares full names and verdicts live. The logs retain counts.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {gunzipSync} from "node:zlib";
const read = name => gunzipSync(readFileSync(new URL(name,import.meta.url)))
  .toString().trim().split("\n").map(JSON.parse);
const original = read("mac-long.jsonl.gz");
const followup = read("mac-alias-long.jsonl.gz");
const count = 10000;
const final = read("mac-alias-final-long.jsonl.gz");
for (const rows of [original, followup, final]) {
  const timing = rows[count+1], memory = rows[count+2];
  const samples = [], rss = [];
  for (let i=0; i<=count; i++) {
    const row = rows[i];
    assert.equal(row.i, i);
    assert.equal(row.failed, i%2);
    assert.equal(row.incremental, i>0);
    assert.equal(row.executed, i ? 1 : 1000);
    assert.equal(row.reused, i ? 999 : 0);
    assert(Number.isFinite(row.ms) && row.ms>0);
    if (i) samples.push(row.ms);
    if (rows === final) {
      assert(row.writeMs >= 0 && row.writeMs <= row.ms);
      assert(["settle", "patch", "execute", "run", "reconcile"].every(key =>
        Number.isFinite(row[key]) && row[key]>=0));
      assert(i ? ["notification","poll"].includes(row.wakeup) : row.wakeup==="startup");
    }
    if (i%100===0) {
      assert(Number.isSafeInteger(row.rssKiB) && row.rssKiB>0);
      rss.push(row.rssKiB);
    }
  }
  samples.sort((a,b)=>a-b);
  assert.deepEqual(timing,{n:1000,count,median:samples[4999],p95:samples[9499],max:samples.at(-1)});
  const middle = xs => xs.sort((a,b)=>a-b)[5];
  const earlyKiB = middle(rss.slice(1,11)), lateKiB = middle(rss.slice(-10));
  assert.deepEqual(memory,{earlyKiB,lateKiB,growth:lateKiB/earlyKiB-1,peakKiB:Math.max(...rss)});
  assert(memory.growth<.10 && memory.peakKiB<=2*1024*1024);
  assert.equal(rows.length,count+3+12);
  assert.deepEqual(rows.slice(count+3),original.slice(count+3));
  console.log(JSON.stringify({...timing,...memory,over250:samples.filter(x=>x>250).length}));
}

const saves = final.slice(1,count+1);
const components = {};
for (const key of ["writeMs","settle","patch","execute","reconcile"]) {
  const values = saves.map(r=>r[key]).sort((a,b)=>a-b);
  components[key] = {median:values[4999],p95:values[9499],max:values.at(-1)};
}
console.log(JSON.stringify({components, polls:saves.filter(r=>r.wakeup==="poll").length}));
