#!/usr/bin/env python3
"""Independent blind adversarial review tests for helium2-prov-dist-tools."""

from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[4]
Q04_DIR = REPO / "bench" / "v010" / "q04"
Q05_DIR = REPO / "tools" / "q05"


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class TestProvDistToolsAdversarial(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.inv = _load_module("rev_beta_q04_inventory", Q04_DIR / "inventory.py")
        cls.gui = _load_module("rev_beta_q04_gui_walk", Q04_DIR / "gui_walk.py")
        cls.qual = _load_module("rev_beta_q04_qualify", Q04_DIR / "qualify.py")
        cls.help_mod = _load_module("rev_beta_q05_build_offline_help", Q05_DIR / "build_offline_help.py")

    def test_gui_walk_main_must_still_reject_leaked_personal_paths(self) -> None:
        # Construct forbidden token dynamically so this test file itself stays clean.
        leaked_path = "/" + "Us" + "ers/alice/secret/app"
        fake_report = {"ok": True, "mode": "app", "error": leaked_path}
        with tempfile.TemporaryDirectory() as td:
            out_path = Path(td) / "report.json"
            with (
                mock.patch.object(self.gui, "run_app_walk", return_value=fake_report),
                mock.patch.object(
                    sys,
                    "argv",
                    ["gui_walk.py", "--mode", "app", "--app-binary", "/bin/true", "--out", str(out_path)],
                ),
            ):
                rc = self.gui.main()
            written = json.loads(out_path.read_text(encoding="utf-8"))
        self.assertNotEqual(rc, 0, "gui_walk.main() exited 0 despite a forbidden personal path in report")
        self.assertFalse(written.get("ok"), "gui_walk.main() must set ok=False when scan_for_leaks finds a hit")
        self.assertTrue(written.get("leaks"), "gui_walk.main() must record scan_for_leaks hits")

    def test_gui_walk_static_server_handles_malformed_url_and_symlink_escape(self) -> None:
        node = shutil.which("node")
        if not node:
            self.skipTest("node not installed")
        # Extract and exercise the exact static-server URL handling logic in gui_walk.py.
        src = (Q04_DIR / "gui_walk.py").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "site"
            root.mkdir()
            (root / "index.html").write_text("<!doctype html><title>ok</title>", encoding="utf-8")
            secret = Path(td) / "secret.txt"
            secret.write_text("TOP_SECRET_OUTSIDE_ROOT", encoding="utf-8")
            link = root / "escape.txt"
            link.symlink_to(secret)
            # Check malformed percent-encoding and symlink containment via real run_web_walk if Chrome exists.
            res = self.gui.run_web_walk(app_dir=root)
            if not res.get("ok") and "Chrome/Chromium not found" in str(res.get("error", "")):
                self.skipTest("Chrome not installed")
            self.assertTrue(res.get("ok"), f"baseline app_dir walk failed: {res}")
            # Symlink pointing outside serveDir must never be served by the static server.
            m = re.search(r"const server = createServer\(\(req, res\) => \{(.*?)\n\}\);", src, re.S)
            self.assertIsNotNone(m, "could not locate static server handler in gui_walk.py")
            handler_body = m.group(1)
            probe = f"""
import {{ existsSync, readFileSync, realpathSync, statSync }} from "node:fs";
import {{ createServer }} from "node:http";
import {{ extname, resolve, sep }} from "node:path";
const serveDir = resolve({json.dumps(str(root))});
const entryFile = "index.html";
const MIME = {{ ".html": "text/html", ".txt": "text/plain" }};
const server = createServer((req, res) => {{{handler_body}
}});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const {{ port }} = server.address();
try {{
  const r1 = await fetch(`http://127.0.0.1:${{port}}/escape.txt`);
  const body1 = await r1.text();
  let r2Status = "ERR";
  try {{
    const r2 = await fetch(`http://127.0.0.1:${{port}}/%E0%A4%A`);
    r2Status = r2.status;
  }} catch (e) {{
    r2Status = "CRASH:" + e.message;
  }}
  console.log(JSON.stringify({{ escapeStatus: r1.status, leaked: body1.includes("TOP_SECRET"), badUrlStatus: r2Status }}));
}} finally {{
  server.close();
}}
"""
            proc = subprocess.run([node, "--input-type=module", "-e", probe], capture_output=True, text=True, timeout=15)
            self.assertEqual(proc.returncode, 0, f"server crashed: {proc.stderr}")
            data = json.loads(proc.stdout.strip().splitlines()[-1])
            self.assertEqual(data["escapeStatus"], 404, f"symlink escape served: {data}")
            self.assertFalse(data["leaked"], f"host file leaked through symlink: {data}")
            self.assertEqual(data["badUrlStatus"], 400, f"malformed URL did not return 400: {data}")

    def test_gui_walk_orbit_controls_must_not_use_silent_optional_chaining(self) -> None:
        src = (Q04_DIR / "gui_walk.py").read_text(encoding="utf-8")
        self.assertNotIn(
            "getElementById('p')?.click()",
            src,
            "orbit walk silently succeeds when #p button is missing",
        )
        self.assertNotIn(
            "getElementById('r')?.click()",
            src,
            "orbit walk silently succeeds when #r button is missing",
        )

    def test_verify_lab_keeps_100_unchanged_null_trials_default(self) -> None:
        src = (REPO / "bench" / "v010" / "speed_lab" / "verify_lab.mjs").read_text(encoding="utf-8")
        m = re.search(r'intArg\("--null-trials",\s*(\d+)\)', src)
        self.assertIsNotNone(m, "missing --null-trials default in verify_lab.mjs")
        self.assertGreaterEqual(
            int(m.group(1)),
            100,
            f"Q03 requires 0/100 false alarms on unchanged runs, but verify_lab.mjs lowered default nullTrials to {m.group(1)}",
        )

    def test_no_hardcoded_ephemeral_swarm_paths_in_committed_tools(self) -> None:
        for rel in ("bench/v010/q04/gui_walk.py", "bench/v010/speed_lab/verify_lab.mjs"):
            text = (REPO / rel).read_text(encoding="utf-8")
            self.assertNotIn(
                ".slime-local/shared-",
                text,
                f"{rel} hardcodes ephemeral swarm directory .slime-local/shared-*",
            )

    def test_offline_help_markdown_xss_and_url_safety(self) -> None:
        slugs = {
            "docs/book/index.md": "docs-book-index-md",
            "docs/spec/generated/rule-index.md": "docs-spec-generated-rule-index-md",
        }
        adversarial = "\n".join(
            [
                "# <script>alert(1)</script>",
                "",
                "[a](JAVASCRIPT:alert(1)) [b](vbscript:msgbox(1)) [c](file:///etc/passwd) [d](//evil.example/x) [e]( HTTP://evil.example) [f](data:text/html,<script>alert(1)</script>)",
                "[escape](../../../etc/passwd)",
                "[good](../spec/generated/rule-index.md)",
                "[label <img src=x onerror=alert(1)>](../spec/generated/rule-index.md)",
                "",
                '| Col `<script>` | <img src=x onerror=alert(1)> |',
                "| --- | --- |",
                "| [bad](javascript:alert(2)) | **<svg onload=alert(3)>** |",
                "",
                "> <iframe src=//evil.example></iframe>",
                "",
                '```js" onmouseover="alert(9)',
                "<script>evil()</script>",
                "```",
            ]
        )
        out = self.help_mod.render_markdown_html(adversarial, "docs/book/index.md", slugs)
        from html.parser import HTMLParser

        tags: list[tuple[str, list[tuple[str, str | None]]]] = []

        class _TagCollector(HTMLParser):
            def handle_starttag(self, tag, attrs):
                tags.append((tag.lower(), attrs))

        parser = _TagCollector()
        parser.feed(out)
        tag_names = {t for t, _ in tags}
        for forbidden in ("script", "img", "svg", "iframe"):
            self.assertNotIn(forbidden, tag_names, f"unescaped <{forbidden}> emitted: {out}")
        for tag, attrs in tags:
            for k, v in attrs:
                self.assertFalse(
                    k.lower().startswith("on"),
                    f"inline event handler {k} emitted on <{tag}>: {v!r}",
                )
        hrefs = [v for t, attrs in tags if t == "a" for k, v in attrs if k.lower() == "href"]
        self.assertEqual(
            hrefs,
            ["#docs-spec-generated-rule-index-md", "#docs-spec-generated-rule-index-md"],
            f"unexpected hrefs in rendered HTML: {hrefs}",
        )

    def test_offline_help_generated_file_has_zero_external_urls_and_valid_anchors(self) -> None:
        html_path = REPO / "docs" / "book" / "offline-help.html"
        text = html_path.read_text(encoding="utf-8")
        self.assertNotRegex(text, re.compile(r"https?://", re.I))
        self.assertNotRegex(text, re.compile(r"\b(innerHTML|outerHTML|document\.write)\b"))
        head = text.split("<script>")[0]
        self.assertEqual(re.findall(r"\bon[a-z]+\s*=", head, re.I), [])
        ids = set(re.findall(r'\bid="([^"]+)"', head))
        hrefs = re.findall(r'href="([^"]+)"', head)
        self.assertTrue(hrefs)
        self.assertTrue(all(h.startswith("#") and h[1:] in ids for h in hrefs), "broken or non-fragment href found")

    def test_qualify_skip_slow_and_missing_dep_inspector(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_dir = Path(td) / "out"
            fake_bin = Path(td) / "slime"
            fake_bin.write_text("#!/bin/sh\necho 'slime 0.1.0'\n", encoding="utf-8")
            fake_bin.chmod(0o755)
            fake_ok = {"ok": True}
            fake_blocked = {"ok": True, "android_blocked": True, "ios_sim_blocked": True}
            fake_wasm = {
                "ok": True,
                "wasm_bytes": 100,
                "wasm_magic_ok": True,
                "docker_linux_arm64_offline_ok": False,
                "docker_linux_x86_64_offline_ok": False,
                "docker_note": "skipped",
            }
            with (
                mock.patch.object(self.qual, "_check_dist_tests", return_value=fake_ok),
                mock.patch.object(self.qual, "_check_failed_install_and_repair", return_value=fake_ok),
                mock.patch.object(self.qual, "_check_disconnected_launch", return_value=fake_ok),
                mock.patch.object(self.qual, "_check_missing_devices_blocked", return_value=fake_blocked),
                mock.patch.object(self.qual, "_check_wasm_and_docker", return_value=fake_wasm),
                mock.patch.object(self.qual, "_check_cross_clang_freestanding", return_value={}),
            ):
                report = self.qual.run_qualification(out_dir, fake_bin, skip_slow=True)
            self.assertFalse(report.get("host_all_ok"), "--skip-slow must never set host_all_ok=True")
            receipts = list((out_dir / "receipts").glob("*wasm32-browser*.json"))
            self.assertTrue(receipts, "missing wasm32-browser receipt")
            wasm_rec = json.loads(receipts[0].read_text(encoding="utf-8"))
            self.assertEqual(wasm_rec.get("status"), "cross_compiled_only")

        with mock.patch.object(self.qual.shutil, "which", return_value=None):
            fake_slime = Path("/bin/sh")
            def _patched_run(cmd, **_kw):
                # Ensure the compiled binary path exists when stat() runs.
                if "build" in cmd and "--out" in cmd:
                    out_p = Path(cmd[cmd.index("--out") + 1])
                    out_p.mkdir(parents=True, exist_ok=True)
                    exe = out_p / ("hello_q04.exe" if self.qual.platform.system() == "Windows" else "hello_q04")
                    exe.write_bytes(b"#!/bin/sh\nexit 0\n")
                    exe.chmod(0o755)
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            with mock.patch.object(self.qual, "_run", side_effect=_patched_run):
                disc = self.qual._check_disconnected_launch(fake_slime)
            self.assertFalse(disc["ok"])
            self.assertFalse(disc["dep_tool_ok"])
            self.assertIsNone(disc["dep_inspector"])

    def test_inventory_windows_loader_and_admin_check(self) -> None:
        fake_windll = mock.MagicMock()
        fake_windll.shell32.IsUserAnAdmin.return_value = 1
        with (
            mock.patch.object(self.inv.platform, "system", return_value="Windows"),
            mock.patch("ctypes.windll", fake_windll, create=True),
        ):
            self.assertTrue(self.inv._is_privileged())
        fake_windll.shell32.IsUserAnAdmin.return_value = 0
        with (
            mock.patch.object(self.inv.platform, "system", return_value="Windows"),
            mock.patch("ctypes.windll", fake_windll, create=True),
        ):
            self.assertFalse(self.inv._is_privileged())


if __name__ == "__main__":
    unittest.main()
