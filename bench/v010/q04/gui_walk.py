#!/usr/bin/env python3
"""Scripted offline GUI-walk runner for Q04 qualification.

Supports real Slime web apps and desktop apps (zero mocks, zero fake paste, zero personal paths):
1. `--mode web`:
   - default (no `--html`/`--app-dir`/`--real-app`): compiles a real Slime Wasm
     document-checksum module via `SLIME_BIN`, serves it with its generated
     `.mjs` host over loopback HTTP (blocking non-loopback requests via
     `Fetch.failRequest`), drives real `Input.insertText` -> real clipboard
     paste (`commands: ["paste"]`, asserting a real `paste` event fired) ->
     Slime-Wasm-verified save -> close -> reopen round-trip.
   - `--real-app orbit`: builds `apps/orbit/build.mjs --mini` with `SLIME_BIN`,
     loads `mini.html`, clicks `Pause` and `Reset`, and checks canvas/errors.
   - `--app-dir <dir>` or `--html <file>`: serves a real directory/page with
     strict path containment and proper MIME types (`.html`, `.mjs`, `.wasm`, ...).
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

SLIME_DOC_SOURCE = """@export
pub fn doc_hash_byte(hash: u32, b: u32) -> u32 {
    (hash ^ (b & 255u32)).wrapping_mul(16777619u32)
}

@export
pub fn doc_accept_len(n: u32) -> u32 {
    if n <= 1048576u32 { 1u32 } else { 0u32 }
}
"""

SLIME_DOC_HTML = """<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Slime Q04 Wasm Document Walk</title>
<body>
  <textarea id="editor" aria-label="Editor"></textarea>
  <button id="save" type="button">Save</button>
  <div id="status">loading</div>
  <div id="checksum"></div>
  <script type="module">
    import { loadQ04Doc } from "./q04_doc.mjs";
    const key = "slime_q04_wasm_doc";
    const chkKey = "slime_q04_wasm_chk";
    const ed = document.getElementById("editor");
    const st = document.getElementById("status");
    const chkEl = document.getElementById("checksum");
    const encoder = new TextEncoder();
    const bytes = await fetch("./q04_doc.wasm").then((r) => {
      if (!r.ok) throw new Error(`wasm fetch failed: ${r.status}`);
      return r.arrayBuffer();
    });
    const lib = await loadQ04Doc(new Uint8Array(bytes));
    function slimeHash(text) {
      const data = encoder.encode(text);
      if (lib.doc_accept_len(data.length) !== 1) throw new Error("document exceeds Slime Wasm limit");
      let h = 2166136261 >>> 0;
      for (const b of data) h = lib.doc_hash_byte(h >>> 0, b) >>> 0;
      return h >>> 0;
    }
    window.__slimePasteCount = 0;
    ed.addEventListener("paste", () => { window.__slimePasteCount++; });
    const saved = localStorage.getItem(key);
    const savedChk = localStorage.getItem(chkKey);
    if (saved !== null) {
      const got = String(slimeHash(saved));
      if (savedChk !== got) throw new Error(`checksum mismatch on restore: ${savedChk} vs ${got}`);
      ed.value = saved;
      chkEl.textContent = got;
      st.textContent = "restored";
    } else {
      st.textContent = "ready";
    }
    document.getElementById("save").addEventListener("click", () => {
      const h = String(slimeHash(ed.value));
      localStorage.setItem(key, ed.value);
      localStorage.setItem(chkKey, h);
      chkEl.textContent = h;
      st.textContent = "saved";
    });
    window.__slimeReady = true;
  </script>
</body>
</html>
"""

WEB_WALK_MJS = r"""
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";

const [chrome, serveDirRaw, entryFile, shotPath, mode] = process.argv.slice(2);
const serveDir = resolve(serveDirRaw);
const userDir = mkdtempSync(join(tmpdir(), "slime-q04-gui-"));
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};
const server = createServer((req, res) => {
  let urlPath;
  try {
    urlPath = decodeURIComponent((req.url || "/").split("?")[0]);
  } catch {
    res.writeHead(400, { "content-type": "text/plain; charset=utf-8" });
    res.end("bad request");
    return;
  }
  const rel = urlPath === "/" ? entryFile : urlPath.replace(/^\/+/, "");
  const full = resolve(serveDir, rel);
  let realRoot, realFull;
  try {
    realRoot = realpathSync(serveDir);
    realFull = realpathSync(full);
  } catch (err) {
    if (["ENOENT", "ENOTDIR", "ELOOP", "EACCES", "ERR_INVALID_ARG_VALUE"].includes(err?.code)) {
      res.writeHead(404, { "content-type": "text/plain; charset=utf-8" });
      res.end("not found");
      return;
    }
    throw err;
  }
  const inLexicalRoot = full === serveDir || full.startsWith(serveDir + sep);
  const inRealRoot = realFull === realRoot || realFull.startsWith(realRoot + sep);
  if (!inLexicalRoot || !inRealRoot || !statSync(realFull).isFile()) {
    res.writeHead(404, { "content-type": "text/plain; charset=utf-8" });
    res.end("not found");
    return;
  }
  res.writeHead(200, { "content-type": MIME[extname(realFull)] || "application/octet-stream" });
  res.end(readFileSync(realFull));
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();
const baseUrl = `http://127.0.0.1:${port}/`;

const flags = [
  "--headless=new",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-gpu-sandbox",
  "--remote-debugging-pipe",
  `--user-data-dir=${userDir}`,
];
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
function send(method, params = {}, sid = sessionId) {
  const id = ++seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timeout ${method}`)), 20000);
    pending.set(id, { resolve, reject, timer });
    browser.stdio[3].write(JSON.stringify({ id, method, params, ...(sid ? { sessionId: sid } : {}) }) + "\0");
  });
}
async function evalJs(expression) {
  const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || expression);
  return r.result.value;
}
async function enablePage() {
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Network.enable");
  await send("Fetch.enable", { patterns: [{ urlPattern: "*" }] });
}
async function waitLoaded(readyExpr = "document.readyState === 'complete'") {
  const start = Date.now();
  while (Date.now() - start <= 15000) {
    if (errors.length) throw new Error(`page exception during load: ${errors.join("; ")}`);
    const ok = await evalJs(`Boolean(${readyExpr})`);
    if (ok) return true;
    await new Promise(r => setTimeout(r, 20));
  }
  throw new Error(`page load timed out waiting for: ${readyExpr}`);
}

try {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" }, undefined);
  ({ sessionId } = await send("Target.attachToTarget", { targetId, flatten: true }, undefined));
  await enablePage();
  await send("Page.navigate", { url: baseUrl });
  await waitLoaded(mode === "slime-doc" ? "window.__slimeReady === true" : "document.readyState === 'complete'");

  const steps = [];
  if (mode === "slime-doc") {
    await send("Browser.grantPermissions", {
      origin: baseUrl.slice(0, -1),
      permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"],
    }, undefined);
    const typed = "hello-q04 ";
    const pasted = "pasted-doc";
    await evalJs("document.getElementById('editor').focus()");
    await send("Input.insertText", { text: typed });
    steps.push("type");

    // Real clipboard write + real CDP paste keystroke (never mutating ed.value directly).
    await evalJs(`navigator.clipboard.writeText(${JSON.stringify(pasted)})`);
    const mod = process.platform === "darwin" ? 4 : 2;
    await send("Input.dispatchKeyEvent", {
      type: "keyDown",
      modifiers: mod,
      key: "v",
      code: "KeyV",
      windowsVirtualKeyCode: 86,
      commands: ["paste"],
    });
    await send("Input.dispatchKeyEvent", {
      type: "keyUp",
      modifiers: mod,
      key: "v",
      code: "KeyV",
      windowsVirtualKeyCode: 86,
    });
    const afterPaste = await evalJs("({ value: document.getElementById('editor').value, pastes: window.__slimePasteCount })");
    if (afterPaste.pastes < 1 || afterPaste.value !== typed + pasted) {
      throw new Error(`real clipboard paste failed: ${JSON.stringify(afterPaste)}`);
    }
    steps.push("paste");

    await evalJs("document.getElementById('save').click()");
    const savedState = await evalJs("({ status: document.getElementById('status').textContent, chk: document.getElementById('checksum').textContent })");
    if (savedState.status !== "saved" || !/^\d+$/.test(savedState.chk)) {
      throw new Error(`expected Slime Wasm saved state, got ${JSON.stringify(savedState)}`);
    }
    steps.push("save");

    sessionId = undefined;
    await send("Target.closeTarget", { targetId }, undefined);
    steps.push("close");
    const reopened = await send("Target.createTarget", { url: "about:blank" }, undefined);
    ({ sessionId } = await send("Target.attachToTarget", { targetId: reopened.targetId, flatten: true }, undefined));
    await enablePage();
    await send("Page.navigate", { url: baseUrl });
    await waitLoaded("window.__slimeReady === true");
    const restored = await evalJs("({ value: document.getElementById('editor').value, status: document.getElementById('status').textContent, chk: document.getElementById('checksum').textContent })");
    if (restored.value !== typed + pasted || restored.status !== "restored" || restored.chk !== savedState.chk) {
      throw new Error(`reopen mismatch: ${JSON.stringify(restored)} vs ${JSON.stringify(savedState)}`);
    }
    steps.push("reopen");
  } else if (mode === "orbit") {
    await waitLoaded("Boolean(document.querySelector('canvas')) && document.getElementById('s')?.textContent !== 'Loading…' && Boolean(globalThis.orbitMini)");
    steps.push("loaded:orbit");
    const toggled = await evalJs(`(() => {
      const btn = document.getElementById("p");
      if (!btn) throw new Error("missing #p pause button");
      const before = globalThis.orbitMini.state().paused;
      btn.click();
      const after = globalThis.orbitMini.state().paused;
      const expectedLabel = after ? "Play" : "Pause";
      if (after === before || btn.textContent !== expectedLabel) {
        throw new Error(\`#p toggle failed: before=\${before} after=\${after} label=\${btn.textContent}\`);
      }
      if (!after) {
        btn.click();
        if (!globalThis.orbitMini.state().paused || btn.textContent !== "Play") {
          throw new Error("second #p click did not pause orbit");
        }
      }
      return { before, after };
    })()`);
    if (typeof toggled.after !== "boolean") throw new Error("invalid orbit pause toggle result");
    steps.push("pause");
    const resetCheck = await evalJs(`(() => {
      const btn = document.getElementById("r");
      if (!btn) throw new Error("missing #r reset button");
      if (globalThis.orbitMini.state().steps === 0) globalThis.orbitMini.stepOnce();
      const beforeSteps = globalThis.orbitMini.state().steps;
      btn.click();
      const afterSteps = globalThis.orbitMini.state().steps;
      if (beforeSteps < 1 || afterSteps !== 0) {
        throw new Error(\`#r reset failed: before=\${beforeSteps} after=\${afterSteps}\`);
      }
      return { beforeSteps, afterSteps };
    })()`);
    if (resetCheck.afterSteps !== 0) throw new Error("orbit reset did not zero steps");
    steps.push("reset");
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
    env_chrome = os.environ.get("CHROME") or os.environ.get("SLIME_TEST_CHROME")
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


def find_slime_bin(explicit: Path | None = None) -> Path | None:
    if explicit is not None:
        return explicit if explicit.is_file() else None
    env_bin = os.environ.get("SLIME_BIN")
    if env_bin:
        p = Path(env_bin)
        return p if p.is_file() else None
    for rel in ("target/release/slime", "target/debug/slime"):
        cand = REPO / rel
        if cand.is_file():
            return cand
    return None


def run_web_walk(
    *,
    html_path: Path | None = None,
    app_dir: Path | None = None,
    real_app: str | None = None,
    slime_bin: Path | None = None,
    screenshot: Path | None = None,
) -> dict[str, Any]:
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
        if html_path is not None:
            page = html_path.resolve()
            if not page.is_file():
                return {"ok": False, "mode": "web", "error": f"HTML file missing: {page.name}"}
            serve_dir, entry_file, walk_mode = page.parent, page.name, "custom"
        elif app_dir is not None:
            d = app_dir.resolve()
            entry = d / "index.html"
            if not entry.is_file():
                return {"ok": False, "mode": "web", "error": "app_dir missing index.html"}
            serve_dir, entry_file, walk_mode = d, "index.html", "custom"
        elif real_app == "orbit":
            slime = find_slime_bin(slime_bin)
            if not slime:
                return {"ok": False, "mode": "web", "error": "SLIME_BIN not found to build apps/orbit"}
            out_dir = td / "orbit"
            build = subprocess.run(
                [node, str(REPO / "apps/orbit/build.mjs"), str(out_dir), "--mini"],
                env={**os.environ, "SLIME_BIN": str(slime)},
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            if build.returncode != 0 or not (out_dir / "mini.html").is_file():
                return {"ok": False, "mode": "web", "error": inv_mod.redact_text((build.stderr or build.stdout)[:400], REPO)}
            serve_dir, entry_file, walk_mode = out_dir, "mini.html", "orbit"
        elif real_app is not None:
            return {"ok": False, "mode": "web", "error": f"unknown real_app: {real_app}"}
        else:
            slime = find_slime_bin(slime_bin)
            if not slime:
                return {"ok": False, "mode": "web", "error": "SLIME_BIN not found to build Slime Wasm document walk"}
            doc_src = td / "q04_doc.slime"
            doc_src.write_text(SLIME_DOC_SOURCE, encoding="utf-8")
            out_dir = td / "doc_web"
            build = subprocess.run(
                [str(slime), "build", str(doc_src), "--lib", "--target", "web", "--release", "--out", str(out_dir)],
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            if build.returncode != 0 or not (out_dir / "q04_doc.wasm").is_file():
                return {"ok": False, "mode": "web", "error": inv_mod.redact_text((build.stderr or build.stdout)[:400], REPO)}
            (out_dir / "index.html").write_text(SLIME_DOC_HTML, encoding="utf-8")
            serve_dir, entry_file, walk_mode = out_dir, "index.html", "slime-doc"

        shot_arg = str(screenshot.resolve()) if screenshot else ""
        proc = subprocess.run(
            [node, str(script), chrome, str(serve_dir), entry_file, shot_arg, walk_mode],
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
        payload["walk_kind"] = walk_mode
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
    ap = argparse.ArgumentParser(description="Run Q04 scripted GUI walk (real Slime Wasm web app or desktop app launch/quit).")
    ap.add_argument("--mode", choices=("web", "app"), default="web")
    ap.add_argument("--html", type=Path, default=None)
    ap.add_argument("--app-dir", type=Path, default=None)
    ap.add_argument("--real-app", choices=("orbit",), default=None)
    ap.add_argument("--slime", type=Path, default=None)
    ap.add_argument("--screenshot", type=Path, default=None)
    ap.add_argument("--app-binary", type=Path, default=None)
    ap.add_argument("--hold-ms", type=int, default=250)
    ap.add_argument("--expect-exit", action="store_true")
    ap.add_argument("--out", type=Path, default=None)
    args = ap.parse_args()

    if args.mode == "web":
        report = run_web_walk(
            html_path=args.html,
            app_dir=args.app_dir,
            real_app=args.real_app,
            slime_bin=args.slime,
            screenshot=args.screenshot,
        )
    else:
        if args.app_binary is None:
            ap.error("--app-binary is required for --mode app")
        report = run_app_walk(args.app_binary, hold_ms=args.hold_ms, expect_exit=args.expect_exit)

    leaks = inv_mod.scan_for_leaks(report)
    if leaks:
        report["ok"] = False
        report["leaks"] = leaks
    text = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text, encoding="utf-8")
    print(text, end="")
    return 0 if report.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main())
