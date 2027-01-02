#!/usr/bin/env python3
"""Independent blind adversarial tests for Z03 self-hosted incremental DB & LSP."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path


SLIMEC = os.environ.get("SLIMEC", "")
if not SLIMEC:
    raise SystemExit("set SLIMEC=/path/to/stage2/slimec")


def path_to_uri(p: Path) -> str:
    return p.resolve().as_uri()


def frame(obj: dict) -> bytes:
    body = json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    return f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body


class LspClient:
    def __init__(self, binary: str, extra_args=None, env=None):
        cmd = [binary, "lsp"] + (extra_args or [])
        self.proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        self._buf = bytearray()
        self._lock = threading.Lock()
        self._eof = False
        self._next_id = 1
        self.notifications = []
        self._pending_responses = {}

    def close_stdin(self):
        if self.proc.stdin and not self.proc.stdin.closed:
            self.proc.stdin.close()

    def send_raw(self, data: bytes):
        assert self.proc.stdin is not None
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def send(self, obj: dict):
        self.send_raw(frame(obj))

    def _read_exact_msg(self, timeout=5.0):
        deadline = time.monotonic() + timeout
        fd = self.proc.stdout.fileno()
        import select

        while True:
            header_end = self._buf.find(b"\r\n\r\n")
            if header_end != -1:
                header_bytes = bytes(self._buf[:header_end])
                content_len = None
                for line in header_bytes.split(b"\r\n"):
                    if line.lower().startswith(b"content-length:"):
                        content_len = int(line.split(b":", 1)[1].strip())
                if content_len is None:
                    raise AssertionError(f"server frame missing Content-Length: {header_bytes!r}")
                total = header_end + 4 + content_len
                if len(self._buf) >= total:
                    body = bytes(self._buf[header_end + 4 : total])
                    del self._buf[:total]
                    return json.loads(body.decode("utf-8"))
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError(f"timed out waiting for LSP message; buffered={bytes(self._buf[:200])!r}")
            r, _, _ = select.select([fd], [], [], min(rem, 0.2))
            if r:
                chunk = os.read(fd, 65536)
                if not chunk:
                    self._eof = True
                    return None
                self._buf.extend(chunk)

    def request(self, method: str, params=None, timeout=5.0):
        req_id = self._next_id
        self._next_id += 1
        msg = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)
        return self.wait_response(req_id, timeout=timeout)

    def notify(self, method: str, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)

    def wait_response(self, req_id, timeout=5.0):
        if req_id in self._pending_responses:
            return self._pending_responses.pop(req_id)
        deadline = time.monotonic() + timeout
        while True:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError(f"timed out waiting for response id={req_id}")
            msg = self._read_exact_msg(timeout=rem)
            if msg is None:
                raise AssertionError(f"unexpected EOF waiting for response id={req_id}")
            if "id" in msg and ("result" in msg or "error" in msg):
                if msg["id"] == req_id:
                    return msg
                self._pending_responses[msg["id"]] = msg
            else:
                self.notifications.append(msg)

    def wait_diagnostics(self, uri: str, timeout=5.0):
        # Check already-buffered notifications first.
        for i, n in enumerate(self.notifications):
            if n.get("method") == "textDocument/publishDiagnostics" and n["params"]["uri"] == uri:
                return self.notifications.pop(i)["params"]["diagnostics"]
        deadline = time.monotonic() + timeout
        while True:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError(f"timed out waiting for diagnostics for {uri}; seen={self.notifications!r}")
            msg = self._read_exact_msg(timeout=rem)
            if msg is None:
                raise AssertionError(f"unexpected EOF waiting for diagnostics for {uri}")
            if msg.get("method") == "textDocument/publishDiagnostics" and msg["params"]["uri"] == uri:
                return msg["params"]["diagnostics"]
            self.notifications.append(msg)

    def drain_diagnostics(self, timeout=0.35):
        out = []
        while True:
            try:
                msg = self._read_exact_msg(timeout=timeout)
            except TimeoutError:
                break
            if msg is None:
                break
            if msg.get("method") == "textDocument/publishDiagnostics":
                out.append(msg["params"])
            else:
                self.notifications.append(msg)
        return out

    def init_workspace(self, root: Path):
        resp = self.request("initialize", {"processId": None, "rootUri": path_to_uri(root), "capabilities": {}})
        assert "result" in resp, resp
        self.notify("initialized", {})
        return resp["result"]

    def shutdown_and_exit(self, timeout=5.0):
        r = self.request("shutdown", None, timeout=timeout)
        self.notify("exit", None)
        self.close_stdin()
        rc = self.proc.wait(timeout=timeout)
        return r, rc

    def kill(self):
        try:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait(timeout=2)
        except Exception:
            pass
        for s in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            try:
                if s:
                    s.close()
            except Exception:
                pass


def run_check(entry: Path, incremental=False, cache: Path = None):
    cmd = [SLIMEC, "check"]
    if incremental:
        if cache is not None:
            cmd += ["--cache", str(cache)]
        else:
            cmd += ["--incremental"]
    cmd.append(str(entry))
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=15)
    try:
        data = json.loads(p.stdout)
    except Exception as exc:
        raise AssertionError(f"non-JSON stdout from {cmd}: rc={p.returncode} out={p.stdout!r} err={p.stderr!r}") from exc
    return p.returncode, data, p.stderr


def diag_codes(diags):
    return sorted(d["code"] for d in diags)


def apply_text_edits(text: str, edits: list) -> str:
    # Convert UTF-16 (line, char) ranges to Python codepoint offsets and apply in reverse order.
    lines = text.splitlines(keepends=True)
    if text and not text.endswith("\n"):
        pass

    def offset_of(pos):
        line_idx = pos["line"]
        char_u16 = pos["character"]
        base = sum(len(l) for l in lines[:line_idx])
        line_s = lines[line_idx] if line_idx < len(lines) else ""
        u16_seen = 0
        for i, ch in enumerate(line_s):
            if u16_seen == char_u16:
                return base + i
            u16_seen += 2 if ord(ch) > 0xFFFF else 1
        return base + len(line_s)

    spans = []
    for e in edits:
        s = offset_of(e["range"]["start"])
        t = offset_of(e["range"]["end"])
        spans.append((s, t, e["newText"]))
    spans.sort(key=lambda x: (x[0], x[1]), reverse=True)
    # Ensure no overlapping edits.
    for i in range(len(spans) - 1):
        assert spans[i][0] >= spans[i + 1][1], f"overlapping edits: {spans}"
    out = text
    for s, t, rep in spans:
        out = out[:s] + rep + out[t:]
    return out


class BlindZ03IdeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="rev_delta_z03_"))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def _write(self, rel: str, content: str) -> Path:
        p = self.tmp / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(content, encoding="utf-8")
        return p

    def test_01_incremental_transitive_interface_and_soundness(self):
        cache = self.tmp / "inc.cache"
        leaf = self._write(
            "leaf.slime",
            "pub const LEN: usize = 2usize\n"
            "@copy pub struct Tok { pub v: i32 }\n"
            "pub fn get_val() -> i32 { 10 }\n"
            "pub fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n",
        )
        mid = self._write(
            "mid.slime",
            "use crate.leaf.{Tok, get_val, make_pair, LEN}\n"
            "pub fn double_val() -> i32 { get_val() + get_val() }\n"
            "pub fn copy_tok(t: Tok) -> [Tok; 2] { make_pair(t) }\n"
            "pub fn fixed_sum() -> i32 { let a: [i32; 2] = [1, 2]; if LEN == 2usize { a[0] } else { a[1] } }\n",
        )
        main = self._write(
            "main.slime",
            "mod leaf\n"
            "mod mid\n"
            "use crate.mid.{double_val, copy_tok, fixed_sum}\n"
            "use crate.leaf.{Tok}\n"
            "pub fn main() {\n"
            "    let x: i32 = double_val() + fixed_sum()\n"
            "    let t = Tok { v: x }\n"
            "    let p = copy_tok(t)\n"
            "    println(p[0].v)\n"
            "}\n",
        )

        # Baseline cold incremental == clean
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(rc_c, 0, dc)
        self.assertEqual(rc_i, 0, di)
        self.assertEqual(diag_codes(dc["diags"]), diag_codes(di["diags"]))
        self.assertTrue(cache.exists())

        # No-op repeat run
        rc_i2, di2, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(rc_i2, 0, di2)
        self.assertEqual(di2["diags"], [])

        # Body-only edit in leaf must stay clean and skip dependents
        leaf.write_text(
            "pub const LEN: usize = 2usize\n"
            "@copy pub struct Tok { pub v: i32 }\n"
            "pub fn get_val() -> i32 { 42 }\n"
            "pub fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n",
            encoding="utf-8",
        )
        rc_i3, di3, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(rc_i3, 0, di3)
        self.assertEqual(di3["diags"], [])

        # Transitive signature change: leaf.get_val i32 -> str must fail in mid and main
        leaf.write_text(
            "pub const LEN: usize = 2usize\n"
            "@copy pub struct Tok { pub v: i32 }\n"
            "pub fn get_val() -> str { \"hi\" }\n"
            "pub fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n",
            encoding="utf-8",
        )
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertNotEqual(rc_c, 0)
        self.assertEqual(rc_c, rc_i)
        self.assertEqual(diag_codes(dc["diags"]), diag_codes(di["diags"]))

        # Revert get_val, drop @copy from Tok -> must match clean slimec check
        # (use [x; 2] repeat syntax to exercise E0407 generic repeat soundness)
        leaf.write_text(
            "pub const LEN: usize = 2usize\n"
            "pub struct Tok { pub v: i32, pub s: String }\n"
            "pub fn get_val() -> i32 { 10 }\n"
            "pub fn make_pair<T>(take x: T) -> [T; 2] { [x; 2] }\n",
            encoding="utf-8",
        )
        mid.write_text(
            "use crate.leaf.{Tok, get_val, make_pair, LEN}\n"
            "pub fn double_val() -> i32 { get_val() + get_val() }\n"
            "pub fn copy_tok(take t: Tok) -> [Tok; 2] { make_pair(take t) }\n"
            "pub fn fixed_sum() -> i32 { let a: [i32; 2] = [1, 2]; if LEN == 2usize { a[0] } else { a[1] } }\n",
            encoding="utf-8",
        )
        main.write_text(
            "mod leaf\n"
            "mod mid\n"
            "use crate.mid.{double_val, copy_tok, fixed_sum}\n"
            "use crate.leaf.{Tok}\n"
            "pub fn main() {\n"
            "    let x: i32 = double_val() + fixed_sum()\n"
            "    let t = Tok { v: x, s: String.from(\"hi\") }\n"
            "    let p = copy_tok(take t)\n"
            "    println(p[0].v)\n"
            "}\n",
            encoding="utf-8",
        )
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertNotEqual(rc_c, 0, f"expected E0407/move error for non-Copy Tok: {dc}")
        self.assertEqual(diag_codes(dc["diags"]), diag_codes(di["diags"]))

        # Restore mid signature for subsequent checks
        mid.write_text(
            "use crate.leaf.{Tok, get_val, make_pair, LEN}\n"
            "pub fn double_val() -> i32 { get_val() + get_val() }\n"
            "pub fn copy_tok(t: Tok) -> [Tok; 2] { make_pair(t) }\n"
            "pub fn fixed_sum() -> i32 { let a: [i32; 2] = [1, 2]; if LEN == 2usize { a[0] } else { a[1] } }\n",
            encoding="utf-8",
        )
        # Visibility change: make get_val private
        leaf.write_text(
            "pub const LEN: usize = 2usize\n"
            "@copy pub struct Tok { pub v: i32 }\n"
            "fn get_val() -> i32 { 10 }\n"
            "pub fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n",
            encoding="utf-8",
        )
        main.write_text(
            "mod leaf\n"
            "mod mid\n"
            "use crate.mid.{double_val, copy_tok, fixed_sum}\n"
            "use crate.leaf.{Tok}\n"
            "pub fn main() {\n"
            "    let x: i32 = double_val() + fixed_sum()\n"
            "    let t = Tok { v: x }\n"
            "    let p = copy_tok(t)\n"
            "    println(p[0].v)\n"
            "}\n",
            encoding="utf-8",
        )
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(rc_i, rc_c, f"incremental mismatch when pub removed: inc={di} clean={dc}")
        self.assertEqual(diag_codes(dc["diags"]), diag_codes(di["diags"]))

        # Const array-length dependency: mid uses [i32; LEN]
        leaf.write_text(
            "pub const LEN: usize = 2usize\n"
            "@copy pub struct Tok { pub v: i32 }\n"
            "pub fn get_val() -> i32 { 10 }\n"
            "pub fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n",
            encoding="utf-8",
        )
        mid.write_text(
            "use crate.leaf.{Tok, get_val, make_pair, LEN}\n"
            "pub fn double_val() -> i32 { get_val() + get_val() }\n"
            "pub fn copy_tok(t: Tok) -> [Tok; 2] { make_pair(t) }\n"
            "pub fn fixed_sum() -> i32 { let a: [i32; LEN] = [1, 2]; a[0] }\n",
            encoding="utf-8",
        )
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(diag_codes(dc["diags"]), diag_codes(di["diags"]))
        leaf.write_text(
            "pub const LEN: usize = 3usize\n"
            "@copy pub struct Tok { pub v: i32 }\n"
            "pub fn get_val() -> i32 { 10 }\n"
            "pub fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n",
            encoding="utf-8",
        )
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(diag_codes(dc["diags"]), diag_codes(di["diags"]))
        self.assertEqual(rc_c, rc_i)

    def test_02_corrupt_cache_fail_closed(self):
        cache = self.tmp / "corrupt.cache"
        bad = self._write("main.slime", 'pub fn main() { let x: i32 = "nope" }\n')

        # Seed a valid cache first on a clean program, then swap in bad source.
        good = self._write("good.slime", "pub fn main() { println(1) }\n")
        rc, d, _ = run_check(good, incremental=True, cache=cache)
        self.assertEqual(rc, 0, d)
        good_cache_bytes = cache.read_bytes()

        cases = [
            b"\x00\xff\xfeGARBAGE\x80\x81",
            b"SLIMEC_INC_V99\n0.4\n",
            b"SLIMEC_INC_V1\n9.9\nR\tbad\n",
            b"SLIMEC_INC_V1\tbad\tline\n" * 5,
            good_cache_bytes[: len(good_cache_bytes) // 2],
            good_cache_bytes.replace(b"SLIMEC_INC_V1", b"SLIMEC_INC_V2"),
            b"",
            b"SLIMEC_INC_V1\n" + b"M\t" + b"A" * 5000 + b"\n",
        ]
        rc_clean, d_clean, _ = run_check(bad, incremental=False)
        self.assertNotEqual(rc_clean, 0)
        for idx, payload in enumerate(cases):
            with self.subTest(case=idx):
                cache.write_bytes(payload)
                rc_i, d_i, err = run_check(bad, incremental=True, cache=cache)
                self.assertEqual(rc_i, rc_clean, f"case {idx}: stderr={err!r} out={d_i!r}")
                self.assertEqual(diag_codes(d_i["diags"]), diag_codes(d_clean["diags"]))

        # Stale clean cache pointing at edited broken good.slime must still catch the error!
        cache.write_bytes(good_cache_bytes)
        good.write_text('pub fn main() { let x: i32 = "broken" }\n', encoding="utf-8")
        rc_g_clean, dg_clean, _ = run_check(good, incremental=False)
        rc_g_inc, dg_inc, _ = run_check(good, incremental=True, cache=cache)
        self.assertNotEqual(rc_g_clean, 0)
        self.assertEqual(rc_g_inc, rc_g_clean)
        self.assertEqual(diag_codes(dg_inc["diags"]), diag_codes(dg_clean["diags"]))

        # Cache path is an existing directory -> must still report real errors (fail closed, not silently green).
        dir_cache = self.tmp / "cache_is_dir"
        dir_cache.mkdir()
        rc_d, dd, _ = run_check(bad, incremental=True, cache=dir_cache)
        self.assertEqual(rc_d, rc_clean)
        self.assertEqual(diag_codes(dd["diags"]), diag_codes(d_clean["diags"]))

    def test_03_lsp_lifecycle_and_malformed_frames(self):
        # Exit without shutdown must return 1.
        c = LspClient(SLIMEC)
        try:
            # Pre-initialize guard
            r = c.request("textDocument/hover", {"textDocument": {"uri": "file:///x.slime"}, "position": {"line": 0, "character": 0}})
            self.assertIn("error", r, r)
            self.assertEqual(r["error"]["code"], -32002)

            c.notify("exit", None)
            c.close_stdin()
            rc = c.proc.wait(timeout=5)
            self.assertEqual(rc, 1)
        finally:
            c.kill()

        # Malformed JSON, deep nesting, lone surrogate, unknown method, unknown notification,
        # fragmented 1-byte writes, lowercase content-length + extra headers, UTF-8 multi-byte body.
        c = LspClient(SLIMEC)
        try:
            # Send fragmented initialize with lowercase header + extra Content-Type header
            init_body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": path_to_uri(self.tmp)}}).encode("utf-8")
            pkt = f"content-type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {len(init_body)}\r\n\r\n".encode("ascii") + init_body
            for i in range(0, len(pkt), 1):
                c.send_raw(pkt[i : i + 1])
            r = c.wait_response(1)
            self.assertIn("result", r, r)
            c.notify("initialized", {})

            # Invalid JSON -> -32700, server remains alive
            bad_json = b"{not valid json"
            c.send_raw(f"Content-Length: {len(bad_json)}\r\n\r\n".encode("ascii") + bad_json)
            err = c._read_exact_msg(timeout=5)
            self.assertIn("error", err, err)
            self.assertEqual(err["error"]["code"], -32700)

            # Deeply nested JSON (200 levels) -> must reject without crashing
            deep = b"[" * 200 + b"]" * 200
            c.send_raw(f"Content-Length: {len(deep)}\r\n\r\n".encode("ascii") + deep)
            err2 = c._read_exact_msg(timeout=5)
            self.assertIn("error", err2, err2)

            # Unknown notification must NOT produce a response
            c.notify("$/unknownNotification", {"x": 1})
            # Unknown request -> -32601 (with valid UTF-8 emoji + raw JSON surrogate pair)
            r_unk = c.request("slime/doesNotExist", {"a": "😀"})
            self.assertIn("error", r_unk, r_unk)
            self.assertEqual(r_unk["error"]["code"], -32601)
            raw_surr = b'{"jsonrpc":"2.0","id":899,"method":"slime/doesNotExist","params":{"a":"\\uD83D\\uDE00"}}'
            c.send_raw(f"Content-Length: {len(raw_surr)}\r\n\r\n".encode("ascii") + raw_surr)
            r_surr = c.wait_response(899)
            self.assertIn("error", r_surr, r_surr)
            self.assertEqual(r_surr["error"]["code"], -32601)

            # Lone high surrogate in JSON string -> must not crash server
            lone = b'{"jsonrpc":"2.0","id":900,"method":"slime/x","params":{"s":"\\uD800"}}'
            c.send_raw(f"Content-Length: {len(lone)}\r\n\r\n".encode("ascii") + lone)
            r_lone = c._read_exact_msg(timeout=5)
            self.assertIn("error", r_lone, r_lone)

            # Cancel notification must not crash
            c.notify("$/cancelRequest", {"id": 999999})

            # Multi-byte UTF-8 body length test + server still responsive
            mb_body = json.dumps({"jsonrpc": "2.0", "id": 901, "method": "slime/utf8_😀", "params": {"e": "😀é中"}}).encode("utf-8")
            c.send_raw(f"Content-Length: {len(mb_body)}\r\n\r\n".encode("ascii") + mb_body)
            r_mb = c.wait_response(901)
            self.assertIn("error", r_mb, r_mb)
            self.assertEqual(r_mb["error"]["code"], -32601)

            # Normal shutdown + post-shutdown request? Test shutdown then exit == 0.
            r_shut, rc = c.shutdown_and_exit()
            self.assertIn("result", r_shut, r_shut)
            self.assertEqual(rc, 0)
        finally:
            c.kill()

        # Frame header attacks: missing Content-Length, oversized Content-Length, negative, overflow, duplicate conflicting
        bad_frames = [
            ("missing_cl", b"X-Foo: bar\r\n\r\n{}"),
            ("oversized_cl", b"Content-Length: 16777217\r\n\r\n"),
            ("negative_cl", b"Content-Length: -5\r\n\r\n"),
            ("overflow_cl", b"Content-Length: 99999999999999999999999\r\n\r\n"),
            ("nonnum_cl", b"Content-Length: 12abc\r\n\r\n"),
            ("dup_cl", b"Content-Length: 5\r\nContent-Length: 50\r\n\r\n{\"a\":1}"),
            ("eof_mid_hdr", b"Content-Length: 10\r\n"),
            ("eof_mid_body", b"Content-Length: 50\r\n\r\n{\"jsonrpc\":\"2.0\""),
        ]
        for label, payload in bad_frames:
            with self.subTest(frame=label):
                c = LspClient(SLIMEC)
                try:
                    c.send_raw(payload)
                    c.close_stdin()
                    rc = c.proc.wait(timeout=5)
                    # Must exit cleanly or non-zero error — never crash by signal (rc < 0) or hang!
                    self.assertGreaterEqual(rc, 0, f"{label}: crashed with signal {-rc}")
                    if label not in ("eof_mid_hdr", "eof_mid_body"):
                        # Strict fail-closed check: bad frames should not exit 0 silently unless ignored, wait check stderr too
                        err_txt = c.proc.stderr.read().decode("utf-8", "replace")
                        self.assertNotEqual(rc, 0, f"{label}: expected non-zero exit for malformed frame, got 0 (stderr={err_txt!r})")
                finally:
                    c.kill()

    def test_04_lsp_shadowing_comments_strings_and_invalid_rename(self):
        src = (
            "struct Alpha { pub x: i32 }\n"
            "struct Beta { pub x: i32 }\n"
            "pub fn test_shadow(x: i32) -> i32 {\n"
            "    // comment mentions x and Alpha.x\n"
            "    let s = \"x\"\n"
            "    let a = Alpha { x: x }\n"
            "    let b = Beta { x: 7 }\n"
            "    let mut total = a.x + b.x + s.len().to_i32()\n"
            "    {\n"
            "        let x = 99\n"
            "        total += x\n"
            "    }\n"
            "    total + x\n"
            "}\n"
        )
        p = self._write("main.slime", src)
        uri = path_to_uri(p)
        c = LspClient(SLIMEC)
        try:
            c.init_workspace(self.tmp)
            c.notify("textDocument/didOpen", {"textDocument": {"uri": uri, "languageId": "slime", "version": 1, "text": src}})
            diags = c.wait_diagnostics(uri)
            self.assertEqual(diags, [], f"expected clean file, got {diags}")

            # Invalid rename targets must fail with JSON-RPC error
            for bad_name in ["", "1bad", "fn", "a-b", "a b"]:
                r = c.request(
                    "textDocument/rename",
                    {"textDocument": {"uri": uri}, "position": {"line": 2, "character": 19}, "newName": bad_name},
                )
                self.assertIn("error", r, f"expected error for invalid rename target {bad_name!r}: {r}")

            # Rename parameter `x` (line 2, col 19) -> `px`.
            # Must NOT rename inner `let x = 99` or its use `total += x`,
            # must NOT rename struct-lit label `x:` or `a.x` / `b.x`,
            # must NOT touch comment or string literal `"x"`.
            r = c.request(
                "textDocument/rename",
                {"textDocument": {"uri": uri}, "position": {"line": 2, "character": 19}, "newName": "px"},
            )
            self.assertIn("result", r, r)
            edits = r["result"]["changes"][uri]
            renamed = apply_text_edits(src, edits)
            self.assertIn("pub fn test_shadow(px: i32) -> i32", renamed)
            self.assertIn("// comment mentions x and Alpha.x", renamed)
            self.assertIn('let s = "x"', renamed)
            self.assertIn("let a = Alpha { x: px }", renamed)
            self.assertIn("let b = Beta { x: 7 }", renamed)
            self.assertIn("a.x + b.x", renamed)
            self.assertIn("let x = 99", renamed)
            self.assertIn("total += x", renamed)
            self.assertIn("total + px", renamed)
            # And the renamed file must still pass clean slimec check!
            p.write_text(renamed, encoding="utf-8")
            rc, d, _ = run_check(p)
            self.assertEqual(rc, 0, f"param rename broke check:\n{renamed}\ndiags={d}")

            # Restore and rename inner shadowed `x` (line 9, col 12) -> `inner_x`
            c.notify("textDocument/didChange", {"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": src}]})
            self.assertEqual(c.wait_diagnostics(uri), [])
            r_in = c.request(
                "textDocument/rename",
                {"textDocument": {"uri": uri}, "position": {"line": 9, "character": 12}, "newName": "inner_x"},
            )
            self.assertIn("result", r_in, r_in)
            renamed_in = apply_text_edits(src, r_in["result"]["changes"][uri])
            self.assertIn("pub fn test_shadow(x: i32) -> i32", renamed_in)
            self.assertIn("let inner_x = 99", renamed_in)
            self.assertIn("total += inner_x", renamed_in)
            self.assertIn("total + x", renamed_in)

            # Restore and rename struct field `Alpha.x` (line 0, col 19) -> `val_x` (wait: test non-overlapping param rename above first).
            c.shutdown_and_exit()
        finally:
            c.kill()

    def test_05_lsp_utf16_ranged_multi_edit_and_transitive_invalidation_and_didclose(self):
        leaf_src = "pub fn answer() -> i32 { 42 }\n"
        mid_src = "use crate.leaf.{answer}\npub fn wrap() -> i32 { answer() }\n"
        main_src = (
            "mod leaf\n"
            "mod mid\n"
            "use crate.mid.{wrap}\n"
            "pub fn main() {\n"
            "    let s = \"😀é\"; let n: i32 = wrap()\n"
            "    println(s); println(n)\n"
            "}\n"
        )
        leaf_p = self._write("leaf.slime", leaf_src)
        mid_p = self._write("mid.slime", mid_src)
        main_p = self._write("main.slime", main_src)
        leaf_u, mid_u, main_u = path_to_uri(leaf_p), path_to_uri(mid_p), path_to_uri(main_p)

        c = LspClient(SLIMEC)
        try:
            c.init_workspace(self.tmp)
            c.notify("textDocument/didOpen", {"textDocument": {"uri": leaf_u, "languageId": "slime", "version": 1, "text": leaf_src}})
            c.wait_diagnostics(leaf_u)
            c.notify("textDocument/didOpen", {"textDocument": {"uri": mid_u, "languageId": "slime", "version": 1, "text": mid_src}})
            c.wait_diagnostics(mid_u)
            c.notify("textDocument/didOpen", {"textDocument": {"uri": main_u, "languageId": "slime", "version": 1, "text": main_src}})
            self.assertEqual(c.wait_diagnostics(main_u), [])

            # Hover on `n` on line 4 after `"😀é"`: UTF-16 offset = len('    let s = "😀é"; let '.encode('utf-16-le'))//2
            prefix = '    let s = "😀é"; let '
            col_u16 = len(prefix.encode("utf-16-le")) // 2
            h = c.request("textDocument/hover", {"textDocument": {"uri": main_u}, "position": {"line": 4, "character": col_u16}})
            self.assertIn("result", h, h)
            self.assertIsNotNone(h["result"], h)
            self.assertIn("i32", json.dumps(h["result"]))

            # Edit leaf signature -> must invalidate mid and main transitively
            leaf_bad = "pub fn answer() -> str { \"oops\" }\n"
            c.notify(
                "textDocument/didChange",
                {"textDocument": {"uri": leaf_u, "version": 2}, "contentChanges": [{"text": leaf_bad}]},
            )
            seen = {}
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline and (mid_u not in seen or main_u not in seen):
                for n in c.drain_diagnostics(timeout=0.3):
                    seen[n["uri"]] = n["diagnostics"]
            self.assertIn(mid_u, seen, f"mid not invalidated transitively; seen={seen}")
            self.assertTrue(len(seen[mid_u]) > 0, f"expected mid diagnostics after leaf sig break: {seen}")
            self.assertIn(main_u, seen, f"main not invalidated transitively; seen={seen}")
            # `mid.wrap` still declares `-> i32`, so main's call site stays type-clean while mid fails.
            self.assertEqual(seen[main_u], [], f"unexpected main diagnostics when mid sig unchanged: {seen}")

            # Sequential multi-change ranged edit on leaf restoring it via two edits
            # Change `str` -> `i32` (line 0, col 19..22) and `"oops"` -> `42` (after first edit, same col range 25..31)
            c.notify(
                "textDocument/didChange",
                {
                    "textDocument": {"uri": leaf_u, "version": 3},
                    "contentChanges": [
                        {"range": {"start": {"line": 0, "character": 19}, "end": {"line": 0, "character": 22}}, "text": "i32"},
                        {"range": {"start": {"line": 0, "character": 25}, "end": {"line": 0, "character": 31}}, "text": "42"},
                    ],
                },
            )
            seen2 = {}
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline and (mid_u not in seen2 or main_u not in seen2):
                for n in c.drain_diagnostics(timeout=0.3):
                    seen2[n["uri"]] = n["diagnostics"]
            self.assertEqual(seen2.get(mid_u), [], seen2)
            self.assertEqual(seen2.get(main_u), [], seen2)

            # Open dirty broken leaf, then didClose -> must revert to disk version (clean!)
            c.notify("textDocument/didChange", {"textDocument": {"uri": leaf_u, "version": 4}, "contentChanges": [{"text": leaf_bad}]})
            # Wait for mid error
            deadline = time.monotonic() + 5.0
            got_err = False
            while time.monotonic() < deadline and not got_err:
                for n in c.drain_diagnostics(timeout=0.3):
                    if n["uri"] == mid_u and len(n["diagnostics"]) > 0:
                        got_err = True
            self.assertTrue(got_err, "expected dirty leaf break to show error in mid")

            c.notify("textDocument/didClose", {"textDocument": {"uri": leaf_u}})
            self.assertEqual(c.wait_diagnostics(leaf_u), [])
            # After closing dirty leaf, mid must see clean disk leaf again!
            c.notify(
                "textDocument/didChange",
                {"textDocument": {"uri": mid_u, "version": 2}, "contentChanges": [{"text": mid_src + "\n"}]},
            )
            self.assertEqual(c.wait_diagnostics(mid_u), [], "didClose did not revert dirty overlay to disk content")

            c.shutdown_and_exit()
        finally:
            c.kill()

    def test_06_nonpub_use_swap_invalidation(self):
        cache = self.tmp / "use_swap.cache"
        self._write("a.slime", "pub struct Foo { pub x: i32 }\npub fn ha() -> i32 { 1 }\n")
        self._write("b.slime", "pub struct Foo { pub x: str }\npub fn hb() -> i32 { 2 }\n")
        mid = self._write("mid.slime", "use crate.a.{Foo, ha}\nuse crate.b.{hb}\npub fn make() -> Foo { Foo { x: ha() + hb() } }\n")
        main = self._write("main.slime", "mod a\nmod b\nmod mid\nuse crate.mid.{make}\npub fn main() { let v: i32 = make().x; println(v) }\n")
        rc1, d1, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(rc1, 0, d1)
        mid.write_text('use crate.a.{ha}\nuse crate.b.{Foo, hb}\npub fn make() -> Foo { Foo { x: "hi" } }\n', encoding="utf-8")
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertNotEqual(rc_c, 0, dc)
        self.assertEqual(rc_i, rc_c, f"incremental missed non-pub use swap: inc={di} clean={dc}")
        self.assertEqual(diag_codes(di["diags"]), diag_codes(dc["diags"]))

    def test_07_deep_const_expr_invalidation(self):
        cache = self.tmp / "deep_const.cache"
        def deep_expr(inner: str) -> str:
            s = inner
            for _ in range(34):
                s = f"({s} + 0usize)"
            return s
        leaf = self._write("leaf.slime", f"pub const LEN: usize = {deep_expr('1usize')}\n")
        main = self._write("main.slime", "mod leaf\nuse crate.leaf.{LEN}\npub fn main() { let a: [i32; LEN] = [1]; println(a[0]) }\n")
        rc1, d1, _ = run_check(main, incremental=True, cache=cache)
        self.assertEqual(rc1, 0, d1)
        leaf.write_text(f"pub const LEN: usize = {deep_expr('2usize')}\n", encoding="utf-8")
        rc_c, dc, _ = run_check(main, incremental=False)
        rc_i, di, _ = run_check(main, incremental=True, cache=cache)
        self.assertNotEqual(rc_c, 0, dc)
        self.assertEqual(rc_i, rc_c, f"incremental missed deep const edit: inc={di} clean={dc}")
        self.assertEqual(diag_codes(di["diags"]), diag_codes(dc["diags"]))

    def test_08_lsp_publishes_resolve_diags_e0204(self):
        src = "pub fn foo() -> i32 { 1 }\npub fn foo() -> i32 { 2 }\n"
        p = self._write("dup.slime", src)
        uri = path_to_uri(p)
        c = LspClient(SLIMEC)
        try:
            c.init_workspace(self.tmp)
            c.notify("textDocument/didOpen", {"textDocument": {"uri": uri, "languageId": "slime", "version": 1, "text": src}})
            diags = c.wait_diagnostics(uri)
            self.assertIn("E0204", diag_codes(diags), f"LSP swallowed E0204: {diags}")
            c.shutdown_and_exit()
        finally:
            c.kill()

    def test_09_lsp_tuple_pattern_shadow_rename(self):
        src = "pub fn f() -> i32 {\n    let x = 1\n    let y = {\n        let (x, z) = (2, 3)\n        x + z\n    }\n    x + y\n}\n"
        p = self._write("tup.slime", src)
        uri = path_to_uri(p)
        c = LspClient(SLIMEC)
        try:
            c.init_workspace(self.tmp)
            c.notify("textDocument/didOpen", {"textDocument": {"uri": uri, "languageId": "slime", "version": 1, "text": src}})
            self.assertEqual(c.wait_diagnostics(uri), [])
            r = c.request("textDocument/rename", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 8}, "newName": "outer_x"})
            self.assertIn("result", r, r)
            renamed = apply_text_edits(src, r["result"]["changes"][uri])
            self.assertIn("let outer_x = 1", renamed)
            self.assertIn("let (x, z) = (2, 3)", renamed, f"inner tuple shadow clobbered:\n{renamed}")
            self.assertIn("x + z", renamed, f"inner tuple shadow use clobbered:\n{renamed}")
            self.assertIn("outer_x + y", renamed)
            c.shutdown_and_exit()
        finally:
            c.kill()

    def test_10_lsp_dup_content_length_and_post_shutdown(self):
        # Conflicting duplicate Content-Length with full matching body must be rejected (no initialize result!).
        c = LspClient(SLIMEC)
        try:
            body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}, separators=(",", ":")).encode("utf-8")
            c.send_raw(f"Content-Length: 5\r\nContent-Length: {len(body)}\r\n\r\n".encode("ascii") + body)
            c.close_stdin()
            out_bytes = c.proc.stdout.read()
            rc = c.proc.wait(timeout=5)
            self.assertNotEqual(rc, 0, "duplicate conflicting Content-Length header was silently accepted")
            self.assertNotIn(b'"capabilities"', out_bytes, f"duplicate conflicting Content-Length executed initialize: {out_bytes!r}")
        finally:
            c.kill()

        # Request after shutdown must return -32600 InvalidRequest per LSP 3.17.
        p = self._write("post.slime", "pub fn main() { let x = 1 }\n")
        c2 = LspClient(SLIMEC)
        try:
            c2.init_workspace(self.tmp)
            c2.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(p), "languageId": "slime", "version": 1, "text": p.read_text()}})
            c2.wait_diagnostics(path_to_uri(p))
            r_shut = c2.request("shutdown", None)
            self.assertIn("result", r_shut, r_shut)
            r_post = c2.request("textDocument/hover", {"textDocument": {"uri": path_to_uri(p)}, "position": {"line": 0, "character": 7}})
            self.assertIn("error", r_post, f"post-shutdown request returned result instead of -32600: {r_post}")
            self.assertEqual(r_post["error"]["code"], -32600)
            c2.notify("exit", None)
            c2.close_stdin()
            c2.proc.wait(timeout=5)
        finally:
            c2.kill()


if __name__ == "__main__":
    unittest.main(verbosity=2)
