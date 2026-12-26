// Inject a delay in a disposable automatic-mode fixture only.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {once} from "node:events";
import {readFileSync, writeFileSync} from "node:fs";
import {basename, resolve} from "node:path";
import test from "node:test";
import {digest} from "./fixture.mjs";

const preload = `
import childProcess from "node:child_process";
import fs from "node:fs";
import {syncBuiltinESMExports} from "node:module";
import {dirname, join, resolve} from "node:path";
const spawn = childProcess.spawn;
childProcess.spawn = (file, args, options) => args.includes("--watch")
  ? spawn(process.execPath, [process.env.SLIME_REPAIR_TEST, "--relay", file, ...args], options)
  : spawn(file, args, options);

const write = fs.writeFileSync;
let staggered = false;
fs.writeFileSync = (filename, contents, options) => {
  if (!staggered && typeof filename === "string" &&
      filename.endsWith(join("live", "carrier_1", "src", "lib.slime")) &&
      typeof contents === "string" && contents.includes("handling_0(mass, 0)")) {
    staggered = true;
    const marker = resolve(dirname(filename), "../../..", "watch-test-partial.json");
    const signal = new Int32Array(new SharedArrayBuffer(4));
    const start = performance.now();
    while (performance.now() - start < 200 || !fs.existsSync(marker)) {
      if (performance.now() - start > 8000) throw Error("The live watcher did not report the partial save");
      Atomics.wait(signal, 0, 0, 10);
    }
  }
  return write(filename, contents, options);
};
syncBuiltinESMExports();
`;

// The relay has its own event loop, so it can observe stdout while the driver
// is blocked at the deliberately delayed synchronous write.
async function relay([bin, ...args]) {
  const child = spawn(bin, args, {stdio:["ignore", "pipe", "inherit"]});
  process.once("SIGTERM", () => child.kill());
  let pending = "", recorded = false;
  child.stdout.setEncoding("utf8").on("data", chunk => {
    process.stdout.write(chunk);
    if (recorded) return;
    const lines = (pending + chunk).split("\n");
    pending = lines.pop();
    for (const line of lines) {
      const event = JSON.parse(line);
      if (event.generation !== 3 || event.event !== "error") continue;
      writeFileSync(resolve("..", "watch-test-partial.json"), line + "\n", {flag:"wx"});
      recorded = true;
      break;
    }
  });
  const [status] = await once(child, "close");
  process.exitCode = status ?? 1;
}

if (process.argv[2] === "--relay") await relay(process.argv.slice(3));
else test("automatic mode retains the first partial revision and the completed write journal", () => {
  const bin = resolve(process.env.SLIME_BIN ?? "target/release/slime");
  const compiler = digest(readFileSync(bin));
  const script = resolve(import.meta.dirname, "../watch-repairs.mjs");
  const run = spawnSync(process.execPath, [
    "--import", "data:text/javascript," + encodeURIComponent(preload), script, bin, "40", "1",
  ], {encoding:"utf8", timeout:20000, env:{...process.env, SLIME_REPAIR_TEST:import.meta.filename}});
  if (run.error) throw run.error;
  assert.equal(run.status, 1, run.stdout + run.stderr);
  const report = run.stderr.match(/^Watcher mismatch: (.+)$/m);
  assert.ok(report, run.stderr);
  assert.equal(basename(report[1]), "watch-mismatch.json");
  const trace = run.stdout.trimEnd().split("\n").map(line => JSON.parse(line));
  const capture = JSON.parse(readFileSync(report[1], "utf8"));
  assert.equal(capture.failure.code, "ERR_ASSERTION");
  assert.equal(capture.compiler, compiler);
  assert.equal(digest(readFileSync(bin)), compiler);
  assert.equal(capture.kind, "repair-all");
  assert.equal(capture.stdin, false);
  assert.equal(capture.expected.generation, 3);
  assert.equal(capture.expected.event, "check");
  assert.equal(capture.expected.previousSource, trace.at(-1).source);
  assert.notEqual(capture.expected.source, capture.expected.previousSource);
  assert.deepEqual(capture.expected.fresh, {ok:true, package:"freight", packages:20});
  assert.equal(capture.actual.generation, 3);
  assert.equal(capture.actual.event, "error");
  assert.equal(capture.actual.diagnostics.length, 23);
  assert.ok(capture.actual.diagnostics.every(diagnostic => diagnostic.primary_span.file !== "carrier_0/src/lib.slime"));
  assert.ok(capture.actual.diagnostics.some(diagnostic => diagnostic.primary_span.file === "carrier_1/src/lib.slime"));
  assert.deepEqual(capture.completedWrites.map(({path}) => path), capture.plannedWrites);
  assert.equal(capture.completedWrites.length, 18);
  assert.ok(capture.completedWrites[1].completedMs - capture.completedWrites[0].completedMs >= 200);
  const fixture = run.stderr.match(/^Retained fixtures: (.+)$/m);
  assert.ok(fixture, run.stderr);
  const partial = JSON.parse(readFileSync(resolve(fixture[1], "watch-test-partial.json"), "utf8"));
  assert.deepEqual(capture.actual, partial);
  for (const {path, sha256} of capture.completedWrites) {
    assert.equal(sha256, digest(readFileSync(resolve(fixture[1], "live", path))));
  }
});
