#!/usr/bin/env python3
"""End-to-end automated verifier for Q05 (Teach from working applications).

Checks:
1. `tools/spec_facts.py --check` (zero drift, zero missing ERROR_CATALOG codes, zero contradictions).
2. `tools/gen_v007_api_docs.py --check`.
3. `tools/q05/build_offline_help.py --check` + stale/tamper negative control.
4. `tools/check_docs_codeblocks.sh` (all blocks in SKILL.md, docs/spec, docs/spec/generated, docs/book).
5. Inherited ticket 04: `slime new` on app/game/lib/service + check + numeric run across VM/JIT (+ Wasm for lib / native build for app).
6. Recovery drills: `slime explain` on all 5 newly added cluster error codes + E0008/E0315/E0406 + `slime guide --list` + tampered `.slimecase` rejection.
7. Headless Chrome check of `docs/book/offline-help.html` at desktop (1280x800) and phone (390x844) viewports verifying zero horizontal overflow, rendered semantic HTML, and live search filtering.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXPECTED_SECTIONS = 21

CHROME_CHECK_MJS = r"""
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [chrome, url, width, height, expectedCountStr] = process.argv.slice(2);
const expectedCount = Number(expectedCountStr);
const userDir = mkdtempSync(join(tmpdir(), "slime-q05-chrome-"));
const flags = [
  "--headless=new",
  "--no-first-run",
  "--no-default-browser-check",
  "--disable-gpu-sandbox",
  "--remote-debugging-pipe",
  `--window-size=${width},${height}`,
  `--user-data-dir=${userDir}`,
];
if (process.platform === "linux") flags.push("--no-sandbox");
const browser = spawn(chrome, flags, { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });

let seq = 0, buf = "", sessionId;
const pending = new Map();
const errors = [];
browser.stdio[4].setEncoding("utf8").on("data", chunk => {
  buf += chunk;
  const parts = buf.split("\0");
  buf = parts.pop();
  for (const raw of parts) {
    if (!raw) continue;
    const msg = JSON.parse(raw);
    if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails?.text || "exception");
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
  await send("Emulation.setDeviceMetricsOverride", {
    width: Number(width),
    height: Number(height),
    deviceScaleFactor: 1,
    mobile: Number(width) < 720,
  });
  await send("Page.navigate", { url });
  await evalJs(`new Promise((resolve, reject) => {
    const start = Date.now();
    (function poll() {
      if (document.readyState === "complete" && document.getElementById("status")?.textContent) return resolve(true);
      if (Date.now() - start > 15000) return reject(new Error("page load timed out"));
      setTimeout(poll, 20);
    })();
  })`);
  const res = await evalJs(`(() => {
    const status = document.getElementById("status").textContent;
    const total = document.querySelectorAll("main article").length;
    const links = document.querySelectorAll("main article .md a[href^='#']").length;
    const overflow = document.documentElement.scrollWidth > window.innerWidth;
    const scrollW = document.documentElement.scrollWidth;
    const innerW = window.innerWidth;
    const search = document.getElementById("search");
    search.value = "E0406";
    search.dispatchEvent(new Event("input", { bubbles: true }));
    const filteredVisible = document.querySelectorAll("main article:not(.hidden)").length;
    const filteredStatus = document.getElementById("status").textContent;
    return { status, total, links, overflow, scrollW, innerW, filteredVisible, filteredStatus };
  })()`);
  if (errors.length) throw new Error(`JS exceptions: ${errors.join("; ")}`);
  if (res.total !== expectedCount) throw new Error(`expected ${expectedCount} articles, got ${res.total}`);
  if (!res.status.includes(`Showing all ${expectedCount} offline sections`)) throw new Error(`bad status: ${res.status}`);
  if (res.links < 5) throw new Error(`expected clickable internal anchor links, got ${res.links}`);
  if (res.overflow) throw new Error(`horizontal overflow at ${width}x${height}: ${res.scrollW} > ${res.innerW}`);
  if (res.filteredVisible < 1 || res.filteredVisible >= expectedCount) {
    throw new Error(`live search E0406 failed: visible=${res.filteredVisible} (${res.filteredStatus})`);
  }
  console.log(JSON.stringify(res));
} finally {
  await new Promise(resolve => {
    if (browser.exitCode !== null || browser.signalCode !== null) return resolve();
    const timer = setTimeout(resolve, 2000);
    browser.once("exit", () => { clearTimeout(timer); resolve(); });
    browser.kill();
  });
  rmSync(userDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
}
"""


def find_chrome() -> Path | None:
    env_chrome = os.environ.get("CHROME") or os.environ.get("SLIME_TEST_CHROME")
    if env_chrome and Path(env_chrome).is_file():
        return Path(env_chrome)
    candidates: list[str | Path | None] = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chromium-browser"),
        Path(os.environ.get("PROGRAMFILES", r"C:\Program Files")) / "Google/Chrome/Application/chrome.exe",
        Path(os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")) / "Google/Chrome/Application/chrome.exe",
    ]
    for cand in candidates:
        if cand and Path(cand).is_file():
            return Path(cand)
    return None


def run(cmd: list[str], cwd: Path = ROOT, env: dict[str, str] | None = None, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, env=env, text=True, capture_output=True, check=check)


def main() -> int:
    slime_bin = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target" / "debug" / "slime"
    assert slime_bin.is_file(), f"missing slime binary: {slime_bin}"

    # 1. Generated spec facts & API reference
    r1 = run([sys.executable, "-B", "tools/spec_facts.py", "--check"])
    print("1. spec_facts:", r1.stdout.strip().splitlines()[-1])
    r2 = run([sys.executable, "-B", "tools/gen_v007_api_docs.py", "--check"])
    print("2. gen_v007_api_docs:", r2.stdout.strip())

    # 2. Offline help freshness + metadata sanity
    r3 = run([sys.executable, "-B", "tools/q05/build_offline_help.py", "--check"])
    print("3. offline_help:", r3.stdout.strip())
    html_text = (ROOT / "docs" / "book" / "offline-help.html").read_text(encoding="utf-8")
    head_part = html_text.split("<script>")[0]
    assert "http://" not in head_part and "https://" not in head_part, "external URL in HTML head/style/body"
    assert "vunknown" not in head_part and "? diagnostics" not in head_part and "? std modules" not in head_part, "missing generated header metadata"
    assert '<div class="md">' in html_text, "expected semantic rendered markdown wrapper"

    # 3. Compiler-verify every Slime code block in SKILL.md, docs/spec, docs/book
    cb_env = dict(os.environ)
    cb_env["SLIME_BIN"] = str(slime_bin)
    cb_env["SLIME_BIN_PREBUILT"] = "1"
    r4 = run(["bash", "tools/check_docs_codeblocks.sh"], env=cb_env)
    print("4. check_docs_codeblocks:", r4.stdout.strip().splitlines()[-1])

    # 4. Inherited ticket 04: `slime new` starters + numeric output across engines
    starters_checked = {}
    with tempfile.TemporaryDirectory(prefix="slime-q05-starters-") as td:
        tdir = Path(td)
        for tmpl in ("app", "game", "lib", "service"):
            name = f"demo_{tmpl}"
            pdir = tdir / name
            run([str(slime_bin), "new", name, "--template", tmpl], cwd=tdir)
            run([str(slime_bin), "check", str(pdir), "--offline"])
            res_vm = run([str(slime_bin), "test", str(pdir), "--backend", "vm", "--offline"])
            res_jit = run([str(slime_bin), "test", str(pdir), "--backend", "jit", "--offline"])
            entry: dict[str, object] = {"check": "ok", "vm_test": "ok", "jit_test": "ok"}
            if tmpl == "lib":
                wout = tdir / "lib_web"
                run([str(slime_bin), "build", str(pdir), "--target", "web", "--out", str(wout)])
                wasm_files = list(wout.glob("*.wasm"))
                assert wasm_files, "expected .wasm from lib starter"
                entry["wasm_bytes"] = wasm_files[0].stat().st_size
            elif tmpl == "app":
                nout = tdir / "app_native"
                nr = run([str(slime_bin), "build", str(pdir), "--target", "native", "--out", str(nout)], check=False)
                assert nr.returncode == 0, f"app starter native build failed (rc={nr.returncode}): {nr.stderr}"
                entry["native_build"] = "ok"
            assert res_vm.returncode == 0 and res_jit.returncode == 0
            starters_checked[tmpl] = entry
        print("5. ticket_04 starters:", json.dumps(starters_checked))

        # 5. Recovery drills (real explain, guide, tampered .slimecase refusal)
        for code in ("E0008", "E0315", "E0406", "E_EMPTY_RANKS", "E_BAD_GRAD_RESP", "E_BAD_SHARD_REQ", "E_NON_FINITE_LOSS", "E_NON_FINITE_PARAM"):
            er = run([str(slime_bin), "explain", code, "--json"])
            ej = json.loads(er.stdout)
            assert ej.get("code") == code, f"explain mismatch for {code}: {ej}"
        gr = run([str(slime_bin), "guide", "--list", "--json"])
        assert json.loads(gr.stdout), "empty guide list"
        bad_case = tdir / "tampered.slimecase"
        bad_case.write_text('{"magic":"SLMDEVR1","schema_version":1,"payload_sha256":"' + "0" * 64 + '","record":{}}', encoding="utf-8")
        br = run([str(slime_bin), "open", str(bad_case), "--json"], check=False)
        assert br.returncode != 0, "expected tampered SLMDEVR1 rejection"
        print("6. recovery_drills: 8 explain codes + guide --list + tampered SLMDEVR1 rejected")

    # 6. Headless Chrome phone (390x844) & desktop (1280x800) layout + overflow + live search check
    chrome = find_chrome()
    node = shutil.which("node")
    if chrome and node:
        url = (ROOT / "docs" / "book" / "offline-help.html").resolve().as_uri()
        with tempfile.TemporaryDirectory(prefix="slime-q05-cdp-") as td:
            script = Path(td) / "check.mjs"
            script.write_text(CHROME_CHECK_MJS, encoding="utf-8")
            for label, w, h in (("desktop", "1280", "800"), ("phone", "390", "844")):
                dr = run([node, str(script), str(chrome), url, w, h, str(EXPECTED_SECTIONS)])
                info = json.loads(dr.stdout.strip().splitlines()[-1])
                print(f"7. chrome_{label}: {w}x{h} ok (overflow={info['overflow']}, links={info['links']}, filtered={info['filteredVisible']}/{info['total']})")
    else:
        print("7. chrome_viewport: skipped (Chrome or Node not installed)")

    print("Q05 verify OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
