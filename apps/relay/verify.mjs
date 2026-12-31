import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const wasmPath = fileURLToPath(new URL("./out/relay.wasm", import.meta.url));
if (!existsSync(wasmPath)) {
  execFileSync("bash", [fileURLToPath(new URL("./build.sh", import.meta.url))], {
    stdio: "inherit",
  });
}
const { start, bytes } = await import("./server.mjs");

const dir = mkdtempSync(tmpdir() + "/relay-");
const game = await start(0, 180);
const chrome = spawn(
  process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  [
    "--headless=new",
    "--no-first-run",
    "--no-default-browser-check",
    "--user-data-dir=" + dir,
    "--disable-background-timer-throttling",
    "--disable-renderer-backgrounding",
    "--remote-debugging-port=0",
  ],
  { stdio: ["ignore", "ignore", "pipe"] },
);
async function until(fn, ms = 8000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const answer = await fn();
    if (answer) return answer;
    await sleep(15);
  }
  throw Error("Timeout: " + fn);
}
let output = "";
chrome.stderr.on("data", (d) => (output += d));
const errors = [];
async function page(port) {
  const res = await fetch(
    "http://127.0.0.1:" + port + "/json/new?about:blank",
    { method: "PUT" },
  );
  const ws = new WebSocket((await res.json()).webSocketDebuggerUrl);
  await new Promise((resolve) => (ws.onopen = resolve));
  let id = 0;
  const pending = new Map();
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.method === "Runtime.exceptionThrown")
      errors.push(m.params.exceptionDetails);
    if (m.id) {
      pending.get(m.id)(m);
      pending.delete(m.id);
    }
  };
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      pending.set(++id, (m) =>
        m.error ? reject(Error(JSON.stringify(m.error))) : resolve(m.result),
      );
      ws.send(JSON.stringify({ method, params, id }));
    });
  await send("Runtime.enable");
  const read = async (expression) =>
    (await send("Runtime.evaluate", { expression, returnByValue: true })).result
      .value;
  const state = () =>
    read(
      "JSON.parse(document.querySelector('canvas')?.dataset.snapshot||'null')",
    );
  const size = (width, height) =>
    send("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: 1,
      mobile: width < 500,
    });
  const shot = async (file) =>
    writeFileSync(
      dir + "/" + file + ".png",
      Buffer.from((await send("Page.captureScreenshot")).data, "base64"),
    );
  await size(1060, 740);
  await send("Page.navigate", { url: game.url });
  await until(state);
  return { send, read, state, size, shot };
}
try {
  const port = (
    await until(
      () => output.match(/DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)/),
      25000,
    ).catch((err) => {
      throw Error(`${err.message}\nChrome stderr:\n${output}`);
    })
  )[1];
  const a = await page(port);
  await a.shot("lobby");
  const b = await page(port);
  await until(async () => (await a.state()).active);
  const from = performance.now();
  await a.send("Input.dispatchKeyEvent", { type: "keyDown", key: "ArrowUp" });
  await sleep(90);
  await a.send("Input.dispatchKeyEvent", { type: "keyUp", key: "ArrowUp" });
  assert.equal(game.seats[0].seq, 0);
  await until(() => game.seats[0].seq > 0);
  const lag = performance.now() - from;
  assert(lag >= 175);
  await b.read(
    "document.querySelector('canvas').dispatchEvent(new PointerEvent('pointermove',{buttons:1,clientY:515}))",
  );
  await until(() => game.sim.state[0] < 270 && game.sim.state[1] > 270);
  await sleep(1200);
  await b.shot("play");
  const token = game.seats[1].key;
  game.seats[1].stream.destroy();
  await until(async () => (await a.state()).paused);
  const frozen = [...game.sim.state];
  await sleep(250);
  assert.deepEqual([...game.sim.state], frozen);
  await until(async () => (await b.state()).active && game.seats[1].stream);
  assert.equal(game.seats[1].key, token);
  const tick = await until(async () => {
    const [left, right] = await Promise.all([a.state(), b.state()]);
    if (
      !left.active ||
      left.tick !== right.tick ||
      left.state.join() !== [...game.sim.state].join()
    )
      return;
    assert.deepEqual(left, right);
    return left.tick;
  });
  // Center both boats so the match has a bounded ending.
  for (const page of [a, b]) {
    await page.read(
      "document.querySelector('canvas').dispatchEvent(new PointerEvent('pointermove',{buttons:1,clientY:370}))",
    );
  }
  await b.size(390, 844);
  await sleep(100);
  await b.shot("mobile");
  assert(await b.read("document.body.scrollWidth<=innerWidth"));
  await until(
    async () => (await a.state()).state.slice(6, 8).includes(5),
    30000,
  );
  await until(
    async () => await b.read("!document.querySelector('button').hidden"),
  );
  for (const client of [a, b])
    await client.read("document.querySelector('button').click()");
  await until(async () => (await a.state()).state.slice(6, 8).join() === "0,0");
  assert.deepEqual(errors, []);
  console.log({ dir, bytes, lag, tick, rematch: true });
} finally {
  const exited = new Promise((resolve) => chrome.once("exit", resolve));
  chrome.kill();
  await Promise.race([exited, sleep(3000)]);
  if (chrome.exitCode === null && chrome.signalCode === null) {
    chrome.kill("SIGKILL");
    await exited;
  }
  game.close();
  if (process.env.RELAY_KEEP_SHOTS === "1") {
    console.log(dir);
  } else {
    rmSync(dir, { recursive: true, force: true });
  }
}
