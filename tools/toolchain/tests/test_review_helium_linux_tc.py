"""Independent adversarial review tests for Linux Clang companion and Landlock+seccomp sandbox."""
import hashlib
import os
import platform
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
STAGE = REPO / "tools/toolchain/stage.py"
COMPILER_RS = REPO / "tools/toolchain/compiler.rs"

ADVERSARIAL_PROBE = r"""
import ctypes
import errno
import os
import socket
import stat
import sys

ro_dir, rw_dir, secret_file, secret_dir, ro_file, mode = sys.argv[1:7]

FAILURES = []

def expect_errno(label, expected, fn):
    try:
        res = fn()
    except OSError as exc:
        if exc.errno not in expected:
            FAILURES.append(f"{label}: expected errno {expected}, got {exc.errno} ({exc})")
        return
    FAILURES.append(f"{label}: unexpectedly succeeded with {res!r}")

if mode == "fs":
    # Relative .. traversal out of --rw to secret file and --ro file write.
    rel_secret = os.path.join(rw_dir, "..", os.path.basename(secret_dir), os.path.basename(secret_file))
    expect_errno("dotdot_read_secret", {errno.EACCES}, lambda: open(rel_secret, "rb"))
    expect_errno("dotdot_write_secret", {errno.EACCES}, lambda: open(rel_secret, "wb"))
    expect_errno("write_ro_file", {errno.EACCES}, lambda: open(ro_file, "ab"))
    expect_errno("unlink_ro_file", {errno.EACCES}, lambda: os.unlink(ro_file))
    expect_errno("truncate_ro_file", {errno.EACCES, errno.EPERM}, lambda: os.truncate(ro_file, 0))
    expect_errno("truncate_secret_file", {errno.EACCES, errno.EPERM}, lambda: os.truncate(secret_file, 0))

    # Symlink inside --rw pointing outside must still fail open() with EACCES.
    sym_file = os.path.join(rw_dir, "sym_secret")
    os.symlink(secret_file, sym_file)
    expect_errno("symlink_read_secret", {errno.EACCES}, lambda: open(sym_file, "rb"))
    expect_errno("symlink_write_secret", {errno.EACCES}, lambda: open(sym_file, "wb"))
    sym_dir = os.path.join(rw_dir, "sym_dir")
    os.symlink(secret_dir, sym_dir)
    expect_errno("symlink_dir_read", {errno.EACCES}, lambda: open(os.path.join(sym_dir, os.path.basename(secret_file)), "rb"))

    # Hardlink and rename from outside or --ro into --rw must be denied.
    expect_errno("hardlink_secret", {errno.EACCES, errno.EXDEV}, lambda: os.link(secret_file, os.path.join(rw_dir, "hl_secret")))
    expect_errno("hardlink_ro", {errno.EACCES, errno.EXDEV}, lambda: os.link(ro_file, os.path.join(rw_dir, "hl_ro")))
    expect_errno("rename_secret", {errno.EACCES, errno.EXDEV}, lambda: os.rename(secret_file, os.path.join(rw_dir, "mv_secret")))
    expect_errno("rename_ro", {errno.EACCES, errno.EXDEV}, lambda: os.rename(ro_file, os.path.join(rw_dir, "mv_ro")))

    # Special file creation inside --rw must be denied.
    expect_errno("mkfifo_in_rw", {errno.EACCES}, lambda: os.mkfifo(os.path.join(rw_dir, "pipe")))
    expect_errno("mknod_char_in_rw", {errno.EACCES}, lambda: os.mknod(os.path.join(rw_dir, "chr"), stat.S_IFCHR | 0o600, os.makedev(1, 3)))
    expect_errno("mknod_block_in_rw", {errno.EACCES}, lambda: os.mknod(os.path.join(rw_dir, "blk"), stat.S_IFBLK | 0o600, os.makedev(1, 0)))
    expect_errno("mknod_fifo_in_rw", {errno.EACCES}, lambda: os.mknod(os.path.join(rw_dir, "mfifo"), stat.S_IFIFO | 0o600))

    # Normal --rw regular file write/read still works.
    ok_path = os.path.join(rw_dir, "allowed.txt")
    with open(ok_path, "w", encoding="utf-8") as fh:
        fh.write("ok")
    assert open(ok_path, "r", encoding="utf-8").read() == "ok"

elif mode == "seccomp":
    for name, fam, typ in [
        ("inet_stream", socket.AF_INET, socket.SOCK_STREAM),
        ("inet_dgram", socket.AF_INET, socket.SOCK_DGRAM),
        ("inet_raw", socket.AF_INET, socket.SOCK_RAW),
        ("inet6_stream", socket.AF_INET6, socket.SOCK_STREAM),
        ("inet6_dgram", socket.AF_INET6, socket.SOCK_DGRAM),
        ("unix_stream", socket.AF_UNIX, socket.SOCK_STREAM),
    ]:
        expect_errno(f"socket_{name}", {errno.EPERM}, lambda f=fam, t=typ: socket.socket(f, t))

    expect_errno("socketpair", {errno.EPERM}, lambda: socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM))

    libc = ctypes.CDLL(None, use_errno=True)
    def raw_sys(nr, *args):
        ctypes.set_errno(0)
        rc = libc.syscall(nr, *args)
        err = ctypes.get_errno()
        if rc != -1:
            raise AssertionError(f"syscall {nr} succeeded: rc={rc}")
        return err

    if os.uname().machine == "x86_64":
        for label, nr, args in [
            ("ptrace", 101, (0, 0, 0, 0)),
            ("io_uring_setup", 425, (8, 0)),
            ("x32_socket", 41 | 0x40000000, (2, 1, 0)),
            ("x32_io_uring", 425 | 0x40000000, (8, 0)),
        ]:
            err = raw_sys(nr, *args)
            if err != errno.EPERM:
                raise AssertionError(f"{label}: expected EPERM, got {err}")

elif mode == "inherited_sock":
    fd = int(ro_file)
    sock = socket.fromfd(fd, socket.AF_INET, socket.SOCK_DGRAM)
    try:
        expect_errno("inherited_sendto", {errno.EPERM}, lambda: sock.sendto(b"x", ("127.0.0.1", 9)))
        expect_errno("inherited_bind", {errno.EPERM}, lambda: sock.bind(("127.0.0.1", 0)))
        expect_errno("inherited_connect", {errno.EPERM}, lambda: sock.connect(("127.0.0.1", 9)))
    finally:
        sock.close()

if FAILURES:
    for item in FAILURES:
        print(item, file=sys.stderr)
    sys.exit(1)
"""

LD_TEST_RS = r"""
mod compiler;
use std::env;
use std::path::Path;
fn main() {
    let _ = compiler::command;
    let root = Path::new(env::args().nth(1).expect("root").as_str()).to_path_buf();
    env::set_var("LD_LIBRARY_PATH", "/custom/keep/lib:/other/lib");
    let cmd = compiler::bundled_command(&root, "clang").expect("cmd");
    let ld = cmd.get_envs().find(|(k, _)| *k == "LD_LIBRARY_PATH").and_then(|(_, v)| v).expect("env").to_string_lossy().into_owned();
    let expected = format!("{}:/custom/keep/lib:/other/lib", root.join("lib").display());
    assert_eq!(ld, expected, "unexpected LD_LIBRARY_PATH: {ld}");
    env::remove_var("LD_LIBRARY_PATH");
    let cmd2 = compiler::bundled_command(&root, "clang").expect("cmd2");
    let ld2 = cmd2.get_envs().find(|(k, _)| *k == "LD_LIBRARY_PATH").and_then(|(_, v)| v).expect("env2").to_string_lossy().into_owned();
    assert_eq!(ld2, root.join("lib").display().to_string(), "unexpected empty LD_LIBRARY_PATH: {ld2}");
    env::set_var("SLIME_CLANG_ROOT", &root);
    assert!(compiler::bundled_root().expect("bundled_root").is_some());
    println!("LD_PRESERVE_OK");
}
"""


@unittest.skipUnless(platform.system() == "Linux", "Linux-only companion and Landlock+seccomp review")
class HeliumLinuxToolchainReview(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory(prefix="slime rev p07 ")
        cls.work = Path(cls._tmp.name)
        cls.prefix = cls.work / "install with spaces"
        subprocess.run([sys.executable, str(STAGE), str(cls.prefix)], check=True)
        cls.root = cls.prefix / "libexec/slime/llvm"
        cls.sandbox = cls.prefix / "bin/slime-bindgen-sandbox"
        cls.link1 = cls.work / "link dir" / "slime-cc-1"
        cls.link2 = cls.work / "link dir" / "slime-cc-2"
        cls.link1.parent.mkdir()
        cls.link2.symlink_to(cls.prefix / "bin/slime-cc")
        cls.link1.symlink_to(cls.link2)

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    def test_sandbox_fs_seccomp_and_inherited_socket_escapes(self):
        ro_dir = self.work / "ro dir"
        rw_dir = self.work / "rw dir"
        secret_dir = self.work / "secret dir"
        for d in (ro_dir, rw_dir, secret_dir):
            d.mkdir()
        ro_file = ro_dir / "header.h"
        ro_file.write_text("int ok(void);\n")
        secret_file = secret_dir / "secret.txt"
        secret_file.write_text("TOPSECRET\n")
        probe = ro_dir / "probe.py"
        probe.write_text(ADVERSARIAL_PROBE)

        base_ro = [sys.executable, "/usr", "/lib", "/lib64", str(ro_dir)]
        args = []
        for p in base_ro:
            if Path(p).exists():
                args += ["--ro", p]
        args += ["--rw", str(rw_dir), "--", sys.executable, str(probe)]

        errors = []
        for mode in ("fs", "seccomp"):
            res = subprocess.run(
                [str(self.sandbox), *args, str(ro_dir), str(rw_dir), str(secret_file), str(secret_dir), str(ro_file), mode],
                capture_output=True, text=True,
            )
            if res.returncode != 0:
                errors.append(f"{mode} failed:\n{res.stdout}\n{res.stderr}")

        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as inherited:
            res = subprocess.run(
                [str(self.sandbox), *args, str(ro_dir), str(rw_dir), str(secret_file), str(secret_dir), str(inherited.fileno()), "inherited_sock"],
                capture_output=True, text=True, pass_fds=(inherited.fileno(),),
            )
            if res.returncode != 0:
                errors.append(f"inherited_sock failed:\n{res.stdout}\n{res.stderr}")

        if errors:
            self.fail("\n".join(errors))

        # Verify secret file and --ro file remained intact.
        self.assertEqual(secret_file.read_text(), "TOPSECRET\n")
        self.assertEqual(ro_file.read_text(), "int ok(void);\n")

    def test_sandbox_cli_edges_many_rules_and_exit_propagation(self):
        # Invalid invocations fail closed with exit 2 or 126.
        for bad_args, want in [
            ([], 2),
            (["--"], 2),
            (["--ro", "/usr"], 2),
            (["--ro", "", "--", "/bin/true"], 2),
            (["--rw", "", "--", "/bin/true"], 2),
            (["--ro"], 2),
            (["--bogus", "/usr", "--", "/bin/true"], 2),
            (["--ro", "/usr", "--", ""], 2),
            (["--ro", str(self.work / "does-not-exist"), "--", "/bin/true"], 126),
        ]:
            res = subprocess.run([str(self.sandbox), *bad_args], capture_output=True, text=True)
            self.assertEqual(res.returncode, want, f"args={bad_args}: got {res.returncode} {res.stderr}")

        # Zero rules fails closed (cannot even open dynamic loader/program).
        res = subprocess.run([str(self.sandbox), "--", "/bin/true"], capture_output=True, text=True)
        self.assertNotEqual(res.returncode, 0)

        # -- stops option parsing; 40 --ro rules exercise realloc growth (16 -> 32 -> 64).
        many = []
        extra = self.work / "many_ro"
        extra.mkdir()
        for i in range(40):
            d = extra / f"r{i}"
            d.mkdir()
            many += ["--ro", str(d)]
        sys_ro = [p for p in ("/bin", "/usr", "/lib", "/lib64") if Path(p).exists()]
        ro_flags = [x for p in sys_ro for x in ("--ro", p)]
        res = subprocess.run([str(self.sandbox), *ro_flags, *many, "--", "/bin/echo", "--rw", "--"], capture_output=True, text=True)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout, "--rw --\n")

        # Child exit code propagates verbatim.
        res = subprocess.run([str(self.sandbox), *ro_flags, "--", "/bin/sh", "-c", "exit 42"], capture_output=True, text=True)
        self.assertEqual(res.returncode, 42, res.stderr)

    def test_relocated_spaces_symlink_chain_manifest_and_ld_library_path(self):
        # Verify every SHA-256 entry in slime-clang-v1.
        inv = (self.root / "slime-clang-v1").read_text().splitlines()
        self.assertGreater(len(inv), 50)
        for line in inv:
            digest, rel = line.split("  ", 1)
            actual = hashlib.sha256((self.root / rel).read_bytes()).hexdigest()
            self.assertEqual(actual, digest, f"hash mismatch for {rel}")

        # Mixed C + C++20 via 2-hop symlink inside path with spaces and empty env.
        src = self.work / "src with spaces"
        src.mkdir()
        (src / "add.c").write_text("int add_one(int x) { return x + 1; }\n")
        (src / "main.cpp").write_text(
            "#include <span>\nextern \"C\" int add_one(int);\n"
            "int main() { int a[2] = {10, 31}; std::span<int> s(a); return add_one(s[0] + s[1]) == 42 ? 0 : 1; }\n"
        )
        env = {"PATH": "", "LD_LIBRARY_PATH": "", "TMPDIR": str(src)}
        subprocess.run([str(self.link1), "clang", "-c", str(src / "add.c"), "-o", str(src / "add.o")], env=env, check=True)
        subprocess.run([str(self.link1), "clang++", "-std=c++20", str(src / "main.cpp"), str(src / "add.o"), "-o", str(src / "app")], env=env, check=True)
        subprocess.run([str(src / "app")], env=env, check=True)

        # Verify compiler.rs prepends <root>/lib while preserving existing LD_LIBRARY_PATH.
        harness = self.work / "ld_check"
        harness.mkdir()
        shutil.copyfile(COMPILER_RS, harness / "compiler.rs")
        (harness / "main.rs").write_text(LD_TEST_RS)
        subprocess.run(["rustc", "--edition=2021", "-D", "warnings", str(harness / "main.rs"), "-o", str(harness / "check")], check=True)
        out = subprocess.run([str(harness / "check"), str(self.root)], capture_output=True, text=True, check=True)
        self.assertEqual(out.stdout.strip(), "LD_PRESERVE_OK")

        # Verify bundled_root rejects missing libLTO.so*.
        broken = self.work / "broken_root"
        shutil.copytree(self.root, broken)
        for p in (broken / "lib").glob("libLTO.so*"):
            p.unlink()
        bad_env = os.environ.copy()
        bad_env["SLIME_CLANG_ROOT"] = str(broken)
        bad = subprocess.run([str(harness / "check"), str(broken)], env=bad_env, capture_output=True, text=True)
        self.assertNotEqual(bad.returncode, 0, "expected bundled_root failure without libLTO")


if __name__ == "__main__":
    unittest.main()
