// Run the unmodified F100 check driver in both orders. Report full latency
// separately from its components. Replaying an archive needs no compiler.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync, statSync} from "node:fs";
import {resolve} from "node:path";
import {fileURLToPath} from "node:url";
import {gunzipSync} from "node:zlib";

const driver = fileURLToPath(new URL("../../check-watch.mjs", import.meta.url));
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const [before, after] = process.argv.slice(2);
const pairs = 4, rounds = 26;
const order = pair => pair % 2 ? [1, 0] : [0, 1];

if (after) {
  const bins = [before, after].map(path => resolve(path));
  const hashes = bins.map(digest);
  assert.notEqual(...hashes);
  console.log(JSON.stringify({hashes, sizes: bins.map(b => statSync(b).size), driver: digest(driver),
    platform: process.platform, arch: process.arch, pairs, rounds}));
  for (let pair = 0; pair < pairs; pair++) {
    for (const bin of order(pair)) {
      assert.equal(digest(bins[bin]), hashes[bin]);
      const output = execFileSync(process.execPath, [driver, bins[bin], "1000", String(rounds)],
        {encoding: "utf8", stdio: ["ignore", "pipe", "inherit"]});
      const rows = output.trim().split("\n").map(line => JSON.parse(line));
      console.log(JSON.stringify({pair, bin, rows}));
    }
  }
} else {
  const file = before ?? fileURLToPath(new URL("mac-scans.jsonl.gz", import.meta.url));
  const raw = readFileSync(file);
  const [header, ...batches] = (file.endsWith(".gz") ? gunzipSync(raw) : raw)
    .toString().trim().split("\n").map(line => JSON.parse(line));
  assert.equal(header.driver, digest(driver));
  assert.equal(header.pairs, pairs);
  assert.equal(header.rounds, rounds);
  assert.equal(batches.length, pairs * 2);
  assert.equal(new Set(header.hashes).size, 2);
  const samples = [[], []];
  for (const [i, {pair, bin, rows}] of batches.entries()) {
    assert.equal(pair, Math.floor(i / 2));
    assert.equal(bin, order(pair)[i % 2]);
    assert.deepEqual(rows.at(-1), {standaloneChecks: 4});
    const timed = rows.filter(r => r.edit);
    assert.deepEqual(timed.map(r => r.edit), [
      "baseline", ...Array.from({length: rounds + 1}, (_, j) => j % 2 ? "baseline" : "comment"),
      ...Array.from({length: rounds}, (_, j) => j % 2 ? "private-repair" : "private-fault"),
      "signature-break", "signature-repair",
    ]);
    for (const row of timed) {
      assert.equal(row.diagnostics, row.kind === "signature" ? 25 : 0);
      if (!["comment", "leaf"].includes(row.kind)) continue;
      assert.equal(row.incremental, true);
      assert(row.ms >= row.writeMs && row.writeMs >= 0 && row.reconcile >= 0);
      samples[bin].push({...row, pair, afterWrite: row.ms - row.writeMs});
    }
  }
  function stats(rows, field) {
    const values = rows.map(row => row[field]).sort((a,b) => a-b);
    const q = p => values[Math.ceil(values.length * p) - 1];
    return {p50:q(.5), p95:q(.95), max:q(1)};
  }
  for (const [i, rows] of samples.entries()) {
    for (const kind of ["comment", "leaf"]) {
      const saves = rows.filter(r => r.kind === kind);
      assert.equal(saves.length, pairs * (rounds + Number(kind === "comment")));
      console.log(JSON.stringify({compiler:header.hashes[i], kind, count:saves.length,
        total:stats(saves,"ms"), write:stats(saves,"writeMs"), afterWrite:stats(saves,"afterWrite"),
        reconcile:stats(saves,"reconcile"), pairMedians:Array.from({length:pairs},
          (_, p) => stats(saves.filter(r => r.pair === p),"reconcile").p50)}));
    }
  }
}
