// Paired fresh watchers on one frozen project. Sample an idle, fully checked
// process, before the first edit, so both versions retain the same revision.
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { once } from "node:events";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { trace } from "./f100/trace.mjs";
import { materialize } from "./f100/fixture.mjs";

const bins = process.argv.slice(2).map(p => resolve(p));
assert.equal(bins.length, 2);
const cwd = mkdtempSync(join(tmpdir(), "slime-footprint-"));
const {id, files} = trace(1000).next().value;
materialize(cwd, files);
const hashes = bins.map(p => createHash("sha256").update(readFileSync(p)).digest("hex"));
assert.notEqual(...hashes);
let revision;
for (let pair = 0; pair < 6; pair++) {
  for (const i of (pair % 2 ? [1, 0] : [0, 1])) {
    const start = performance.now();
    const child = spawn(bins[i], ["check", ".", "--watch", "--json"],
      {cwd, stdio:["ignore", "pipe", "inherit"], timeout:60000});
    const exit = once(child, "exit");
    try {
      const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
      const {value} = await lines.next();
      const startup = performance.now() - start;
      const event = JSON.parse(value);
      assert.equal(event.event, "check");
      assert.equal(event.ok, true);
      assert.deepEqual(event.diagnostics, []);
      assert(event.revision);
      revision ??= event.revision;
      assert.equal(event.revision, revision);
      const rssKiB = Number(execFileSync("ps", ["-o", "rss=", "-p", String(child.pid)], {encoding:"utf8"}));
      assert(Number.isInteger(rssKiB) && rssKiB > 0);
      console.log(JSON.stringify({pair, compiler:hashes[i], id, startup, rssKiB}));
    } finally {
      child.kill();
      await exit;
    }
  }
}
