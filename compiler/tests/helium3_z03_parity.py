"""Wave 3 Z03 parity harness: stage-by-stage agreement between self-hosted slimec and Rust slime."""

import hashlib
import json
import os
import pathlib
import random
import subprocess
import tempfile
import unittest


REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]


def slimec():
    return os.environ["Z03_SLIMEC"]


def rust_slime():
    return os.environ["SLIME"]


def rt_path():
    return str(REPO_ROOT / "compiler" / "rt" / "slime_selfhost_rt.c")


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def lsp_encode(obj):
    body = json.dumps(obj).encode("utf-8")
    return f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body


def lsp_read_all(raw):
    msgs = []
    pos = 0
    while pos < len(raw):
        hdr_end = raw.find(b"\r\n\r\n", pos)
        if hdr_end < 0:
            break
        hdr = raw[pos:hdr_end].decode("ascii")
        length = 0
        for line in hdr.split("\r\n"):
            if line.lower().startswith("content-length:"):
                length = int(line.split(":", 1)[1].strip())
        start = hdr_end + 4
        msgs.append(json.loads(raw[start:start + length].decode("utf-8")))
        pos = start + length
    return msgs


PREBOUND_AND_FNMUT_SRC = """
fn apply_take(take f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }
fn apply_read(f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }
fn apply_once(take f: FnOnce(i32) -> i32, x: i32) -> i32 { f(x) }
fn apply_mut(mut f: FnMut(i32) -> i32, a: i32, b: i32) -> i32 { f(a) + f(b) }
fn apply_mut_twice(mut f: FnMut(i32) -> i32) -> i32 {
    let x = f(3i32)
    let y = f(4i32)
    x * 10i32 + y
}
fn add_seven(x: i32) -> i32 { x + 7i32 }
struct Handler { cb: Fn(i32) -> i32 }
fn make_from_prebound(k: i32) -> Fn(i32) -> i32 {
    let f: Fn(i32) -> i32 = |x| x + k
    f
}
pub fn main() {
    let base = 32i32
    let add_base = |x| x + base
    let r2 = apply_read(add_base, 8i32)
    let r1 = apply_take(add_base, 10i32)
    let add_base_once = |x| x + base
    let r3 = apply_once(add_base_once, 1i32)
    let r4 = apply_read(|x| x + base, 5i32)
    let h = Handler { cb: |x| x + base }
    let r5 = h.cb(2i32)
    let maker = make_from_prebound(11i32)
    let r6 = maker(4i32)
    let r7 = apply_take(add_seven, 3i32)
    let mut fp = |x| x * 2i32
    let r8 = apply_take(fp, 6i32)
    fp = add_seven
    let r9 = apply_read(fp, 2i32)
    let mut acc = 10i32
    let r10 = apply_mut(mut |x| { acc += x; acc }, 3i32, 5i32)
    let r11 = acc
    let mut n = 0i32
    let mut inc = |x| { n += x; n }
    let _ = inc(1i32)
    let r12 = apply_mut_twice(mut inc)
    let _ = inc(2i32)
    let r13 = n
    let mut stored_acc = 100i32
    let mut stored_mut: FnMut(i32) -> i32 = |x| { stored_acc += x; stored_acc }
    let r14 = apply_mut(mut stored_mut, 5i32, 10i32)
    println(r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8 + r9 + r10 + r11 + r12 + r13 + r14)
}
"""


class Helium3Z03Parity(unittest.TestCase):
    def check_reject(self, src, code, modules=None):
        with tempfile.TemporaryDirectory(dir=REPO_ROOT) as td:
            root = pathlib.Path(td)
            p = root / "main.slime"
            p.write_text(src)
            if modules:
                for nm, body in modules.items():
                    (root / f"{nm}.slime").write_text(body)
            r = subprocess.run([slimec(), "check", str(p)], capture_output=True, text=True, timeout=20)
            out = r.stdout + r.stderr
            self.assertNotEqual(r.returncode, 0, f"expected {code}, got ok for:\n{src}")
            self.assertIn(code, out, f"expected {code}, got:\n{out}")

    def compare_engines(self, src, expected, check_llvm=False, modules=None, check_rust=True):
        with tempfile.TemporaryDirectory(dir=REPO_ROOT) as td:
            root = pathlib.Path(td)
            p = root / "main.slime"
            p.write_text(src)
            if modules:
                for nm, body in modules.items():
                    (root / f"{nm}.slime").write_text(body)
            if check_rust:
                rr = subprocess.run([rust_slime(), "run", str(p)], capture_output=True, text=True, timeout=25)
                self.assertEqual(rr.returncode, 0, rr.stderr + rr.stdout)
                self.assertEqual(rr.stdout, expected, f"rust mismatch:\n{src}")
            rv = subprocess.run([slimec(), "run", str(p)], capture_output=True, text=True, timeout=25)
            self.assertEqual(rv.returncode, 0, rv.stderr + rv.stdout)
            self.assertEqual(rv.stdout, expected, f"vm mismatch:\n{src}")
            bc_bin = root / "prog_c"
            bc = subprocess.run([slimec(), "build", str(p), "--rt", rt_path(), "-o", str(bc_bin)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bc.returncode, 0, bc.stderr + bc.stdout)
            rc = subprocess.run([str(bc_bin)], capture_output=True, text=True, timeout=20)
            self.assertEqual(rc.returncode, 0, rc.stderr + rc.stdout)
            self.assertEqual(rc.stdout, expected, f"native c mismatch:\n{src}")
            if check_llvm:
                bl_bin = root / "prog_ll"
                bl = subprocess.run([slimec(), "build", str(p), "--backend", "llvm", "-o", str(bl_bin)],
                                    capture_output=True, text=True, timeout=30)
                self.assertEqual(bl.returncode, 0, bl.stderr + bl.stdout)
                rl = subprocess.run([str(bl_bin)], capture_output=True, text=True, timeout=20)
                self.assertEqual(rl.returncode, 0, rl.stderr + rl.stdout)
                self.assertEqual(rl.stdout, expected, f"llvm mismatch:\n{src}")

    def test_stage_identity_and_self_check(self):
        r = subprocess.run([slimec(), "check", str(REPO_ROOT / "compiler" / "src" / "main.slime")],
                           capture_output=True, text=True, timeout=30)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        data = json.loads(r.stdout)
        self.assertEqual(data["diags"], [])
        s3 = os.environ.get("Z03_SLIMEC_S3")
        if s3:
            self.assertEqual(sha256_file(slimec()), sha256_file(s3))

    def test_once_const_parity_cycle_and_negatives(self):
        self.compare_engines(
            """
mod sub
use sub.{EXTRA}
@once
const BASE: i32 = 10i32 + 5i32
@once
const LABEL: String = String.from("hello")
pub fn main() {
    @once
    const LOCAL: i32 = BASE * 2i32 + EXTRA
    println(LOCAL)
    println(LABEL.len())
}
""",
            "37\n5\n",
            modules={"sub": "@once\npub const EXTRA: i32 = 3i32 + 4i32\n"},
            check_llvm=False,
            check_rust=False,
        )
        self.compare_engines(
            """
@once
const BASE: i32 = 10i32 + 5i32
pub fn main() {
    @once
    const LOCAL: i32 = BASE * 2i32
    println(LOCAL)
}
""",
            "30\n",
            check_llvm=True,
            check_rust=True,
        )
        # Cycle trap: VM traps nonzero, C exits 5, LLVM exits 5.
        cycle_src = """
fn get_a() -> i32 { A }
@once
const A: i32 = get_b() + 1i32
fn get_b() -> i32 { B }
@once
const B: i32 = get_a() + 1i32
pub fn main() { println(A) }
"""
        with tempfile.TemporaryDirectory(dir=REPO_ROOT) as td:
            root = pathlib.Path(td)
            p = root / "main.slime"
            p.write_text(cycle_src)
            rv = subprocess.run([slimec(), "run", str(p)], capture_output=True, text=True, timeout=20)
            self.assertNotEqual(rv.returncode, 0)
            bc_bin = root / "cyc_c"
            bc = subprocess.run([slimec(), "build", str(p), "--rt", rt_path(), "-o", str(bc_bin)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bc.returncode, 0, bc.stderr + bc.stdout)
            rc = subprocess.run([str(bc_bin)], capture_output=True, text=True, timeout=20)
            self.assertEqual(rc.returncode, 5, rc.stderr)
            bl_bin = root / "cyc_ll"
            bl = subprocess.run([slimec(), "build", str(p), "--backend", "llvm", "-o", str(bl_bin)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bl.returncode, 0, bl.stderr + bl.stdout)
            rl = subprocess.run([str(bl_bin)], capture_output=True, text=True, timeout=20)
            self.assertEqual(rl.returncode, 5, rl.stderr)
        for code, src in [
            ("E0200", "@once\npub fn bad() -> i32 { 1i32 }\n"),
            ("E0330", '@once\nconst BAD_STR: str = "hi"\npub fn f() -> usize { BAD_STR.len() }\n'),
            ("E0330", "@once\nconst BAD_SEC: Secret<i32> = Secret.new(1i32)\npub fn f() -> i32 { 0i32 }\n"),
            ("E0330", "@once\nconst BAD_ATOM: AtomicU64 = AtomicU64.new(0u64)\npub fn f() -> i32 { 0i32 }\n"),
            ("E0330", "@linear\nstruct Tok { v: i32 }\n@once\nconst BAD_LIN: Tok = Tok { v: 1i32 }\npub fn f() -> i32 { 0i32 }\n"),
            ("E0301", "@once\nconst PAT: i32 = 1i32 + 2i32\npub fn f(x: i32) -> i32 { match x { PAT => 1i32, _ => 0i32 } }\n"),
            ("E0301", 'fn take_s(take s: String) -> usize { s.len() }\n@once\nconst S: String = String.from("hi")\npub fn f() -> usize { take_s(take S) }\n'),
            ("E0301", 'fn mut_s(mut s: String) -> usize { s.len() }\n@once\nconst S: String = String.from("hi")\npub fn f() -> usize { mut_s(mut S) }\n'),
            ("E0510", "@gpu(compute)\npub fn k() { let _ = BASE }\n@once\nconst BASE: i32 = 1i32 + 2i32\n"),
            ("E0101", "@once\nconst BAD_NO_INIT: i32\n"),
            ("E_ALLOC_IN_NO_ALLOC", "@once\nconst BASE: i32 = 1i32 + 2i32\n@no_alloc\npub fn f() -> i32 { BASE }\n"),
        ]:
            with self.subTest(once_neg=code):
                self.check_reject(src, code)

    def test_closures_fn_fnmut_fnonce_and_negatives(self):
        self.compare_engines(PREBOUND_AND_FNMUT_SRC, "559\n", check_rust=True)
        self.compare_engines(
            """
fn apply_read(f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn main() {
    let s = String.from("abcdef")
    let f = |x| s.len().to_i32() + x
    println(apply_read(f, 4i32) + s.len().to_i32())
}
""",
            "16\n",
            check_rust=True,
        )
        self.check_reject(
            "fn apply_read(f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }\n"
            "pub fn run() -> i32 { let mut n = 0i32; let mut f = |x| { n += x; n }; apply_read(f, 3i32) }\n",
            "E0405",
        )
        self.check_reject(
            "fn apply_take_mut(take f: FnMut(i32) -> i32) -> i32 { let mut g = f; g(1i32) }\n"
            "pub fn run() -> i32 { let mut n = 0i32; let mut f = |x| { n += x; n }; apply_take_mut(f) }\n",
            "E0323",
        )
        self.check_reject(
            "fn apply_take(take f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }\n"
            'pub fn run() -> i32 { let s = String.from("abcdef"); let f = |x| s.len().to_i32() + x; apply_take(f, 4i32) }\n',
            "E0323",
        )
        # Lowercase fn(...) escaping capture must remain rejected (anonymous.py contract).
        self.check_reject(
            "fn make(n: i32) -> fn(i32) -> i32 { let f = |x: i32| x + n; f }\npub fn main() {}\n",
            "E0409",
        )

    def test_tape_shift_vm_and_c(self):
        # 1-arg shift and 4-arg shift (both Ok and collision Err) match across VM and C.
        self.compare_engines(
            """
@copy
struct Ev { is_t: bool, v: i32 }
pub fn main() {
    let t = Tape.generate(4u32, |i| Ev { is_t: i == 1u32, v: if i == 1u32 { 7i32 } else { 0i32 } })
    match t.shift(1i64) {
        Ok(nt) => {
            println(nt.len())
            match nt.get(2u32) { Some(e) => println(e.v), None => println(-9) }
        }
        Err(_) => println(-1),
    }
    match t.shift(|e| e.is_t, |e| e.v == 0i32, Ev { is_t: false, v: 0i32 }, 1i64) {
        Ok(nt) => {
            println(nt.len())
            match nt.get(2u32) { Some(e) => println(e.v), None => println(-9) }
        }
        Err(_) => println(-2),
    }
    let bad = Tape.generate(4u32, |i| Ev { is_t: i == 1u32, v: i.to_i32() })
    match bad.shift(|e| e.is_t, |e| e.v == 0i32, Ev { is_t: false, v: 0i32 }, 1i64) {
        Ok(_) => println(99),
        Err(_) => println(-3),
    }
}
""",
            "4\n7\n4\n7\n-3\n",
            check_rust=False,
        )

    def test_int_array_refinement_and_dup_and_privacy(self):
        self.compare_engines(
            """
pub fn main() {
    let mut a = [1, 2, 3]
    let b: [u16; 3] = [4u16, 5u16, 6u16]
    a = b
    println(a[0usize] + a[2usize])
}
""",
            "10\n",
            check_llvm=True,
            check_rust=True,
        )
        self.check_reject(
            "pub fn main() { let mut a: [i32; 3] = [1, 2, 3]; let b: [u16; 3] = [4u16, 5u16, 6u16]; a = b }\n",
            "E0301",
        )
        self.check_reject(
            "pub fn main() { let mut a = [300, 1, 2]; let b: [u8; 3] = [1u8, 2u8, 3u8]; a = b }\n",
            "E0301",
        )
        self.check_reject(
            'pub fn main() { let s = String.from("hi"); let _ = [s, s] }\n',
            "E_USE_AFTER_MOVE",
        )
        self.compare_engines(
            "fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\n"
            "pub fn main() { let a = make_pair(3i32); println(a[0usize] + a[1usize]) }\n",
            "6\n",
            check_rust=True,
        )
        self.check_reject(
            'fn make_pair<T>(x: T) -> [T; 2] { [x, x] }\npub fn main() { let _ = make_pair(String.from("hi")) }\n',
            "E_MOVE_OUT_OF_BORROW",
        )
        self.check_reject(
            "mod sub\nuse sub.{secret}\npub fn main() { println(secret()) }\n",
            "E0211",
            modules={"sub": "fn secret() -> i32 { 7i32 }\npub fn open() -> i32 { 8i32 }\n"},
        )
        self.compare_engines(
            "mod sub\nuse sub.{open}\npub fn main() { println(open()) }\n",
            "8\n",
            modules={"sub": "fn secret() -> i32 { 7i32 }\npub fn open() -> i32 { 8i32 }\n"},
            check_rust=False,
        )

    def test_cli_drop_in_flags_package_dir_and_fmt(self):
        with tempfile.TemporaryDirectory(dir=REPO_ROOT) as td:
            root = pathlib.Path(td)
            ok = root / "ok.slime"
            ok.write_text("pub fn main() { println(1) }   \r\n")
            # Missing arg errors must return exit 2.
            for args in [
                ["check", "--cache"],
                ["check", str(ok), "--cache"],
                ["check", "--edition"],
                ["build", str(ok), "-o"],
                ["build", str(ok), "--out"],
                ["build", str(ok), "--target"],
                ["build", str(ok), "--backend"],
            ]:
                r = subprocess.run([slimec(), *args], capture_output=True, text=True, timeout=15)
                self.assertEqual(r.returncode, 2, f"{args}: rc={r.returncode} {r.stderr}")
            # fmt --check --json dirty -> rc=1, format -> rc=0, re-check -> changed=0.
            r1 = subprocess.run([slimec(), "fmt", str(ok), "--check", "--json"], capture_output=True, text=True, timeout=15)
            self.assertEqual(r1.returncode, 1, r1.stdout + r1.stderr)
            j1 = json.loads(r1.stdout)
            self.assertEqual((j1["schema_version"], j1["check"], j1["changed"], j1["errors"]), (1, True, 1, 0))
            r2 = subprocess.run([slimec(), "fmt", str(ok), "--json"], capture_output=True, text=True, timeout=15)
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            r3 = subprocess.run([slimec(), "fmt", str(ok), "--check", "--json"], capture_output=True, text=True, timeout=15)
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            self.assertEqual(json.loads(r3.stdout)["changed"], 0)
            # build --release --out
            bin_p = root / "rel_bin"
            rb = subprocess.run([slimec(), "build", str(ok), "--release", "--rt", rt_path(), "--out", str(bin_p)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(rb.returncode, 0, rb.stdout + rb.stderr)
            # build --target web
            web_dir = root / "web_out"
            web_dir.mkdir()
            rw = subprocess.run([slimec(), "build", str(ok), "--target", "web", "-o", str(web_dir)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(rw.returncode, 0, rw.stdout + rw.stderr)
            self.assertTrue((web_dir / "ok.wasm").exists())
            self.assertTrue((web_dir / "index.html").exists())
            # Package directory + --locked
            r_pkg = subprocess.run([slimec(), "check", str(REPO_ROOT / "packages" / "dsp_ring")],
                                   capture_output=True, text=True, timeout=20)
            self.assertEqual(r_pkg.returncode, 0, r_pkg.stdout + r_pkg.stderr)
            pkg = root / "mypkg"
            (pkg / "src").mkdir(parents=True)
            (pkg / "slime.toml").write_text('[package]\nname = "mypkg"\nversion = "0.1.0"\n')
            (pkg / "src" / "main.slime").write_text("pub fn main() { println(42) }\n")
            rl_bad = subprocess.run([slimec(), "check", str(pkg), "--locked"], capture_output=True, text=True, timeout=15)
            self.assertNotEqual(rl_bad.returncode, 0)
            (pkg / "slime.lock").write_text("version = 1\n")
            rl_ok = subprocess.run([slimec(), "check", str(pkg), "--locked"], capture_output=True, text=True, timeout=15)
            self.assertEqual(rl_ok.returncode, 0, rl_ok.stdout + rl_ok.stderr)

    def test_lsp_struct_field_rename(self):
        with tempfile.TemporaryDirectory(dir=REPO_ROOT) as td:
            root = pathlib.Path(td)
            lib = root / "pt.slime"
            main = root / "main.slime"
            lib_src = "pub struct Point { pub x: i32, pub y: i32 }\npub fn get_x(p: Point) -> i32 { p.x }\n"
            main_src = "mod pt\nuse pt.{Point, get_x}\npub fn main() { let p = Point { x: 3i32, y: 4i32 }; println(get_x(p) + p.x) }\n"
            lib.write_text(lib_src)
            main.write_text(main_src)
            lib_uri = lib.as_uri()
            main_uri = main.as_uri()
            # Trigger rename from declaration site `x` in `pt.slime` line 0 col 23.
            reqs = [
                {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}},
                {"jsonrpc": "2.0", "method": "textDocument/didOpen",
                 "params": {"textDocument": {"uri": lib_uri, "languageId": "slime", "version": 1, "text": lib_src}}},
                {"jsonrpc": "2.0", "method": "textDocument/didOpen",
                 "params": {"textDocument": {"uri": main_uri, "languageId": "slime", "version": 1, "text": main_src}}},
                {"jsonrpc": "2.0", "id": 2, "method": "textDocument/rename",
                 "params": {"textDocument": {"uri": lib_uri}, "position": {"line": 0, "character": 23}, "newName": "px"}},
                {"jsonrpc": "2.0", "id": 3, "method": "textDocument/rename",
                 "params": {"textDocument": {"uri": main_uri}, "position": {"line": 2, "character": 32}, "newName": "qx"}},
                {"jsonrpc": "2.0", "id": 4, "method": "shutdown", "params": None},
                {"jsonrpc": "2.0", "method": "exit", "params": None},
            ]
            payload = b"".join(lsp_encode(m) for m in reqs)
            proc = subprocess.run([slimec(), "lsp"], input=payload, capture_output=True, timeout=20)
            self.assertEqual(proc.returncode, 0, proc.stderr.decode("utf-8", errors="replace"))
            msgs = {m.get("id"): m for m in lsp_read_all(proc.stdout) if "id" in m}
            for req_id, expected_name in [(2, "px"), (3, "qx")]:
                res = msgs[req_id]["result"]
                self.assertIsNotNone(res, f"rename id={req_id} returned null")
                changes = res["changes"]
                self.assertIn(lib_uri, changes)
                self.assertIn(main_uri, changes)
                self.assertGreaterEqual(len(changes[lib_uri]), 2)   # decl + p.x
                self.assertGreaterEqual(len(changes[main_uri]), 2)  # literal x: + p.x
                for uri, eds in changes.items():
                    for ed in eds:
                        self.assertEqual(ed["newText"], expected_name)

    def test_corpus_stage_agreement(self):
        targets = sorted(
            list((REPO_ROOT / "examples").glob("*.slime"))
            + list((REPO_ROOT / "std").glob("*/src/lib.slime"))
            + list((REPO_ROOT / "packages").glob("*/src/lib.slime"))
            + list((REPO_ROOT / "packages").glob("*/src/main.slime"))
        )
        self.assertGreaterEqual(len(targets), 300)
        mismatches = []
        for t in targets:
            r_sc = subprocess.run([slimec(), "check", str(t)], capture_output=True, text=True, timeout=30)
            r_rs = subprocess.run([rust_slime(), "check", str(t)], capture_output=True, text=True, timeout=30)
            if (r_sc.returncode == 0) != (r_rs.returncode == 0):
                mismatches.append((str(t.relative_to(REPO_ROOT)), r_rs.returncode, r_sc.returncode, (r_sc.stdout + r_sc.stderr)[:200]))
        self.assertEqual(mismatches, [], f"corpus mismatches ({len(mismatches)}): {mismatches[:10]}")
        inv = REPO_ROOT / "packages" / "priority_queue" / "tests" / "invalid" / "src" / "lib.slime"
        r_inv = subprocess.run([slimec(), "check", str(inv)], capture_output=True, text=True, timeout=20)
        self.assertNotEqual(r_inv.returncode, 0)

    def test_generated_120_stage_agreement(self):
        rng = random.Random(20270102)
        with tempfile.TemporaryDirectory(dir=REPO_ROOT) as td:
            root = pathlib.Path(td)
            for idx in range(120):
                a = rng.randint(-50, 50)
                b = rng.randint(1, 20)
                c = rng.randint(0, 15)
                n = rng.randint(1, 8)
                op = rng.choice(["+", "-", "*"])
                use_once = (idx % 5 == 0)
                use_closure = (idx % 4 == 0)
                once_decl = f"@once\nconst K: i32 = {a}i32 + {b}i32\n" if use_once else f"const K: i32 = {a + b}i32\n"
                if use_closure:
                    body = f"""
fn apply(f: Fn(i32) -> i32, x: i32) -> i32 {{ f(x) }}
{once_decl}
pub fn main() {{
    let bias = {c}i32
    let mut acc = K
    let mut i = 0i32
    while i < {n}i32 {{
        acc = apply(|x| (x {op} bias) + i, acc)
        i += 1i32
    }}
    println(acc)
}}
"""
                else:
                    body = f"""
@copy
struct Pair {{ x: i32, y: i32 }}
{once_decl}
fn step(p: Pair, d: i32) -> Pair {{
    Pair {{ x: (p.x {op} d), y: p.y + (if p.x % 2i32 == 0i32 {{ d }} else {{ -d }}) }}
}}
pub fn main() {{
    let mut p = Pair {{ x: K, y: {c}i32 }}
    let mut i = 0i32
    while i < {n}i32 {{
        p = step(p, {b}i32 + i)
        i += 1i32
    }}
    println(p.x)
    println(p.y)
}}
"""
                p = root / f"gen_{idx:03d}.slime"
                p.write_text(body)
                rr = subprocess.run([rust_slime(), "run", str(p)], capture_output=True, text=True, timeout=20)
                rv = subprocess.run([slimec(), "run", str(p)], capture_output=True, text=True, timeout=20)
                bp = root / f"gen_{idx:03d}_bin"
                bc = subprocess.run([slimec(), "build", str(p), "--rt", rt_path(), "-o", str(bp)],
                                    capture_output=True, text=True, timeout=25)
                self.assertEqual(bc.returncode, 0, f"gen_{idx:03d} C build failed: {bc.stderr}")
                rc = subprocess.run([str(bp)], capture_output=True, text=True, timeout=20)
                self.assertEqual((rr.returncode == 0), (rv.returncode == 0), f"gen_{idx:03d} rs vs vm")
                self.assertEqual((rr.returncode == 0), (rc.returncode == 0), f"gen_{idx:03d} rs vs c")
                if rr.returncode == 0:
                    self.assertEqual(rv.stdout, rr.stdout, f"gen_{idx:03d} vm stdout")
                    self.assertEqual(rc.stdout, rr.stdout, f"gen_{idx:03d} c stdout")
                if idx < 12 and not use_closure:
                    blp = root / f"gen_{idx:03d}_ll"
                    bl = subprocess.run([slimec(), "build", str(p), "--backend", "llvm", "-o", str(blp)],
                                        capture_output=True, text=True, timeout=25)
                    self.assertEqual(bl.returncode, 0, f"gen_{idx:03d} llvm build failed: {bl.stderr}")
                    rl = subprocess.run([str(blp)], capture_output=True, text=True, timeout=20)
                    self.assertEqual((rr.returncode == 0), (rl.returncode == 0), f"gen_{idx:03d} rs vs llvm")
                    if rr.returncode == 0:
                        self.assertEqual(rl.stdout, rr.stdout, f"gen_{idx:03d} llvm stdout")

    def test_z01_compiler_crate_samples(self):
        for rel in [
            "compiler/src/token.slime",
            "compiler/src/integer.slime",
            "bench/l03/compiler_ir.slime",
            "runtime/slime-rt-c/slime_safe_core.slime",
        ]:
            path = REPO_ROOT / rel
            if not path.exists():
                continue
            with self.subTest(sample=rel):
                r_sc = subprocess.run([slimec(), "check", str(path)], capture_output=True, text=True, timeout=25)
                r_rs = subprocess.run([rust_slime(), "check", str(path)], capture_output=True, text=True, timeout=25)
                self.assertEqual((r_sc.returncode == 0), (r_rs.returncode == 0),
                                 f"{rel}: rs={r_rs.returncode} sc={r_sc.returncode} {r_sc.stdout + r_sc.stderr}")


if __name__ == "__main__":
    unittest.main()
