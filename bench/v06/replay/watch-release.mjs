// Compare a single resident test process with an independent compile at every edit.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";

const bin = resolve(process.argv[2]);
const cwd = mkdtempSync(join(tmpdir(), "slime-release-watch-"));
const helper = readFileSync(new URL("automatic.slime", import.meta.url), "utf8").split("fn debit")[0];
const good = 'releases "v1:3:t2,t3,t1"';
const bad = 'releases "v1:3:t3,t2,t1"';
const clock = 'uses { Clock } replay "clock-v1|0,now_ns,,u64:4"';
const count = "count() == 2u32";
const timed = "Clock.now_ns() == 4u64 && count() == 2u32";
const revisions = [
  // Header, body, incremental, guarded test passes
  ["", count, false, true],
  [good, count, true, true],
  [bad, count, true, false],
  ['releases "v1:3:t9,t3,t1"', count, true, false],
  ["", count, true, true],
  [good, "count() == 1u32", false, false],
  ["", "count() == 1u32", true, false],
  [clock, timed, false, true],
  [clock + "\n  " + good, timed, true, true],
  [clock + " " + bad, timed, true, false],
  [clock.replace("u64:4", "u64:5") + " " + good, timed, false, false],
  [clock, timed, false, true],
];
function write([header, body]) {
  writeFileSync(join(cwd, "suite.slime"), helper + `
test "guarded λ" ${header} { assert ${body}, "inside test" }
test "later" { assert false, "later message" }
test "independent" { assert true }
`);
}
const args = ["test", "suite.slime", "--no-record", "--offline", "--json"];
const options = cache => ({ cwd, env: { ...process.env, SLIME_CACHE_DIR: join(cwd, cache) } });
write(revisions[0]);
const child = spawn(bin, [...args, "--watch", "--reuse"], {
  ...options("resident"), stdio: ["ignore", "pipe", "inherit"], timeout: 60000,
});
const rows = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
const outcomes = row => row.tests.map(({name, passed, error}) => ({name, passed, error}));
try {
  for (const [i, revision] of revisions.entries()) {
    if (i) write(revision);
    const { value, done } = await rows.next();
    assert(!done, "watch stopped at revision " + i);
    const row = JSON.parse(value);
    const cold = spawnSync(bin, args, { ...options("fresh-" + i), encoding: "utf8", timeout: 15000 });
    assert.equal(cold.status, 1, cold.stderr); // Permanent later failure exercises shifted messages.
    assert.equal(row.event, "tests", value);
    assert.equal(row.generation, i + 1);
    assert.equal(row.incremental, revision[2], value);
    assert.equal(row.tests[0].passed, revision[3], value);
    assert.match(row.tests[1].error, /later message/);
    assert.equal(row.tests[2].reused, i > 0);
    assert.deepEqual(outcomes(row), outcomes(JSON.parse(cold.stdout)));
    console.log(JSON.stringify({ generation: i + 1, incremental: row.incremental,
      patch_ms: row.patch_ms, reused: row.reused, matched: outcomes(row) }));
  }
} finally {
  child.kill();
}
