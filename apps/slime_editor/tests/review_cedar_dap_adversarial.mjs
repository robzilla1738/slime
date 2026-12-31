// Blind adversarial review tests for apps/slime_editor live DAP server & UI (PR #518).
// Written before reading apps/slime_editor/tests/debug.test.mjs.
import test from "node:test";
import assert from "node:assert/strict";
import {execFileSync, spawn} from "node:child_process";
import {mkdtempSync, mkdirSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync} from "node:fs";
import {request as httpRequest} from "node:http";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";

const EDITOR_DIR = resolve(import.meta.dirname, "..");
const SERVER = join(EDITOR_DIR, "server.mjs");
const DEBUG_MJS = join(EDITOR_DIR, "debug.mjs");
const SLIME_BIN = process.env.SLIME_BIN
  ? resolve(process.env.SLIME_BIN)
  : resolve(EDITOR_DIR, "../../target/release/slime");

function makeFixture() {
  const dir = mkdtempSync(join(tmpdir(), "slime-dap-cedar-"));
  const srcDir = join(dir, "src");
  mkdirSync(srcDir, {recursive: true});
  writeFileSync(
    join(dir, "slime.toml"),
    `[package]\nname = "dap_cedar_probe"\nversion = "0.1.0"\nedition = "2026"\n`,
  );
  const mainSource = [
    "@copy",
    "struct Pair { a: i64, b: i64 }",
    "@copy",
    "enum Mode { Idle, Active(i64) }",
    "fn compute(p: Pair, bias: i64) -> i64 {",
    "    let sum = p.a + p.b",
    "    let acc = sum + bias",
    "    acc",
    "}",
    "",
    "fn main() -> i64 {",
    "    let item = Pair { a: 10i64, b: 32i64 }",
    "    let mode = Mode.Active(5i64)",
    "    let extra = match mode { Mode.Idle => 0i64, Mode.Active(v) => v }",
    "    let out = compute(item, extra)",
    "    let tag = match mode { Mode.Idle => 0i64, Mode.Active(v) => v }",
    "    out + tag",
    "}",
    "",
  ].join("\n");
  writeFileSync(join(srcDir, "main.slime"), mainSource);
  writeFileSync(
    join(srcDir, "other.slime"),
    "fn other_fn(x: i64) -> i64 {\n    x + 1i64\n}\n",
  );
  writeFileSync(
    join(srcDir, "broken.slime"),
    "fn main() -> i64 {\n    let x: i64 = true\n    x\n}\n",
  );
  return {dir, mainSource};
}

function listDapPids(marker) {
  try {
    const out = execFileSync("ps", ["-axo", "pid=,command="], {encoding: "utf8"});
    return out
      .split("\n")
      .map(line => line.trim())
      .filter(line => line.includes("dap") && line.includes("--live") && line.includes(marker))
      .map(line => Number(line.split(/\s+/)[0]))
      .filter(n => Number.isInteger(n) && n > 0);
  } catch {
    return [];
  }
}

async function waitForZeroPids(marker, timeoutMs = 4000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const pids = listDapPids(marker);
    if (pids.length === 0) return [];
    await new Promise(r => setTimeout(r, 80));
  }
  return listDapPids(marker);
}

async function startServer(projectDir) {
  const child = spawn(process.execPath, [SERVER, projectDir], {
    env: {...process.env, SLIME_BIN},
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  const url = await new Promise((resolveUrl, rejectUrl) => {
    const timer = setTimeout(() => rejectUrl(Error(`server timeout; stderr=${stderr}`)), 10000);
    child.stdout.on("data", chunk => {
      stdout += chunk.toString("utf8");
      const m = stdout.match(/http:\/\/127\.0\.0\.1:(\d+)\//);
      if (m) {
        clearTimeout(timer);
        resolveUrl(m[0]);
      }
    });
    child.stderr.on("data", chunk => {
      stderr += chunk.toString("utf8");
    });
    child.on("exit", code => {
      clearTimeout(timer);
      rejectUrl(Error(`server exited early (${code}): ${stderr}`));
    });
  });
  const parsed = new URL(url);
  const host = parsed.host;
  const origin = parsed.origin;

  function rawReq(method, path, {headers = {}, payload} = {}) {
    return new Promise((res, rej) => {
      const req = httpRequest(
        {hostname: parsed.hostname, port: parsed.port, path, method, headers},
        resp => {
          const chunks = [];
          resp.on("data", c => chunks.push(c));
          resp.on("end", () => {
            const text = Buffer.concat(chunks).toString("utf8");
            let json = null;
            try { json = JSON.parse(text); } catch {}
            res({status: resp.statusCode, headers: resp.headers, text, json});
          });
        },
      );
      req.on("error", rej);
      if (payload !== undefined) req.write(payload);
      req.end();
    });
  }

  function post(route, data = {}, extraHeaders = {}) {
    return rawReq("POST", route, {
      headers: {
        Host: host,
        Origin: origin,
        "Content-Type": "application/json",
        ...extraHeaders,
      },
      payload: JSON.stringify(data),
    });
  }

  async function stop(signal = "SIGTERM") {
    if (child.exitCode !== null || child.signalCode !== null) return;
    const exited = new Promise(r => child.once("exit", r));
    child.kill(signal);
    await Promise.race([exited, new Promise(r => setTimeout(r, 3000))]);
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  }

  return {child, url, host, origin, rawReq, post, stop};
}

test("debug.mjs has zero unsafe DOM injection sinks and server enforces CSP", async () => {
  const rawSrc = readFileSync(DEBUG_MJS, "utf8");
  const src = rawSrc
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|[^:])\/\/.*$/gm, "$1");
  for (const sink of ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "new Function("]) {
    assert.equal(src.includes(sink), false, `debug.mjs code must not use ${sink}`);
  }
  const {dir} = makeFixture();
  const srv = await startServer(dir);
  try {
    const home = await srv.rawReq("GET", "/", {headers: {Host: srv.host}});
    assert.equal(home.status, 200);
    assert.match(home.headers["content-security-policy"] ?? "", /default-src 'self'/);
    assert.equal(home.headers["x-content-type-options"], "nosniff");
    assert.equal(home.headers["cache-control"], "no-store");
    assert.equal(home.headers["cross-origin-resource-policy"], "same-origin");

    const state = await srv.post("/debug/state", {});
    assert.equal(state.status, 200);
    assert.deepEqual(state.json, {active: false});
    assert.match(state.headers["content-security-policy"] ?? "", /default-src 'self'/);
    assert.equal(state.headers["x-content-type-options"], "nosniff");
  } finally {
    await srv.stop();
    rmSync(dir, {recursive: true, force: true});
  }
});

test("loopback, origin, host, method, and content-type defenses protect /debug/*", async () => {
  const {dir} = makeFixture();
  const srv = await startServer(dir);
  try {
    const getState = await srv.rawReq("GET", "/debug/state", {headers: {Host: srv.host}});
    assert.equal(getState.status, 404);

    const badHost = await srv.post("/debug/state", {}, {Host: "evil.example:80"});
    assert.equal(badHost.status, 403);

    const badOrigin = await srv.post("/debug/state", {}, {Origin: "http://evil.example"});
    assert.equal(badOrigin.status, 403);

    const noOrigin = await srv.rawReq("POST", "/debug/state", {
      headers: {Host: srv.host, "Content-Type": "application/json"},
      payload: "{}",
    });
    assert.equal(noOrigin.status, 403);

    const badType = await srv.post("/debug/state", {}, {"Content-Type": "text/plain"});
    assert.equal(badType.status, 403);

    const badJson = await srv.rawReq("POST", "/debug/state", {
      headers: {Host: srv.host, Origin: srv.origin, "Content-Type": "application/json"},
      payload: "{not-json",
    });
    assert.equal(badJson.status, 400);

    const unknownRoute = await srv.post("/debug/exec", {});
    assert.equal(unknownRoute.status, 404);
  } finally {
    await srv.stop();
    rmSync(dir, {recursive: true, force: true});
  }
});

test("malformed ids, traversal, injection payloads, and symlink escape fail closed with zero orphan children", async () => {
  const {dir} = makeFixture();
  const outsideDir = mkdtempSync(join(tmpdir(), "slime-outside-cedar-"));
  const outsideFile = join(outsideDir, "secret.slime");
  writeFileSync(outsideFile, "fn main() -> i32 { return 99; }\n");
  const linkPath = join(dir, "src", "escape.slime");
  writeFileSync(linkPath, "fn main() -> i64 { 1i64 }\n");

  const srv = await startServer(dir);
  try {
    const proj = await srv.post("/project", {});
    assert.equal(proj.status, 200);
    const escapeId = proj.json.paths.indexOf("src/escape.slime");
    const brokenId = proj.json.paths.indexOf("src/broken.slime");
    assert.ok(escapeId >= 0, "expected escape.slime in paths");
    assert.ok(brokenId >= 0, "expected broken.slime in paths");
    // Replace regular file with symlink escaping project root after server startup.
    unlinkSync(linkPath);
    symlinkSync(outsideFile, linkPath);

    for (const badId of ["../slime.toml", "../../etc/passwd", "0", -1, 1.5, 999, null, "__proto__", "constructor"]) {
      const r = await srv.post("/debug/start", {id: badId});
      assert.equal(r.status, 400, `expected 400 for id=${String(badId)}, got ${r.status}`);
    }
    for (const badFn of ["main; echo PWN", "main --help", "../main", "", 42, null, "main\ninject"]) {
      const r = await srv.post("/debug/start", {id: proj.json.first, fn: badFn});
      assert.equal(r.status, 400, `expected 400 for fn=${String(badFn)}, got ${r.status}`);
    }
    for (const badLines of [[0], [-1], [1.5], ["5"], [1_000_001], "5", Array(129).fill(1)]) {
      const r = await srv.post("/debug/start", {id: proj.json.first, lines: badLines});
      assert.equal(r.status, 400, `expected 400 for lines=${JSON.stringify(badLines).slice(0, 32)}, got ${r.status}`);
    }

    const escapeRes = await srv.post("/debug/start", {id: escapeId});
    assert.equal(escapeRes.status, 409, "symlink escaping project root must be refused");
    assert.deepEqual(listDapPids(dir), []);

    const brokenRes = await srv.post("/debug/start", {id: brokenId});
    assert.ok(brokenRes.status >= 400, "broken file must fail start");
    assert.deepEqual((await srv.post("/debug/state", {})).json, {active: false});
    assert.deepEqual(await waitForZeroPids(dir), []);

    for (const badAction of ["disconnect", "slime/hotSwap", "evaluate", "terminate", "", "__proto__"]) {
      const r = await srv.post("/debug/step", {action: badAction});
      assert.equal(r.status, 400, `expected 400 for action=${badAction}`);
    }
    for (const badFrame of [0, -1, "1", 1.5, null]) {
      const r = await srv.post("/debug/frame", {frameId: badFrame});
      assert.equal(r.status, 400, `expected 400 for frameId=${String(badFrame)}`);
    }
    for (const badRef of [0, -1, "1", 1.5, null]) {
      const r = await srv.post("/debug/variables", {variablesReference: badRef});
      assert.equal(r.status, 400, `expected 400 for variablesReference=${String(badRef)}`);
    }
    for (const badExpr of ["", "   ", "x".repeat(513), 123, null]) {
      const r = await srv.post("/debug/eval", {expression: badExpr});
      assert.equal(r.status, 400, `expected 400 for expr len=${String(badExpr).length}`);
    }

    assert.equal((await srv.post("/debug/hot-swap", {text: "fn main() -> i32 { return 0; }\n"})).status, 409);
    assert.equal((await srv.post("/debug/hot-swap", {text: "fn main() {}\r\n"})).status, 400);
    assert.equal((await srv.post("/debug/hot-swap", {text: "\ud800"})).status, 400);
    assert.equal((await srv.post("/debug/hot-swap", {text: "a".repeat(256 * 1024 + 1)})).status, 413);
    assert.deepEqual(await waitForZeroPids(dir), []);
  } finally {
    await srv.stop();
    rmSync(dir, {recursive: true, force: true});
    rmSync(outsideDir, {recursive: true, force: true});
  }
});

test("live DAP lifecycle: breakpoint, composite inspect, frame select, eval safety, hot-swap source name, restart & SIGTERM cleanup", async () => {
  const {dir, mainSource} = makeFixture();
  const marker = join(dir, "should_not_exist");
  const srv = await startServer(dir);
  try {
    const proj = await srv.post("/project", {});
    const mainId = proj.json.paths.indexOf("src/main.slime");
    const otherId = proj.json.paths.indexOf("src/other.slime");
    assert.ok(mainId >= 0 && otherId >= 0);

    const expectedRel = "dap_cedar_probe/src/main.slime";
    // Start with breakpoint on line 7 (`let acc = sum + bias` inside compute).
    const started = await srv.post("/debug/start", {id: mainId, lines: [7]});
    assert.equal(started.status, 200, JSON.stringify(started.json));
    assert.equal(started.json.active, true);
    assert.equal(started.json.frames[0].source.path, expectedRel);
    assert.equal(started.json.frames[0].source.path.startsWith("/"), false);

    // Reject breakpoint mutation targeting a different fileId while mainId is active.
    assert.equal((await srv.post("/debug/breakpoints", {id: otherId, lines: [1]})).status, 409);
    // Reject bad breakpoint line without destroying active session.
    assert.equal((await srv.post("/debug/breakpoints", {id: mainId, lines: [0]})).status, 400);

    // Continue to breakpoint inside compute.
    const hit = await srv.post("/debug/step", {action: "continue"});
    assert.equal(hit.status, 200);
    assert.equal(hit.json.frames[0].name, "compute");
    assert.equal(hit.json.frames[0].line, 7);
    assert.equal(hit.json.frames[0].source.path, expectedRel);
    assert.ok(hit.json.frames.length >= 2, "expected compute -> main call stack");

    // Expand composite parameter `p: Pair`.
    const params = hit.json.variables.Parameters ?? [];
    const pairVar = params.find(v => v.name === "p");
    assert.ok(pairVar && pairVar.variablesReference > 0, `expected expandable Pair param, got ${JSON.stringify(params)}`);
    const fields = await srv.post("/debug/variables", {variablesReference: pairVar.variablesReference});
    assert.equal(fields.status, 200);
    assert.equal(fields.json.variables.find(v => v.name === "a")?.value, "10i64");
    assert.equal(fields.json.variables.find(v => v.name === "b")?.value, "32i64");

    // Inspect caller frame (`main`) and its payload enum.
    const caller = await srv.post("/debug/frame", {frameId: hit.json.frames[1].id});
    assert.equal(caller.status, 200);
    assert.ok((caller.json.variables.Locals ?? []).some(v => v.name === "item"));
    assert.equal(
      (caller.json.variables.Locals ?? []).find(v => v.name === "mode")?.value,
      "Mode::Active(5i64)",
    );

    // Command/shell injection strings in evaluate must fail closed with no side effects.
    for (const evil of [`$(touch ${marker})`, "`touch " + marker + "`", "1; touch " + marker]) {
      const ev = await srv.post("/debug/eval", {expression: evil, frameId: hit.json.frames[0].id});
      assert.equal(ev.status, 422, `expected 422 for evil eval ${evil}, got ${ev.status}`);
    }
    let markerExists = false;
    try { readFileSync(marker); markerExists = true; } catch {}
    assert.equal(markerExists, false, "evaluate must never execute shell commands");

    const okEval = await srv.post("/debug/eval", {expression: "sum", frameId: hit.json.frames[0].id});
    assert.equal(okEval.status, 200, JSON.stringify(okEval.json));
    assert.equal(okEval.json.result, "42i64");
    const okField = await srv.post("/debug/eval", {expression: "p.a", frameId: hit.json.frames[0].id});
    assert.equal(okField.status, 200, JSON.stringify(okField.json));
    assert.equal(okField.json.result, "10i64");
    const okCall = await srv.post("/debug/eval", {expression: "compute(p, 5i64)", frameId: hit.json.frames[0].id});
    assert.equal(okCall.status, 200, JSON.stringify(okCall.json));
    assert.equal(okCall.json.result, "47i64");

    // Step forward and back; verify both change stop state without error.
    const stepped = await srv.post("/debug/step", {action: "next"});
    assert.equal(stepped.status, 200);
    assert.equal(stepped.json.frames[0].source.path, expectedRel);
    const back = await srv.post("/debug/step", {action: "stepBack"});
    assert.equal(back.status, 200);
    assert.equal(back.json.frames[0].line, 7);
    assert.equal(back.json.frames[0].source.path, expectedRel);

    // Invalid hot-swap must roll back cleanly and keep session + source path intact.
    const genBefore = back.json.generation;
    const badSwap = await srv.post("/debug/hot-swap", {text: "fn compute( { broken syntax"});
    assert.equal(badSwap.status, 200);
    assert.notEqual(badSwap.json.swap.status, "committed");
    assert.equal(badSwap.json.snapshot.generation, genBefore);
    assert.equal(badSwap.json.snapshot.frames[0].source.path, expectedRel);

    // Hot-swap at a non-quiescent frame must either commit safely or roll back without losing source path.
    const edited = mainSource.replace("let acc = sum + bias", "let acc = sum + bias + 100i64");
    const midSwap = await srv.post("/debug/hot-swap", {text: edited});
    assert.equal(midSwap.status, 200);
    assert.equal(midSwap.json.snapshot.frames[0].source.path, expectedRel);
    assert.equal(midSwap.json.snapshot.frames[0].source.path.startsWith("/"), false);

    // Restart while active must leave at most one live child process.
    const restarted = await srv.post("/debug/start", {id: mainId});
    assert.equal(restarted.status, 200);
    assert.equal(listDapPids(dir).length, 1, "restart must kill previous dap child");

    // Valid hot-swap at entry must commit and preserve relative source name.
    const entrySwap = await srv.post("/debug/hot-swap", {text: edited});
    assert.equal(entrySwap.status, 200);
    assert.equal(entrySwap.json.swap.status, "committed", JSON.stringify(entrySwap.json.swap));
    assert.equal(entrySwap.json.snapshot.generation, 1);
    assert.equal(entrySwap.json.snapshot.frames[0].source.path, expectedRel);
    assert.equal(entrySwap.json.snapshot.frames[0].source.path.startsWith("/"), false);
    // Setting a breakpoint using the original fileId after hot-swap must still resolve cleanly.
    const postSwapBp = await srv.post("/debug/breakpoints", {id: mainId, lines: [7]});
    assert.equal(postSwapBp.status, 200);
    assert.equal(postSwapBp.json.breakpoints.length, 1);
    const postSwapHit = await srv.post("/debug/step", {action: "continue"});
    assert.equal(postSwapHit.status, 200);
    assert.equal(postSwapHit.json.frames[0].name, "compute");
    assert.equal(postSwapHit.json.frames[0].source.path, expectedRel);

    // Clean stop terminates the child process.
    const stopped = await srv.post("/debug/stop", {});
    assert.deepEqual(stopped.json, {active: false});
    assert.deepEqual(await waitForZeroPids(dir), [], "stop must leave zero orphan dap children");

    // Start again and kill server with SIGTERM — verify zero orphan dap children survive.
    const started2 = await srv.post("/debug/start", {id: mainId});
    assert.equal(started2.status, 200);
    assert.equal(listDapPids(dir).length, 1);
    await srv.stop("SIGTERM");
    assert.deepEqual(await waitForZeroPids(dir), [], "SIGTERM must not leave orphan dap children");
  } finally {
    await srv.stop();
    rmSync(dir, {recursive: true, force: true});
  }
});
