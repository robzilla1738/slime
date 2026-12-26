// Time the full write-to-observed-result loop, including watcher latency.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, writeFile, rename, open } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { createInterface } from "node:readline";

const [bin, rounds = "100", campaign] = process.argv.slice(2);
const count = Number(rounds);
assert(bin && Number.isSafeInteger(count) && count > 0);
const file = join(await mkdtemp(join(tmpdir(), "slime-watch-")), "watch.slime");
const source = i => `fn a() -> i32 { return ${1000 + i} }
fn b() -> i32 { return ${3000 + i} }
pub fn total() -> i32 { return a() + b() }
`;
await writeFile(file, source(0));
const child = spawn(bin, ["dev", file, "--watch", "--fn", "total", "--max-reloads", rounds, "--json"],
  {stdio: ["ignore", "pipe", "inherit"], timeout: 60000});
const lines = createInterface({input: child.stdout})[Symbol.asyncIterator]();
async function next() {
  const {value, done} = await lines.next();
  assert(!done, "watcher ended before producing a result");
  return JSON.parse(value);
}
try {
  const ready = await next();
  assert.equal(ready.event, "ready");
  assert.equal(ready.result, 4000);
  await writeFile(file, source(0).replace("1000", "unknown"));
  assert.equal((await next()).event, "error");
  const times = [];
  for (let i = 1; i <= count; i++) {
    if (campaign === "--reject") {
      const invalid = i % 2 === 0 ? source(i).replace("fn b", "fn other")
        : source(i) + "fn added() -> i32 { 0 }\n";
      await writeFile(file, invalid);
      const rejected = await next();
      assert.equal(rejected.event, "error", JSON.stringify(rejected));
      if (i % 2) assert.match(rejected.message, /live layout changed/);
    }
    const text = source(i);
    const start = performance.now();
    if (i % 2) {
      await writeFile(file + ".tmp", text);
      await rename(file + ".tmp", file);
    } else if (campaign === "--reject" && i % 10 === 0) {
      const handle = await open(file, "w");
      try {
        await handle.write(text.slice(0,20));
        await handle.write(text.slice(20));
      } finally {
        await handle.close();
      }
    } else {
      await writeFile(file, text);
    }
    const event = await next();
    times.push(performance.now() - start);
    assert.equal(event.event, "reload", JSON.stringify(event));
    assert.equal(event.result, 4000 + 2 * i);
    assert.equal(event.swapped, 2);
    assert.equal(event.fallback_reset, false);
    assert.equal(event.gen, i);
  }
  const sorted = [...times].sort((a,b) => a-b);
  const percentile = p => sorted[Math.ceil(p * count) - 1];
  console.log(JSON.stringify({count, p50: percentile(.5), p95: percentile(.95), max: percentile(1), times}));
} finally {
  if (child.exitCode === null) child.kill();
}
