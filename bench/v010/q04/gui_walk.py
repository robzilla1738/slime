#!/usr/bin/env python3
"""Scripted offline GUI-walk runner for Q04 qualification.

Supports two real modes (zero mocks, zero personal paths):
1. `--mode web`: launches headless Chrome/Chromium via Node CDP pipe, intercepts
   and aborts non-loopback requests via `Fetch.failRequest` before sending,
   runs a type -> paste -> save -> close -> reopen round-trip (or custom
   `--html`), asserts zero JS runtime exceptions and zero external network
   requests, and optionally saves a PNG screenshot.
2. `--mode app --app-binary <exe>`: launches a desktop/CLI binary with a clean
   environment, verifies launch stability or clean exit code, terminates cleanly
   when `--hold-ms > 0`, and rejects crash signals or missing binaries.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from typing import Any

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(HERE))

import inventory as inv_mod  # noqa: E402

DEFAULT_WALK_HTML = """<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Slime Q04 GUI Walk</title>
<body>
  <textarea id="editor" aria-label="Editor"></textarea>
  <button id="save" type="button">Save</button>
  <div id="status">ready</div>
  <script>
    const key = "slime_q04_walk_doc";
    const ed = document.getElementById("editor");
    const st = document.getElementById("status");
    const saved = localStorage.getItem(key);
    if (saved !== null) {
      ed.value = saved;
      st.textContent = "restored";
    }
    document.getElementById("save").addEventListener("click", () => {
      localStorage.setItem(key, ed.value);
      st.textContent = "saved";
    });
  </script>
</body>
</html>
"""

WEB_WALK_MJS = r"""
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [chrome, htmlPath, shotPath, mode] = process.argv.slice(2);
const html = readFileSync(htmlPath, "utf8");
const userDir = mkdtempSync(join(tmpdir(), "slime-q04-gui-"));
const server = createServer((req, res) => {
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  res.end(html);
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();
const baseUrl = `http://127.0.0.1:${port}/`;

const flags = ["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-gpu-sandbox", "--remote-debugging-pipe", `--user-data-dir=${userDir}`];
if (process.platform === "linux") flags.push("--no-sandbox");
const browser = spawn(chrome, flags, { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });

let seq = 0, buf = "", sessionId;
const pending = new Map();
const errors = [];
const requests = [];
const blockedExternal = [];
browser.stdio[4].setEncoding("utf8").on("data", chunk => {
  buf += chunk;
  const parts = buf.split("\0");
  buf = parts.pop();
  for (const raw of parts) {
    if (!raw) continue;
    const msg = JSON.parse(raw);
    if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails?.text || "exception");
    if (msg.method === "Network.requestWillBeSent") requests.push(msg.params.request?.url || "");
    if (msg.method === "Fetch.requestPaused") {
      const reqUrl = msg.params.request?.url || "";
      const requestId = msg.params.requestId;
      const allowed = !reqUrl || reqUrl.startsWith(baseUrl) || reqUrl.startsWith("data:") || reqUrl.startsWith("about:");
      if (allowed) {
        browser.stdio[3].write(JSON.stringify({ id: ++seq, method: "Fetch.continueRequest", params: { requestId }, sessionId }) + "\0");
      } else {
        blockedExternal.push(reqUrl);
        browser.stdio[3].write(JSON.stringify({ id: ++seq, method: "Fetch.failRequest", params: { requestId, errorReason: "BlockedByClient" }, sessionId }) + "\0");
      }
      continue;
    }
    const job = pending.get(msg.id);
    if (!job) continue;
    clearTimeout(job.timer);
    pending.delete(msg.id);
    if (msg.error) job.reject(new Error(msg.error.message));
    else job.resolve(msg.result);
  }
});
function send(method, params = {}) {
  const id = ++seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timeout ${method}`)), 20000);
    pending.set(id, { resolve, reject, timer });
    browser.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + "\0");
  });
}
async function evalJs(expression) {
  const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || expression);
  return r.result.value;
}

try {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  ({ sessionId } = await send("Target.attachToTarget", { targetId, flatten: true }));
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Network.enable");
  await send("Fetch.enable", { patterns: [{ urlPattern: "*" }] });
  const waitLoaded = () => evalJs(`new Promise((resolve, reject) => {
    const start = Date.now();
    (function poll() {
      if (document.readyState === "complete") return resolve(true);
      if (Date.now() - start > 15000) return reject(new Error("page load timed out"));
      setTimeout(poll, 20);
    })();
  })`);
  await send("Page.navigate", { url: baseUrl });
  await waitLoaded();

  const steps = [];
  if (mode === "builtin") {
    const typed = "hello-q04 ";
    const pasted = "pasted-doc";
    await evalJs("document.getElementById('editor').focus()");
    await send("Input.insertText", { text: typed });
    steps.push("type");
    await evalJs(`(() => {
      const ed = document.getElementById('editor');
      ed.value += ${JSON.stringify(pasted)};
      ed.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    steps.push("paste");
    await evalJs("document.getElementById('save').click()");
    const status1 = await evalJs("document.getElementById('status').textContent");
    if (status1 !== "saved") throw new Error(`expected status saved, got ${status1}`);
    steps.push("save");

    // Close target and reopen fresh tab against same origin to verify persistence.
    const oldSession = sessionId;
    sessionId = undefined;
    await send("Target.closeTarget", { targetId });
    steps.push("close");
    const reopened = await send("Target.createTarget", { url: "about:blank" });
    ({ sessionId } = await send("Target.attachToTarget", { targetId: reopened.targetId, flatten: true }));
    void oldSession;
    await send("Runtime.enable");
    await send("Page.enable");
    await send("Network.enable");
    await send("Fetch.enable", { patterns: [{ urlPattern: "*" }] });
    await send("Page.navigate", { url: baseUrl });
    await waitLoaded();
    const restored = await evalJs("document.getElementById('editor').value");
    const status2 = await evalJs("document.getElementById('status').textContent");
    if (restored !== typed + pasted || status2 !== "restored") {
      throw new Error(`reopen mismatch: status=${status2} value=${JSON.stringify(restored)}`);
    }
    steps.push("reopen");
  } else {
    const title = await evalJs("document.title");
    steps.push(`loaded:${title || "untitled"}`);
  }

  if (shotPath) {
    const { data } = await send("Page.captureScreenshot");
    writeFileSync(shotPath, Buffer.from(data, "base64"));
    steps.push("screenshot");
  }
  const external = [...new Set([
    ...blockedExternal,
    ...requests.filter(u => u && !u.startsWith(baseUrl) && !u.startsWith("data:") && !u.startsWith("about:")),
  ])];
  const ok = errors.length === 0 && external.length === 0;
  console.log(JSON.stringify({ ok, steps, runtime_errors: errors, external_requests: external, request_count: requests.length }));
  if (!ok) process.exit(2);
} finally {
  server.close();
  await new Promise(resolve => {
    if (browser.exitCode !== null || browser.signalCode !== null) return resolve();
    const timer = setTimeout(resolve, 2000);
    browser.once("exit", () => { clearTimeout(timer); resolve(); });
    browser.kill();
  });
  try {
    rmSync(userDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  } catch {}
}
"""


def find_chrome() -> str | None:
    env_chrome = os.environ.get("CHROME")
    if env_chrome and Path(env_chrome).is_file():
        return env_chrome
    for cand in (
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chromium-browser"),
    ):
        if cand and Path(cand).is_file():
            return cand
    return None


def run_web_walk(*, html_path: Path | None = None, screenshot: Path | None = None) -> dict[str, Any]:
    chrome = find_chrome()
    if not chrome:
        return {"ok": False, "mode": "web", "error": "Chrome/Chromium not found (set CHROME)"}
    node = shutil.which("node")
    if not node:
        return {"ok": False, "mode": "web", "error": "node not found"}
    with tempfile.TemporaryDirectory(prefix="q04-walk-") as tmp:
        td = Path(tmp)
        script = td / "walk.mjs"
        script.write_text(WEB_WALK_MJS, encoding="utf-8")
        if html_path is None:
            page = td / "walk.html"
            page.write_text(DEFAULT_WALK_HTML, encoding="utf-8")
            walk_mode = "builtin"
        else:
            page = html_path.resolve()
            if not page.is_file():
                return {"ok": False, "mode": "web", "error": f"HTML file missing: {page.name}"}
            walk_mode = "custom"
        shot_arg = str(screenshot.resolve()) if screenshot else ""
        proc = subprocess.run(
            [node, str(script), chrome, str(page), shot_arg, walk_mode],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout).strip()[:800]
            return {"ok": False, "mode": "web", "rc": proc.returncode, "error": inv_mod.redact_text(err, REPO)}
        payload = json.loads(proc.stdout.strip().splitlines()[-1])
        payload["mode"] = "web"
        payload["os"] = platform.system()
        payload["arch"] = platform.machine()
        return payload


def run_app_walk(binary: Path, *, args: list[str] | None = None, hold_ms: int = 250, expect_exit: bool = False) -> dict[str, Any]:
    if not binary.is_file():
        return {"ok": False, "mode": "app", "error": "app binary does not exist"}
    cmd = [str(binary.resolve()), *(args or [])]
    clean_env = {"PATH": os.environ.get("PATH", "")}
    proc = subprocess.Popen(cmd, env=clean_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    t0 = time.monotonic()
    terminated_cleanly = False
    if expect_exit:
        try:
            rc = proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
            return {"ok": False, "mode": "app", "error": "app timed out waiting for exit"}
        ok = rc == 0
    else:
        time.sleep(max(hold_ms, 50) / 1000.0)
        rc = proc.poll()
        if rc is None:
            proc.terminate()
            try:
                rc = proc.wait(timeout=5)
                terminated_cleanly = True
                ok = True
            except subprocess.TimeoutExpired:
                proc.kill()
                rc = proc.wait(timeout=5)
                terminated_cleanly = False
                ok = False
        else:
            ok = rc == 0
    elapsed_ms = round((time.monotonic() - t0) * 1000.0, 2)
    return {
        "ok": ok,
        "mode": "app",
        "os": platform.system(),
        "arch": platform.machine(),
        "exit_code": rc,
        "terminated_cleanly": terminated_cleanly,
        "elapsed_ms": elapsed_ms,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Run Q04 scripted GUI walk (headless Chrome or desktop app launch/quit).")
    ap.add_argument("--mode", choices=("web", "app"), default="web")
    ap.add_argument("--html", type=Path, default=None)
    ap.add_argument("--screenshot", type=Path, default=None)
    ap.add_argument("--app-binary", type=Path, default=None)
    ap.add_argument("--hold-ms", type=int, default=250)
    ap.add_argument("--expect-exit", action="store_true")
    ap.add_argument("--out", type=Path, default=None)
    args = ap.parse_args()

    if args.mode == "web":
        report = run_web_walk(html_path=args.html, screenshot=args.screenshot)
    else:
        if args.app_binary is None:
            ap.error("--app-binary is required for --mode app")
        report = run_app_walk(args.app_binary, hold_ms=args.hold_ms, expect_exit=args.expect_exit)

    leaks = inv_mod.scan_for_leaks(report)
    if leaks:
        report["ok"] = False
        report["leaks"] = leaks
    text = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text, encoding="utf-8")
    print(text, end="")
    return 0 if report.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main())
