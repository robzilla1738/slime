// End-to-end tests for live DAP debugging through apps/slime_editor/server.mjs.
import assert from "node:assert/strict";
import {fork} from "node:child_process";
import {once} from "node:events";
import {mkdirSync, mkdtempSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import test from "node:test";
import {summarizeSnapshot} from "../debug.mjs";

const slimeBin = process.env.SLIME_BIN;

async function startEditor(t, root) {
  const env = slimeBin ? {...process.env, SLIME_BIN: slimeBin} : process.env;
  const server = fork(join(import.meta.dirname, "../server.mjs"), [root], {env, execArgv: []});
  const closed = once(server, "exit");
  t.after(async () => {
    server.kill();
    await closed;
  });
  const {url} = await Promise.race([
    once(server, "message").then(([m]) => m),
    closed.then(() => { throw Error("Editor exited before listening"); }),
  ]);
  const origin = new URL(url).origin;
  async function post(route, payload, expectedStatus = 200, customOrigin = origin) {
    const res = await fetch(new URL(route, url), {
      method: "POST",
      headers: {"content-type": "application/json", origin: customOrigin},
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(15000),
    });
    const body = await res.json();
    assert.equal(res.status, expectedStatus, `${route}: expected ${expectedStatus}, got ${res.status}: ${JSON.stringify(body)}`);
    return body;
  }
  const project = await post("/project", {});
  return {url, origin, project, post};
}

test("summarizeSnapshot formats inactive, paused, and trap pre-write states cleanly", () => {
  assert.deepEqual(summarizeSnapshot(null), {active: false, status: "Not debugging", pausedLine: null});
  const sum = summarizeSnapshot({
    active: true,
    reason: "exception",
    threadId: 2,
    generation: 1,
    frames: [{line: 14, source: {path: "src/main.slime"}}],
    exception: {
      exceptionId: "DivByZero",
      details: {beforeWriteTarget: "balance", beforeWriteValue: "100i64"},
    },
    tasks: {tasks: [{task_id: 0}, {task_id: 2}], cycles: []},
    heap: {alloc_count: 5, free_count: 2},
    visibility: {total: 4, recoverable: 4},
  });
  assert.equal(sum.pausedLine, 14);
  assert.match(sum.status, /DivByZero \(before balance=100i64\)/);
  assert.equal(sum.taskCount, 2);
  assert.equal(sum.liveAllocs, 3);
  assert.equal(sum.visRecoverable, 4);
});

test("live DAP endpoints enforce validation, debug composites, step, eval, trap, and hot-swap", {timeout: 60000}, async t => {
  const root = mkdtempSync(join(tmpdir(), "slime-editor-dap-"));
  mkdirSync(join(root, "src"));
  writeFileSync(join(root, "slime.toml"), '[package]\nname = "dbg_demo"\nedition = "2026"\n');
  const mainSrc = [
    "@copy",
    "struct Pair { a: i64, b: i64 }",
    "enum Mode { Fast, Checked(i64) }",
    "fn helper_add(x: i64, y: i64) -> i64 { x + y }",
    "fn main() -> i64 {",
    "    let p = Pair { a: 12i64, b: 30i64 }",
    "    let m = Mode.Checked(7i64)",
    "    let mut total = p.a + p.b",
    "    total = helper_add(total, 1i64)",
    "    total",
    "}",
    "",
  ].join("\n");
  const trapSrc = [
    "fn main() -> i64 {",
    "    let mut balance: i64 = 100i64",
    "    balance = 50i64",
    "    let boom = balance / 0i64",
    "    boom",
    "}",
    "",
  ].join("\n");
  writeFileSync(join(root, "src/main.slime"), mainSrc);
  writeFileSync(join(root, "src/trap.slime"), trapSrc);

  const {project, post} = await startEditor(t, root);
  const mainId = project.paths.indexOf("src/main.slime");
  const trapId = project.paths.indexOf("src/trap.slime");
  assert.ok(mainId >= 0 && trapId >= 0);

  // Security and validation negative controls.
  await post("/debug/start", {id: 0}, 403, "http://evil.invalid");
  await post("/debug/start", {id: 999}, 400);
  await post("/debug/start", {id: mainId, fn: "--evil"}, 400);
  await post("/debug/start", {id: mainId, lines: [0]}, 400);
  await post("/debug/step", {action: "shell"}, 400);
  await post("/debug/eval", {expression: "a"}, 409);
  await post("/debug/hot-swap", {text: "fn main() -> i64 { 1i64 }\r\n"}, 400);
  assert.deepEqual(await post("/debug/state", {}), {active: false});

  // Start with breakpoint on line 9 (`total = helper_add(total, 1i64)`).
  const started = await post("/debug/start", {id: mainId, lines: [9]});
  assert.equal(started.active, true);
  assert.equal(started.reason, "entry");
  assert.equal(started.frames[0].source.path, "dbg_demo/src/main.slime");

  // Continue to breakpoint and inspect composite values without leaking absolute host paths.
  const hit = await post("/debug/step", {action: "continue"});
  assert.equal(hit.reason, "breakpoint");
  assert.equal(hit.frames[0].line, 9);
  assert.equal(hit.frames[0].source.path.includes(root), false);
  const locals = hit.variables.Locals ?? [];
  const pVar = locals.find(v => v.name === "p");
  assert.ok(pVar && pVar.value.includes("Pair { a: 12i64, b: 30i64 }"), JSON.stringify(locals));
  assert.ok(pVar.variablesReference > 0);
  const mVar = locals.find(v => v.name === "m");
  assert.equal(mVar?.value, "Mode::Checked(7i64)");

  // Expand composite struct fields via /debug/variables.
  const fields = await post("/debug/variables", {variablesReference: pVar.variablesReference});
  assert.equal(fields.variables.find(v => v.name === "a")?.value, "12i64");
  assert.equal(fields.variables.find(v => v.name === "b")?.value, "30i64");

  // Safe evaluate positive & negative controls.
  const evCall = await post("/debug/eval", {expression: "helper_add(19i64, 23i64)", frameId: hit.frames[0].id});
  assert.equal(evCall.result, "42i64");
  const evField = await post("/debug/eval", {expression: "p.a", frameId: hit.frames[0].id});
  assert.equal(evField.result, "12i64");
  await post("/debug/eval", {expression: "missing_var", frameId: hit.frames[0].id}, 422);

  // Step forward into helper_add, step back, and step next.
  const steppedIn = await post("/debug/step", {action: "stepIn"});
  assert.ok(["step", "breakpoint"].includes(steppedIn.reason), steppedIn.reason);
  const steppedBack = await post("/debug/step", {action: "stepBack"});
  assert.ok(["step", "breakpoint"].includes(steppedBack.reason), steppedBack.reason);
  const steppedNext = await post("/debug/step", {action: "next"});
  assert.ok(["step", "breakpoint", "exit"].includes(steppedNext.reason), steppedNext.reason);

  // Toggle breakpoints dynamically while session active.
  const bpRes = await post("/debug/breakpoints", {id: mainId, lines: [8, 10]});
  assert.equal(bpRes.breakpoints.length, 2);

  // Hot swap: invalid syntax rolls back cleanly keeping generation unchanged.
  const badSwap = await post("/debug/hot-swap", {text: "fn main( {\n"});
  assert.equal(badSwap.swap.status, "rolled_back");
  assert.equal(badSwap.snapshot.generation, 0);

  await post("/debug/stop", {});
  assert.deepEqual(await post("/debug/state", {}), {active: false});

  // Start fresh at entry (quiescent) and verify valid hot-swap commits cleanly.
  const fresh = await post("/debug/start", {id: mainId});
  assert.equal(fresh.generation, 0);
  const goodSwap = await post("/debug/hot-swap", {text: mainSrc.replace("1i64", "2i64")});
  assert.equal(goodSwap.swap.status, "committed");
  assert.equal(goodSwap.swap.to_gen, 1);
  assert.equal(goodSwap.snapshot.generation, 1);
  await post("/debug/stop", {});

  // Failing write surfaces pre-write value through exceptionInfo.
  await post("/debug/start", {id: trapId});
  const trapped = await post("/debug/step", {action: "continue"});
  assert.equal(trapped.reason, "exception");
  assert.equal(trapped.exception.details.beforeWriteTarget, "balance");
  assert.equal(trapped.exception.details.beforeWriteValue, "100i64");
  await post("/debug/stop", {});
});
