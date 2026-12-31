#!/usr/bin/env python3
"""Tests for Y05 reproducible service bundles, host modes, rollback, and supervision."""

import http.server
import json
import pathlib
import subprocess
import sys
import tempfile
import threading
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import service_bundle as sb  # noqa: E402
import service_supervisor as sup  # noqa: E402


class Y05BundleAndSupervisorTests(unittest.TestCase):
    def test_reproducible_bundles_all_three_host_modes(self):
        with tempfile.TemporaryDirectory() as d1, tempfile.TemporaryDirectory() as d2:
            art1 = pathlib.Path(d1) / "order_svc"
            art2 = pathlib.Path(d2) / "order_svc"
            payload = b"#!/usr/bin/env bash\necho ok\n"
            art1.write_bytes(payload)
            art2.write_bytes(payload)
            art1.chmod(0o755)
            art2.chmod(0o755)
            out1 = pathlib.Path(d1) / "out"
            out2 = pathlib.Path(d2) / "out"

            for mode in ("native", "container", "request-driven"):
                r1 = subprocess.run(
                    [sys.executable, str(HERE / "service_bundle.py"), "build",
                     "--service", "orders", "--version", "1.0.0",
                     "--artifact", str(art1), "--host-mode", mode,
                     "--port", "8080", "--out", str(out1)],
                    check=True, capture_output=True, text=True,
                )
                r2 = subprocess.run(
                    [sys.executable, str(HERE / "service_bundle.py"), "build",
                     "--service", "orders", "--version", "1.0.0",
                     "--artifact", str(art2), "--host-mode", mode,
                     "--port", "8080", "--out", str(out2)],
                    check=True, capture_output=True, text=True,
                )
                j1 = json.loads(r1.stdout)
                j2 = json.loads(r2.stdout)
                self.assertEqual(j1["archive_sha256"], j2["archive_sha256"], f"non-deterministic {mode} bundle")
                self.assertEqual(j1["checksums_sha256"], j2["checksums_sha256"])
                v = sb.verify_bundle(pathlib.Path(j1["bundle_dir"]))
                self.assertTrue(v["ok"])
                self.assertEqual(v["host_mode"], mode)

                bdir = pathlib.Path(j1["bundle_dir"])
                if mode == "native":
                    self.assertIn("KillSignal=SIGTERM", (bdir / "supervisor/orders.service").read_text())
                elif mode == "container":
                    cf = (bdir / "Containerfile").read_text()
                    self.assertIn("FROM scratch", cf)
                    self.assertIn("USER 65532:65532", cf)
                    oci = json.loads((bdir / "oci-config.json").read_text())
                    self.assertTrue(oci["root"]["readonly"])
                else:
                    contract = json.loads((bdir / "provider-contract.json").read_text())
                    self.assertEqual(contract["interface"], "slime.host.v1")
                    self.assertTrue((bdir / "adapter.mjs").is_file())

    def test_verify_rejects_tamper_and_secret_leak(self):
        with tempfile.TemporaryDirectory() as d:
            art = pathlib.Path(d) / "svc"
            art.write_bytes(b"binary-v1")
            out = pathlib.Path(d) / "out"
            res = subprocess.run(
                [sys.executable, str(HERE / "service_bundle.py"), "build",
                 "--service", "svc", "--version", "1.0.0",
                 "--artifact", str(art), "--host-mode", "native", "--out", str(out)],
                check=True, capture_output=True, text=True,
            )
            bdir = pathlib.Path(json.loads(res.stdout)["bundle_dir"])
            (bdir / "config/extra.txt").write_text("sk_live_1234567890abcdef")
            with self.assertRaises(ValueError):
                sb.verify_bundle(bdir)
            (bdir / "config/extra.txt").unlink()
            (bdir / "config/config.schema.json").write_text("{}")
            with self.assertRaises(ValueError):
                sb.verify_bundle(bdir)

    def test_verify_rejects_extensionless_leak_manifest_tamper_and_injection(self):
        with tempfile.TemporaryDirectory() as d:
            art = pathlib.Path(d) / "svc"
            art.write_bytes(b"clean-binary")
            out = pathlib.Path(d) / "out"
            with self.assertRaises(ValueError):
                sb.build_bundle(sb.argparse.Namespace(
                    service="bad\nExecStart=/bin/sh", version="1.0.0",
                    artifact=art, host_mode="native", port=8080, compatible="", epoch=0, out=out,
                ))
            with self.assertRaises(ValueError):
                sb.build_bundle(sb.argparse.Namespace(
                    service="svc", version="1.0.0",
                    artifact=art, host_mode="native", port=999999, compatible="", epoch=0, out=out,
                ))

            # Extensionless leak inside bin/svc MUST fail build/verify.
            bad_art = pathlib.Path(d) / "svc_bad"
            bad_art.write_bytes(b"sk_live_LEAKED_IN_EXTLESS_FILE")
            with self.assertRaises(ValueError):
                sb.build_bundle(sb.argparse.Namespace(
                    service="svc", version="1.0.0",
                    artifact=bad_art, host_mode="container", port=8080, compatible="", epoch=0, out=out,
                ))

            # Tampered manifest.json with recomputed SHA256SUMS MUST still fail verify_bundle.
            res = subprocess.run(
                [sys.executable, str(HERE / "service_bundle.py"), "build",
                 "--service", "svc", "--version", "1.0.0",
                 "--artifact", str(art), "--host-mode", "native", "--out", str(out)],
                check=True, capture_output=True, text=True,
            )
            bdir = pathlib.Path(json.loads(res.stdout)["bundle_dir"])
            mpath = bdir / "manifest.json"
            manifest = json.loads(mpath.read_text())
            manifest["artifact_sha256"] = "0" * 64
            manifest["files"] = []
            mpath.write_bytes(sb.canonical_json(manifest))
            sb.write_checksums(bdir)
            with self.assertRaises(ValueError):
                sb.verify_bundle(bdir)

    def test_request_adapter_init_and_drain_readiness(self):
        with tempfile.TemporaryDirectory() as d:
            art = pathlib.Path(d) / "svc"
            art.write_bytes(b"binary-v1")
            out = pathlib.Path(d) / "out"
            res = subprocess.run(
                [sys.executable, str(HERE / "service_bundle.py"), "build",
                 "--service", "svc", "--version", "1.0.0",
                 "--artifact", str(art), "--host-mode", "request-driven", "--out", str(out)],
                check=True, capture_output=True, text=True,
            )
            adapter_path = pathlib.Path(json.loads(res.stdout)["bundle_dir"]) / "adapter.mjs"
            script = (
                f"import assert from 'node:assert/strict';"
                f"import {{ createRequestHandler }} from {json.dumps(adapter_path.as_uri())};"
                f"const h = createRequestHandler({{ handleRequest: async () => ({{ status: 200 }}) }});"
                f"assert.equal((await h.init()).initialized, true);"
                f"assert.equal(h.readiness().status, 200);"
                f"await h.drain();"
                f"assert.equal(h.readiness().status, 503);"
                f"assert.equal((await h.handleRequest({{}})).status, 503);"
            )
            subprocess.run(["node", "--input-type=module", "-e", script], check=True)

    def test_switch_pointer_rejects_traversal_and_incompatible_version(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d) / "deploy"
            releases = root / "releases"
            for ver, compat in (("1.0.0", "1.0.0"), ("2.0.0", "2.0.0")):
                art = pathlib.Path(d) / f"svc-{ver}"
                art.write_bytes(f"v-{ver}".encode())
                out = pathlib.Path(d) / f"out-{ver}"
                res = subprocess.run(
                    [sys.executable, str(HERE / "service_bundle.py"), "build",
                     "--service", "svc", "--version", ver,
                     "--artifact", str(art), "--host-mode", "native",
                     "--compatible", compat, "--out", str(out)],
                    check=True, capture_output=True, text=True,
                )
                bdir = pathlib.Path(json.loads(res.stdout)["bundle_dir"])
                (releases / ver).parent.mkdir(parents=True, exist_ok=True)
                bdir.rename(releases / ver)
            with self.assertRaises(ValueError):
                sb.switch_pointer(root, "../../outside_evil", rollback=False)
            sb.switch_pointer(root, "1.0.0", rollback=False)
            with self.assertRaises(ValueError):
                sb.switch_pointer(root, "2.0.0", rollback=False)

    def test_activate_and_rollback_pointer(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d) / "deploy"
            releases = root / "releases"
            for ver in ("1.0.0", "1.1.0"):
                art = pathlib.Path(d) / f"svc-{ver}"
                art.write_bytes(f"v-{ver}".encode())
                out = pathlib.Path(d) / f"out-{ver}"
                res = subprocess.run(
                    [sys.executable, str(HERE / "service_bundle.py"), "build",
                     "--service", "svc", "--version", ver,
                     "--artifact", str(art), "--host-mode", "native",
                     "--compatible", "1.0.0,1.1.0", "--out", str(out)],
                    check=True, capture_output=True, text=True,
                )
                bdir = pathlib.Path(json.loads(res.stdout)["bundle_dir"])
                (releases / ver).parent.mkdir(parents=True, exist_ok=True)
                bdir.rename(releases / ver)

            r1 = sb.switch_pointer(root, "1.0.0", rollback=False)
            self.assertEqual(r1["to"], "1.0.0")
            r2 = sb.switch_pointer(root, "1.1.0", rollback=False)
            self.assertEqual((r2["from"], r2["to"]), ("1.0.0", "1.1.0"))
            self.assertEqual((root / "current/bin/svc-1.1.0").read_bytes(), b"v-1.1.0")
            r3 = sb.switch_pointer(root, None, rollback=True)
            self.assertEqual((r3["from"], r3["to"]), ("1.1.0", "1.0.0"))
            self.assertEqual((root / "current/bin/svc-1.0.0").read_bytes(), b"v-1.0.0")

    def test_supervisor_crash_backoff_and_circuit_breaker(self):
        proc = sup.ManagedProcess(
            name="flaky",
            version="1.0.0",
            cmd=[sys.executable, "-c", "import sys; sys.exit(2)"],
            policy=sup.SupervisionPolicy(base_backoff_ms=5, max_backoff_ms=20, max_restarts=2),
        )
        proc.start()
        assert proc.proc is not None
        proc.proc.wait(timeout=2)
        self.assertEqual(proc.supervise_once(), "restarted")
        assert proc.proc is not None
        proc.proc.wait(timeout=2)
        self.assertEqual(proc.supervise_once(), "restarted")
        assert proc.proc is not None
        proc.proc.wait(timeout=2)
        self.assertEqual(proc.supervise_once(), "circuit_open")
        names = [e["event"] for e in proc.events]
        self.assertIn("restarting", names)
        self.assertIn("circuit_open", names)

    def test_supervisor_roll_version_with_readiness_and_drain(self):
        script = """
import http.server, signal, sys
port_file, version = sys.argv[1], sys.argv[2]
draining = False
def on_term(sig, frame):
    global draining
    draining = True
    sys.exit(0)
signal.signal(signal.SIGTERM, on_term)
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/ready':
            self.send_response(503 if draining else 200)
            self.end_headers()
            self.wfile.write(version.encode())
    def log_message(self, *a): pass
srv = http.server.HTTPServer(('127.0.0.1', 0), H)
open(port_file, 'w').write(str(srv.server_address[1]))
srv.serve_forever()
"""
        with tempfile.TemporaryDirectory() as d:
            p1_file = pathlib.Path(d) / "p1"
            p2_file = pathlib.Path(d) / "p2"
            v1 = sup.ManagedProcess(name="orders", version="1.0.0", cmd=[sys.executable, "-c", script, str(p1_file), "1.0.0"])
            v2 = sup.ManagedProcess(name="orders", version="1.1.0", cmd=[sys.executable, "-c", script, str(p2_file), "1.1.0"])
            try:
                v1.start()
                import time
                while not p1_file.exists():
                    time.sleep(0.01)
                v1.ready_url = f"http://127.0.0.1:{p1_file.read_text()}/ready"
                v1.wait_ready(2.0)

                def wait_port_then_start():
                    v2.start()
                t = threading.Thread(target=wait_port_then_start)
                t.start()
                while not p2_file.exists():
                    time.sleep(0.01)
                t.join(timeout=2)
                v2.ready_url = f"http://127.0.0.1:{p2_file.read_text()}/ready"
                v2.wait_ready(2.0)

                transitions = sup.roll_version(v1, v2)
                self.assertEqual([x["transition"] for x in transitions], ["new_ready", "old_drained"])
                self.assertEqual(transitions[1]["exit_code"], 0)
                self.assertIsNone(v2.proc.poll())
                self.assertTrue(any(e["event"] == "ready" for e in v2.events))
                self.assertTrue(any(e["event"] == "draining" for e in v1.events))
            finally:
                v1.drain_and_stop()
                v2.drain_and_stop()

    def test_supervisor_roll_version_stops_unready_new_and_handles_large_stdout(self):
        unready = sup.ManagedProcess(
            name="orders",
            version="2.0.0",
            cmd=[sys.executable, "-c", "import time; time.sleep(30)"],
            ready_url="http://127.0.0.1:1/never-ready",
            policy=sup.SupervisionPolicy(readiness_timeout_s=0.15, drain_timeout_s=1.0),
        )
        old = sup.ManagedProcess(
            name="orders",
            version="1.0.0",
            cmd=[sys.executable, "-c", "import sys; sys.stdout.write('x' * 200000); sys.stdout.flush()"],
        )
        old.start()
        assert old.proc is not None
        self.assertEqual(old.proc.wait(timeout=3), 0)
        with self.assertRaises(TimeoutError):
            sup.roll_version(old, unready)
        assert unready.proc is not None
        self.assertIsNotNone(unready.proc.poll(), "unready new process must not be orphaned")
        old.drain_and_stop()

        reload_proc = sup.ManagedProcess(
            name="reloadable",
            version="1.0.0",
            cmd=[sys.executable, "-c", "import signal, sys, time; signal.signal(signal.SIGHUP, lambda *_: sys.exit(0)); time.sleep(10)"],
        )
        try:
            reload_proc.start()
            import time
            time.sleep(0.05)
            reload_proc.reload()
            assert reload_proc.proc is not None
            self.assertEqual(reload_proc.proc.wait(timeout=2), 0)
            self.assertTrue(any(e["event"] == "reload_sent" for e in reload_proc.events))
        finally:
            reload_proc.drain_and_stop()


if __name__ == "__main__":
    unittest.main()
