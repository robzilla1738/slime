#!/usr/bin/env python3
"""End-to-end tests for self-hosted incremental DB (`db.slime`) and stdio LSP (`lsp.slime`).

Drives the compiled `stage2` `slimec` binary directly over real stdin/stdout pipes
(zero Rust `slime` invocation, zero mocks). Covers:
  1. Strict Content-Length framing, JSON-RPC errors, lifecycle, $/cancelRequest.
  2. CLI `slimec check --incremental` cache hit, body-only skip, interface invalidation,
     corrupt cache recovery, and parity against clean `slimec check`.
  3. Randomized 50-step incremental soundness fuzzing (both `slimec lsp` and CLI
     `check --incremental` vs clean `slimec check`).
  4. LSP hover, definition, completion, rename (scope-aware + shadowing + cross-module),
     ranged UTF-16 incremental edits with emoji, and didClose diagnostic clearing.
  5. Single-line body edit -> publishDiagnostics latency benchmarks (small + large multi-module).
"""

import json
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from urllib.parse import unquote, urlparse

SLIMEC = os.environ.get("Z03_SLIMEC", "")
if not SLIMEC:
    sys.exit("error: set Z03_SLIMEC=/path/to/stage2/slimec")


def path_to_uri(p: Path) -> str:
    return p.resolve().as_uri()


def uri_to_path(uri: str) -> str:
    return unquote(urlparse(uri).path)


def encode_msg(obj: dict) -> bytes:
    body = json.dumps(obj, separators=(",", ":")).encode("utf-8")
    return f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body


class LspClient:
    def __init__(self, binary: str, cwd: str, edition: str = "0.4"):
        args = [binary, "lsp", "--edition", edition]
        self.proc = subprocess.Popen(
            args,
            cwd=cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self.next_id = 1
        self.pending_diags = {}

    def send(self, obj: dict) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(encode_msg(obj))
        self.proc.stdin.flush()

    def send_raw(self, data: bytes) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def recv(self, timeout: float = 10.0) -> dict:
        assert self.proc.stdout is not None
        # Read headers line by line
        headers = {}
        while True:
            line = self.proc.stdout.readline()
            if not line:
                stderr = self.proc.stderr.read().decode("utf-8", "replace") if self.proc.stderr else ""
                raise EOFError(f"unexpected EOF from slimec lsp (rc={self.proc.poll()}, stderr={stderr!r})")
            text = line.decode("ascii").rstrip("\r\n")
            if text == "":
                break
            k, v = text.split(":", 1)
            headers[k.strip().lower()] = v.strip()
        length = int(headers["content-length"])
        buf = b""
        while len(buf) < length:
            chunk = self.proc.stdout.read(length - len(buf))
            if not chunk:
                raise EOFError(f"truncated body ({len(buf)}/{length})")
            buf += chunk
        return json.loads(buf.decode("utf-8"))

    def request(self, method: str, params=None) -> dict:
        rid = self.next_id
        self.next_id += 1
        msg = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)
        while True:
            resp = self.recv()
            if resp.get("method") == "textDocument/publishDiagnostics":
                p = resp["params"]
                self.pending_diags[uri_to_path(p["uri"])] = p["diagnostics"]
                continue
            if resp.get("id") == rid:
                return resp

    def notify(self, method: str, params=None) -> None:
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)

    def wait_diag_for(self, path: Path, clear_first: bool = False) -> list:
        key = str(path.resolve())
        if clear_first:
            self.pending_diags.pop(key, None)
        while key not in self.pending_diags:
            resp = self.recv()
            if resp.get("method") == "textDocument/publishDiagnostics":
                p = resp["params"]
                self.pending_diags[uri_to_path(p["uri"])] = p["diagnostics"]
        return self.pending_diags[key]

    def initialize(self, root: Path) -> dict:
        res = self.request("initialize", {"rootUri": path_to_uri(root), "capabilities": {}})
        self.notify("initialized", {})
        return res

    def close(self) -> int:
        try:
            self.request("shutdown")
            self.notify("exit")
        except Exception:
            pass
        rc = self.proc.wait(timeout=5)
        if self.proc.stdin:
            self.proc.stdin.close()
        if self.proc.stdout:
            self.proc.stdout.close()
        if self.proc.stderr:
            self.proc.stderr.close()
        return rc


def run_check(path: Path, incremental: bool = False, cache: Path = None) -> dict:
    cmd = [SLIMEC, "check"]
    if incremental:
        cmd.append("--incremental")
        if cache is not None:
            cmd.extend(["--cache", str(cache)])
    cmd.append(str(path))
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
    assert p.stdout.strip(), f"empty stdout for {cmd}: rc={p.returncode} stderr={p.stderr!r}"
    return json.loads(p.stdout)


def diag_codes(diags: list) -> list:
    return sorted(d.get("code", "") for d in diags)


def lsp_codes_all(pending: dict) -> list:
    codes = []
    for ds in pending.values():
        for d in ds:
            codes.append(d.get("code", ""))
    return sorted(codes)


class Z03DbLspTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="z03_ide_")).resolve()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_01_protocol_lifecycle_and_negative_controls(self):
        c = LspClient(SLIMEC, str(self.tmp))
        # Request before initialize -> -32002
        r = c.request("textDocument/hover", {"textDocument": {"uri": "file:///a.slime"}, "position": {"line": 0, "character": 0}})
        self.assertEqual(r["error"]["code"], -32002)

        # Initialize
        init = c.initialize(self.tmp)
        caps = init["result"]["capabilities"]
        self.assertEqual(caps["textDocumentSync"], 2)
        self.assertTrue(caps["hoverProvider"])
        self.assertTrue(caps["definitionProvider"])
        self.assertTrue(caps["renameProvider"])
        self.assertIn("completionProvider", caps)

        # Malformed JSON -> -32700, server stays alive
        bad = b"{not valid json"
        c.send_raw(f"Content-Length: {len(bad)}\r\n\r\n".encode("ascii") + bad)
        err = c.recv()
        self.assertEqual(err["error"]["code"], -32700)

        # Unknown method -> -32601
        unk = c.request("custom/doesNotExist")
        self.assertEqual(unk["error"]["code"], -32601)

        # $/cancelRequest cancels matching id -> -32800
        c.notify("$/cancelRequest", {"id": 9999})
        c.send({"jsonrpc": "2.0", "id": 9999, "method": "slime/stats"})
        cancelled = c.recv()
        self.assertEqual(cancelled["id"], 9999)
        self.assertEqual(cancelled["error"]["code"], -32800)

        # Invalid rename identifier -> -32602
        p = self.tmp / "bad_rename.slime"
        p.write_text("pub fn main() { let x = 1 }\n")
        c.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(p), "languageId": "slime", "version": 1, "text": p.read_text()}})
        c.wait_diag_for(p, clear_first=True)
        for bad_name in ["", "fn", "123abc", "a-b"]:
            rr = c.request("textDocument/rename", {"textDocument": {"uri": path_to_uri(p)}, "position": {"line": 0, "character": 20}, "newName": bad_name})
            self.assertEqual(rr["error"]["code"], -32602, f"expected -32602 for {bad_name!r}, got {rr}")

        self.assertEqual(c.close(), 0)

        # Exit without shutdown -> rc == 1
        c2 = LspClient(SLIMEC, str(self.tmp))
        c2.initialize(self.tmp)
        c2.notify("exit")
        self.assertEqual(c2.proc.wait(timeout=5), 1)
        c2.proc.stdin.close(); c2.proc.stdout.close(); c2.proc.stderr.close()

        # Missing Content-Length rejected cleanly
        bad_proc = subprocess.run([SLIMEC, "lsp"], input=b"X-Foo: bar\r\n\r\n{}", capture_output=True, timeout=5)
        self.assertNotEqual(bad_proc.returncode, 0)

        # Oversized Content-Length rejected without OOM
        huge_proc = subprocess.run([SLIMEC, "lsp"], input=b"Content-Length: 99999999\r\n\r\n{}", capture_output=True, timeout=5)
        self.assertNotEqual(huge_proc.returncode, 0)

    def test_02_cli_incremental_cache_and_corruption_fallback(self):
        leaf = self.tmp / "leaf.slime"
        mid = self.tmp / "mid.slime"
        other = self.tmp / "other.slime"
        main = self.tmp / "main.slime"
        cache = self.tmp / "inc.cache"

        leaf.write_text("pub struct Pair { pub a: i32, pub b: i32 }\npub fn make_pair(x: i32) -> Pair { Pair { a: x, b: x + 1 } }\n")
        mid.write_text("use crate.leaf.{Pair, make_pair}\npub fn sum_pair(x: i32) -> i32 { let p: Pair = make_pair(x); p.a + p.b }\n")
        other.write_text("pub fn indep() -> i32 { 42 }\n")
        main.write_text("mod leaf\nmod mid\nmod other\nuse crate.mid.sum_pair\nuse crate.other.indep\npub fn main() { let _ = sum_pair(3) + indep() }\n")

        # 1. Cold run
        r1 = run_check(main, incremental=True, cache=cache)
        self.assertEqual(r1["diags"], [])
        self.assertTrue(cache.exists())
        self.assertFalse(r1["incremental"]["cache_hit"])
        self.assertEqual(r1["incremental"]["rechecked"], 4)

        # 2. Identical rerun -> full cache hit (0 reparse, 0 recheck)
        r2 = run_check(main, incremental=True, cache=cache)
        self.assertEqual(r2["diags"], [])
        self.assertTrue(r2["incremental"]["cache_hit"])
        self.assertEqual(r2["incremental"]["reparsed"], 0)
        self.assertEqual(r2["incremental"]["rechecked"], 0)
        self.assertEqual(r2["incremental"]["skipped_parse"], 4)
        self.assertEqual(r2["incremental"]["skipped_check"], 4)

        # 3. Body-only edit in leaf.slime -> iface unchanged, only leaf rechecked!
        leaf.write_text("pub struct Pair { pub a: i32, pub b: i32 }\npub fn make_pair(x: i32) -> Pair { Pair { a: x, b: x + 2 } }\n")
        r3 = run_check(main, incremental=True, cache=cache)
        self.assertEqual(r3["diags"], [])
        self.assertFalse(r3["incremental"]["iface_changed"])
        self.assertEqual(r3["incremental"]["rechecked"], 1)
        self.assertEqual(r3["incremental"]["skipped_check"], 3)

        # 4. Interface edit in leaf.slime (rename field b -> c) -> invalidates mid!
        leaf.write_text("pub struct Pair { pub a: i32, pub c: i32 }\npub fn make_pair(x: i32) -> Pair { Pair { a: x, c: x + 2 } }\n")
        r4 = run_check(main, incremental=True, cache=cache)
        clean4 = run_check(main, incremental=False)
        self.assertTrue(r4["incremental"]["iface_changed"])
        self.assertGreaterEqual(r4["incremental"]["rechecked"], 2)
        self.assertEqual(diag_codes(r4["diags"]), diag_codes(clean4["diags"]))
        self.assertGreater(len(r4["diags"]), 0)

        # 5. Corrupt cache file falls back cleanly
        cache.write_text("GARBAGE\tNOT_A_CACHE\n")
        r5 = run_check(main, incremental=True, cache=cache)
        self.assertEqual(diag_codes(r5["diags"]), diag_codes(clean4["diags"]))

        # 6. Wrong-version cache falls back cleanly
        cache.write_text("SLIMEC_INC_V99\t0.4\n")
        r6 = run_check(main, incremental=True, cache=cache)
        self.assertEqual(diag_codes(r6["diags"]), diag_codes(clean4["diags"]))

    def test_03_lsp_hover_definition_completion_rename_and_utf16(self):
        math_p = self.tmp / "mathx.slime"
        main_p = self.tmp / "main.slime"
        math_src = (
            "pub const SCALE: i32 = 10\n"
            "@copy\n"
            "pub enum Color { Red, Green }\n"
            "@copy\n"
            "pub struct Point { pub px: i32, pub py: i32 }\n"
            "impl Point {\n"
            "    pub fn total(self) -> i32 { self.px + self.py }\n"
            "}\n"
            "pub fn add_scaled(a: i32, b: i32) -> i32 { (a + b) * SCALE }\n"
            "fn hidden_helper() -> i32 { 7 }\n"
        )
        # Note the 4-byte UTF-8 emoji on line 5 to prove UTF-16 surrogate pair column offsets!
        main_src = (
            "mod mathx\n"
            "use crate.mathx.{Point, Color, add_scaled, SCALE}\n"
            "pub fn main() {\n"
            "    let pt: Point = Point { px: 3, py: 4 }\n"
            "    let tot = pt.total()\n"
            "    let emoji = \"🚀\"; let res = add_scaled(pt.px, tot) + SCALE\n"
            "    let col = Color.Green\n"
            "    let shadow_val = res\n"
            "    { let shadow_val = 99; let _ = shadow_val }\n"
            "    let _ = shadow_val\n"
            "    let _ = col\n"
            "}\n"
        )
        math_p.write_text(math_src)
        main_p.write_text(main_src)

        c = LspClient(SLIMEC, str(self.tmp))
        c.initialize(self.tmp)
        c.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(main_p), "languageId": "slime", "version": 1, "text": main_src}})
        diags = c.wait_diag_for(main_p, clear_first=True)
        self.assertEqual(diags, [], f"unexpected diags: {diags}")

        # Open mathx.slime so cross-module rename/defs have its overlay
        c.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(math_p), "languageId": "slime", "version": 1, "text": math_src}})
        self.assertEqual(c.wait_diag_for(math_p, clear_first=True), [])

        # Hover on `pt` (line 4, col 14)
        h_pt = c.request("textDocument/hover", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 4, "character": 14}})
        self.assertIn("Point", h_pt["result"]["contents"]["value"])

        # Hover on `add_scaled` after UTF-16 emoji `🚀` (2 UTF-16 code units!)
        line5 = main_src.splitlines()[5]
        add_byte = line5.index("add_scaled")
        add_u16 = len(line5[:add_byte].encode("utf-16-le")) // 2
        h_fn = c.request("textDocument/hover", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 5, "character": add_u16}})
        self.assertIn("fn add_scaled(a: i32, b: i32) -> i32", h_fn["result"]["contents"]["value"])

        # Definition on `add_scaled` -> jumps to mathx.slime line 8
        d_fn = c.request("textDocument/definition", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 5, "character": add_u16}})
        self.assertEqual(Path(uri_to_path(d_fn["result"]["uri"])).resolve(), math_p.resolve())
        self.assertEqual(d_fn["result"]["range"]["start"]["line"], 8)

        # Definition on `pt.total` -> mathx.slime line 6
        d_meth = c.request("textDocument/definition", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 4, "character": 18}})
        self.assertEqual(Path(uri_to_path(d_meth["result"]["uri"])).resolve(), math_p.resolve())
        self.assertEqual(d_meth["result"]["range"]["start"]["line"], 6)

        # Definition on `Color.Green` -> mathx.slime line 2
        d_var = c.request("textDocument/definition", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 6, "character": 21}})
        self.assertEqual(Path(uri_to_path(d_var["result"]["uri"])).resolve(), math_p.resolve())
        self.assertEqual(d_var["result"]["range"]["start"]["line"], 2)

        # Definition on `pt.px` -> mathx.slime line 4
        px_u16 = len(line5[: line5.index("px")].encode("utf-16-le")) // 2
        d_fld = c.request("textDocument/definition", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 5, "character": px_u16}})
        self.assertEqual(Path(uri_to_path(d_fld["result"]["uri"])).resolve(), math_p.resolve())
        self.assertEqual(d_fld["result"]["range"]["start"]["line"], 4)

        # Completion after `pt.` -> fields px, py and method total
        comp_pt = c.request("textDocument/completion", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 4, "character": 17}})
        labels_pt = {it["label"] for it in comp_pt["result"]["items"]}
        self.assertTrue({"px", "py", "total"}.issubset(labels_pt), f"got {labels_pt}")

        # Completion after `Color.` -> Red, Green
        comp_col = c.request("textDocument/completion", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 6, "character": 20}})
        labels_col = {it["label"] for it in comp_col["result"]["items"]}
        self.assertTrue({"Red", "Green"}.issubset(labels_col), f"got {labels_col}")

        # Completion after `mathx.` -> hides `hidden_helper`, exposes `add_scaled`
        probe_src = main_src.replace("let _ = col", "let _ = mathx.")
        c.notify("textDocument/didChange", {
            "textDocument": {"uri": path_to_uri(main_p), "version": 2},
            "contentChanges": [{"text": probe_src}],
        })
        c.wait_diag_for(main_p, clear_first=True)
        comp_mod = c.request("textDocument/completion", {"textDocument": {"uri": path_to_uri(main_p)}, "position": {"line": 10, "character": 18}})
        labels_mod = {it["label"] for it in comp_mod["result"]["items"]}
        self.assertIn("add_scaled", labels_mod)
        self.assertNotIn("hidden_helper", labels_mod)

        # Restore clean text using ranged incremental edit!
        c.notify("textDocument/didChange", {
            "textDocument": {"uri": path_to_uri(main_p), "version": 3},
            "contentChanges": [{"range": {"start": {"line": 10, "character": 12}, "end": {"line": 10, "character": 18}}, "text": "col"}],
        })
        self.assertEqual(c.wait_diag_for(main_p, clear_first=True), [])

        # Scope-aware local rename respecting shadowing (`shadow_val` on line 7 -> outer only, NOT line 8!)
        ren_local = c.request("textDocument/rename", {
            "textDocument": {"uri": path_to_uri(main_p)},
            "position": {"line": 7, "character": 10},
            "newName": "outer_val",
        })
        edits = ren_local["result"]["changes"][path_to_uri(main_p)]
        edit_lines = sorted(e["range"]["start"]["line"] for e in edits)
        self.assertEqual(edit_lines, [7, 9], f"shadowed inner line 8 must NOT be renamed! got {edits}")

        # Cross-module function rename (`add_scaled` -> `combine_scaled`)
        ren_fn = c.request("textDocument/rename", {
            "textDocument": {"uri": path_to_uri(main_p)},
            "position": {"line": 5, "character": add_u16},
            "newName": "combine_scaled",
        })
        changes = ren_fn["result"]["changes"]
        self.assertIn(path_to_uri(math_p), changes)
        self.assertIn(path_to_uri(main_p), changes)
        self.assertGreaterEqual(len(changes[path_to_uri(main_p)]), 2)  # use import + call site

        # didClose clears diagnostics
        c.notify("textDocument/didClose", {"textDocument": {"uri": path_to_uri(main_p)}})
        self.assertEqual(c.wait_diag_for(main_p, clear_first=True), [])

        self.assertEqual(c.close(), 0)

    def test_04_generic_repeat_soundness_and_randomized_fuzz(self):
        # First: verify E0407 generic repeat soundness when dep is skeletonized!
        gen_p = self.tmp / "gen.slime"
        app_p = self.tmp / "app.slime"
        gen_src = "pub fn dup<T>(take x: T) -> [T; 2] { [x; 2] }\n"
        app_ok = "mod gen\nuse crate.gen.dup\npub fn main() { let _ = dup(1i32) }\n"
        app_bad = "mod gen\nuse crate.gen.dup\nstruct Boxed { v: i32 }\npub fn main() { let _ = dup(Boxed { v: 1 }) }\n"
        gen_p.write_text(gen_src)
        app_p.write_text(app_ok)
        cache = self.tmp / "gen.cache"
        self.assertEqual(run_check(app_p, incremental=True, cache=cache)["diags"], [])
        app_p.write_text(app_bad)
        r_inc = run_check(app_p, incremental=True, cache=cache)
        r_cln = run_check(app_p, incremental=False)
        self.assertIn("E0407", diag_codes(r_inc["diags"]))
        self.assertEqual(diag_codes(r_inc["diags"]), diag_codes(r_cln["diags"]))

        # Randomized 50-step multi-module soundness fuzzer (body + iface + const + borrow + parse errors)
        fuzz_dir = self.tmp / "fuzz"
        fuzz_dir.mkdir()
        a_p = fuzz_dir / "a.slime"
        b_p = fuzz_dir / "b.slime"
        c_p = fuzz_dir / "c.slime"
        m_p = fuzz_dir / "main.slime"
        fcache = fuzz_dir / "fuzz.cache"

        state = {
            "const_n": 2,
            "field": "val",
            "ret_ty": "i32",
            "a_body": "p.val + N",
            "b_body": "make_s(x).val",
            "c_body": "99",
            "a_copy": True,
            "syntax_err": False,
        }

        def render():
            cp = "@copy\n" if state["a_copy"] else ""
            bad = "let broken = (;\n" if state["syntax_err"] else ""
            a_ret_expr = f"p.{state['field']} + N" if state["field"] == "val" else f"p.{state['field']} + N"
            a_s = (
                f"pub const N: usize = {state['const_n']}usize\n"
                f"{cp}pub struct Rec {{ pub {state['field']}: i32 }}\n"
                f"pub fn get_val(p: Rec) -> {state['ret_ty']} {{ {bad}{state['a_body']} }}\n"
                f"fn helper() -> i32 {{ 1 }}\n"
            )
            b_s = (
                "use crate.a.{Rec, get_val, N}\n"
                "pub fn use_rec(x: i32) -> i32 {\n"
                "    let r = Rec { val: x }\n"
                "    let arr: [i32; 2] = [1i32; N]\n"
                "    let v: i32 = get_val(r)\n"
                "    let w: i32 = get_val(r)\n"
                "    v + w + arr[0usize]\n"
                "}\n"
            )
            c_s = f"pub fn indep() -> i32 {{ {state['c_body']} }}\n"
            m_s = (
                "mod a\nmod b\nmod c\n"
                "use crate.b.use_rec\n"
                "use crate.c.indep\n"
                "pub fn main() { let _ = use_rec(1) + indep() }\n"
            )
            return {a_p: a_s, b_p: b_s, c_p: c_s, m_p: m_s}

        rng = random.Random(20270102)
        client = LspClient(SLIMEC, str(fuzz_dir))
        self.addCleanup(client.close)
        client.initialize(fuzz_dir)
        files = render()
        for fp, txt in files.items():
            fp.write_text(txt)
        client.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(m_p), "languageId": "slime", "version": 1, "text": files[m_p]}})
        client.wait_diag_for(m_p, clear_first=True)
        for fp in (a_p, b_p, c_p):
            client.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(fp), "languageId": "slime", "version": 1, "text": files[fp]}})
            client.wait_diag_for(fp, clear_first=True)

        body_only_skips = 0
        for step in range(50):
            kind = rng.choice(["c_body", "a_body_ok", "a_body_err", "field", "ret_ty", "const_n", "a_copy", "syntax_err"])
            prev_iface = (state["const_n"], state["field"], state["ret_ty"], state["a_copy"], state["syntax_err"])
            if kind == "c_body":
                state["c_body"] = str(rng.randint(1, 500))
                target = c_p
            elif kind == "a_body_ok":
                state["a_body"] = f"p.{state['field']} + {rng.randint(1, 20)}"
                target = a_p
            elif kind == "a_body_err":
                state["a_body"] = '"wrong"'
                target = a_p
            elif kind == "field":
                state["field"] = rng.choice(["val", "num"])
                if "p." in state["a_body"]:
                    state["a_body"] = f"p.{state['field']} + 1"
                target = a_p
            elif kind == "ret_ty":
                state["ret_ty"] = rng.choice(["i32", "bool"])
                target = a_p
            elif kind == "const_n":
                state["const_n"] = rng.choice([2, 3])
                target = a_p
            elif kind == "a_copy":
                state["a_copy"] = not state["a_copy"]
                target = a_p
            else:
                state["syntax_err"] = not state["syntax_err"]
                target = a_p

            prev_text = files[target]
            files = render()
            target.write_text(files[target])
            client.pending_diags.pop(str(target.resolve()), None)
            client.notify("textDocument/didChange", {
                "textDocument": {"uri": path_to_uri(target), "version": step + 2},
                "contentChanges": [{"text": files[target]}],
            })
            client.wait_diag_for(target)
            st = client.request("slime/stats")["result"]
            new_iface = (state["const_n"], state["field"], state["ret_ty"], state["a_copy"], state["syntax_err"])
            if files[target] == prev_text:
                self.assertTrue(st["cache_hit"], f"identical edit should hit cache: {st}")
                self.assertEqual(st["rechecked"], 0)
            elif kind == "c_body":
                self.assertFalse(st["iface_changed"])
                self.assertEqual(st["rechecked"], 1)
                self.assertEqual(st["skipped_check"], 3)
                body_only_skips += 1
            elif kind in ("a_body_ok", "a_body_err") and new_iface == prev_iface and not state["syntax_err"]:
                if not st["iface_changed"]:
                    self.assertEqual(st["rechecked"], 1)
                    body_only_skips += 1

            # Verify CLI incremental matches clean `slimec check` 100%!
            clean = run_check(m_p, incremental=False)
            inc = run_check(m_p, incremental=True, cache=fcache)
            self.assertEqual(
                diag_codes(inc["diags"]),
                diag_codes(clean["diags"]),
                f"step {step} ({kind}) CLI incremental mismatch: inc={inc} clean={clean}",
            )
            # Verify live LSP diagnostics match clean `slimec check`!
            # (Note: clean check includes module-level diags too; compare per-code coverage.)
            if not state["syntax_err"]:
                self.assertEqual(
                    lsp_codes_all(client.pending_diags),
                    diag_codes(clean["diags"]),
                    f"step {step} ({kind}) LSP mismatch: lsp={client.pending_diags} clean={clean}",
                )

        self.assertGreater(body_only_skips, 5)
        self.assertEqual(client.close(), 0)
        print(f"  [fuzz] 50/50 randomized steps matched clean slimec check (body_only_skips={body_only_skips})")

    def test_05_latency_benchmark_small_and_50_module(self):
        # Small 4-module project + 50-module project (~2,500 lines)
        for label, n_mods in [("4mod", 3), ("50mod", 49)]:
            d = self.tmp / f"bench_{label}"
            d.mkdir()
            mod_decls = []
            uses = []
            calls = []
            for i in range(n_mods):
                mp = d / f"m{i}.slime"
                fns = [f"pub fn m{i}_f{j}(x: i32) -> i32 {{ x + {j} }}" for j in range(10)]
                mp.write_text("\n".join(fns) + "\n")
                mod_decls.append(f"mod m{i}")
                uses.append(f"use crate.m{i}.m{i}_f0")
                calls.append(f"m{i}_f0(1)")
            main_p = d / "main.slime"
            main_p.write_text("\n".join(mod_decls + uses) + "\npub fn main() { let _ = " + " + ".join(calls) + " }\n")
            target_p = d / "m0.slime"
            base_txt = target_p.read_text()

            client = LspClient(SLIMEC, str(d))
            client.initialize(d)
            t_cold0 = time.perf_counter()
            client.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(main_p), "languageId": "slime", "version": 1, "text": main_p.read_text()}})
            self.assertEqual(client.wait_diag_for(main_p, clear_first=True), [])
            cold_ms = (time.perf_counter() - t_cold0) * 1000.0

            client.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(target_p), "languageId": "slime", "version": 1, "text": base_txt}})
            self.assertEqual(client.wait_diag_for(target_p, clear_first=True), [])

            samples = []
            last_stats = None
            for k in range(25):
                edited = base_txt.replace("x + 0", f"x + {k + 1}", 1)
                t0 = time.perf_counter()
                client.notify("textDocument/didChange", {
                    "textDocument": {"uri": path_to_uri(target_p), "version": k + 2},
                    "contentChanges": [{"text": edited}],
                })
                ds = client.wait_diag_for(target_p, clear_first=True)
                samples.append((time.perf_counter() - t0) * 1000.0)
                self.assertEqual(ds, [])
                if k == 24:
                    last_stats = client.request("slime/stats")["result"]

            self.assertFalse(last_stats["iface_changed"])
            self.assertEqual(last_stats["rechecked"], 1)
            self.assertEqual(last_stats["skipped_check"], n_mods)
            p50 = statistics.median(samples)
            p95 = sorted(samples)[int(len(samples) * 0.95) - 1]
            mx = max(samples)
            print(f"  [bench:{label}] cold={cold_ms:.2f}ms warm_p50={p50:.2f}ms warm_p95={p95:.2f}ms max={mx:.2f}ms rechecked={last_stats['rechecked']} skipped={last_stats['skipped_check']}")
            self.assertEqual(client.close(), 0)

    def test_06_rename_disambiguation_and_100k_latency(self):
        # 1. Disambiguated struct field rename (`A.x` must NOT touch `B.x`) & struct-lit label-safe local rename.
        p = self.tmp / "ren_disambig.slime"
        src = (
            "@copy\n"
            "pub struct Alpha { pub x: i32 }\n"
            "@copy\n"
            "pub struct Beta { pub x: i32 }\n"
            "pub fn main() {\n"
            "    let x = 7\n"
            "    let a: Alpha = Alpha { x: x }\n"
            "    let b: Beta = Beta { x: 9 }\n"
            "    let _ = a.x + b.x\n"
            "}\n"
        )
        p.write_text(src)
        client = LspClient(SLIMEC, str(self.tmp))
        self.addCleanup(client.close)
        client.initialize(self.tmp)
        client.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(p), "languageId": "slime", "version": 1, "text": src}})
        self.assertEqual(client.wait_diag_for(p, clear_first=True), [])

        # Rename Alpha.x (line 8, `a.x`) -> only Alpha's def (line 1) + `a.x` (line 8), NOT `b.x` or Beta.x!
        line8 = src.splitlines()[8]
        ax_col = line8.index("a.x") + 2
        r_fld = client.request("textDocument/rename", {
            "textDocument": {"uri": path_to_uri(p)},
            "position": {"line": 8, "character": ax_col},
            "newName": "ax",
        })
        fld_edits = r_fld["result"]["changes"][path_to_uri(p)]
        fld_pos = sorted((e["range"]["start"]["line"], e["range"]["start"]["character"]) for e in fld_edits)
        self.assertEqual(fld_pos, [(1, src.splitlines()[1].index("x")), (8, ax_col)], f"got {fld_edits}")

        # Rename local `x` (line 5) -> line 5 decl + line 6 value `x` ONLY, NOT struct-lit label `x:` or `a.x` or `b.x`!
        line6 = src.splitlines()[6]
        val_col = line6.index(": x") + 2
        r_loc = client.request("textDocument/rename", {
            "textDocument": {"uri": path_to_uri(p)},
            "position": {"line": 5, "character": 8},
            "newName": "local_x",
        })
        loc_edits = r_loc["result"]["changes"][path_to_uri(p)]
        loc_pos = sorted((e["range"]["start"]["line"], e["range"]["start"]["character"]) for e in loc_edits)
        self.assertEqual(loc_pos, [(5, 8), (6, val_col)], f"got {loc_edits}")

        # 2. 100k-line (111,079 lines, 100 modules) warm single-line body edit latency
        d100 = self.tmp / "bench_100k"
        d100.mkdir()
        decls, uses, calls = [], [], []
        for i in range(99):
            lines = []
            for j in range(112):
                lines.append(f"pub fn m{i}_f{j}(x: i32) -> i32 {{")
                lines.append(f"    let a = x + {j}")
                lines.append("    let b = a + 1")
                lines.append("    let c = b + 2")
                lines.append("    let d = c + 3")
                lines.append("    let e = d + 4")
                lines.append("    let f = e + 5")
                lines.append("    let g = f + 6")
                lines.append("    g")
                lines.append("}")
            (d100 / f"m{i}.slime").write_text("\n".join(lines) + "\n")
            decls.append(f"mod m{i}")
            uses.append(f"use crate.m{i}.m{i}_f0")
            calls.append(f"m{i}_f0(1)")
        main_p = d100 / "main.slime"
        main_p.write_text("\n".join(decls + uses) + "\npub fn main() { let _ = " + " + ".join(calls) + " }\n")
        total_lines = sum(len(f.read_text().splitlines()) for f in d100.glob("*.slime"))
        c100 = LspClient(SLIMEC, str(d100))
        self.addCleanup(c100.close)
        c100.initialize(d100)
        t_cold = time.perf_counter()
        c100.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(main_p), "languageId": "slime", "version": 1, "text": main_p.read_text()}})
        self.assertEqual(c100.wait_diag_for(main_p, clear_first=True), [])
        cold_ms = (time.perf_counter() - t_cold) * 1000.0
        tp = d100 / "m0.slime"
        tsrc = tp.read_text()
        c100.notify("textDocument/didOpen", {"textDocument": {"uri": path_to_uri(tp), "languageId": "slime", "version": 1, "text": tsrc}})
        self.assertEqual(c100.wait_diag_for(tp, clear_first=True), [])
        samples = []
        for k in range(15):
            ed = tsrc.replace("let a = x + 0", f"let a = x + {k + 1}", 1)
            t0 = time.perf_counter()
            c100.notify("textDocument/didChange", {"textDocument": {"uri": path_to_uri(tp), "version": k + 2}, "contentChanges": [{"text": ed}]})
            self.assertEqual(c100.wait_diag_for(tp, clear_first=True), [])
            samples.append((time.perf_counter() - t0) * 1000.0)
        st = c100.request("slime/stats")["result"]
        self.assertFalse(st["iface_changed"])
        self.assertEqual(st["rechecked"], 1)
        self.assertEqual(st["skipped_check"], 99)
        p50 = statistics.median(samples)
        p95 = sorted(samples)[int(len(samples) * 0.95) - 1]
        print(f"  [bench:100k:{total_lines}L] cold={cold_ms:.1f}ms warm_p50={p50:.2f}ms warm_p95={p95:.2f}ms max={max(samples):.2f}ms rechecked={st['rechecked']} skipped={st['skipped_check']}")
        self.assertLess(p95, 30.0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
