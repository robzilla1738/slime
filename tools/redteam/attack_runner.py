#!/usr/bin/env python3
"""Red-team attack runner for Slime release candidates (C06).

Strictly attacks only Slime's own code on local loopback / temp directories
controlled by this host. Fails non-zero on any open high/critical finding,
missing regression test, crash, sanitizer failure, traversal, or signature bypass.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request

BLOCKING_SEVERITIES = {"high", "critical"}
REQUIRED_SURFACES = {"compiler", "packages", "recorder", "server"}


def check_scoreboard(repo: pathlib.Path, scoreboard_path: pathlib.Path) -> list[str]:
    errors: list[str] = []
    data = json.loads(scoreboard_path.read_text(encoding="utf-8"))
    surfaces = set(data.get("surfaces", []))
    missing_surfaces = REQUIRED_SURFACES - surfaces
    if missing_surfaces:
        errors.append(f"scoreboard missing required surfaces: {sorted(missing_surfaces)}")
    findings = data.get("findings")
    if not isinstance(findings, list) or not findings:
        errors.append("scoreboard has no findings")
        return errors
    seen_ids: set[str] = set()
    for f in findings:
        fid = f.get("id", "<missing>")
        if fid in seen_ids:
            errors.append(f"duplicate finding id: {fid}")
        seen_ids.add(fid)
        sev = str(f.get("severity", "")).lower()
        status = str(f.get("status", "")).lower()
        if sev in BLOCKING_SEVERITIES and status != "fixed":
            errors.append(f"open {sev} finding: {fid} ({f.get('title')})")
        test_rel = f.get("regression_test")
        if not test_rel or not (repo / test_rel).is_file():
            errors.append(f"finding {fid} missing regression test file: {test_rel}")
    return errors


def attack_compiler(slime: pathlib.Path, repo: pathlib.Path, work: pathlib.Path) -> dict:
    # 1. Deeply nested expressions & tokens must fail gracefully (no signal/panic).
    attacks = {
        "deep_parens.slime": "pub fn main() -> i32 { " + "(" * 512 + "1" + ")" * 512 + " }\n",
        "deep_blocks.slime": "pub fn main() -> i32 { " + "{ " * 256 + "0" + " }" * 256 + " }\n",
        "nul_byte.slime": "pub fn main() -> i32 { 0 }\x00\n",
        "huge_ident.slime": "pub fn " + ("a" * 8192) + "() -> i32 { 0 }\n",
    }
    cases = 0
    for name, body in attacks.items():
        p = work / name
        p.write_bytes(body.encode("latin-1"))
        proc = subprocess.run(
            [str(slime), "check", str(p)],
            capture_output=True,
            timeout=15,
            check=False,
        )
        if proc.returncode < 0:
            raise RuntimeError(f"compiler crashed with signal {-proc.returncode} on {name}")
        out = (proc.stdout + proc.stderr).decode("utf-8", errors="replace")
        if "panicked at" in out or "stack overflow" in out.lower():
            raise RuntimeError(f"compiler panicked on {name}: {out[:300]}")
        cases += 1

    # 2. Verify D05 Secret.declassify_* surfaces in `slime audit --trusted --json`.
    crypto_lib = repo / "std" / "crypto" / "src" / "lib.slime"
    proc = subprocess.run(
        [str(slime), "audit", str(crypto_lib), "--trusted", "--json"],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"slime audit --trusted failed on std/crypto: {proc.stderr}")
    audit = json.loads(proc.stdout)
    declass = audit.get("declassifications", [])
    if len(declass) < 3:
        raise RuntimeError(f"expected >= 3 declassification sites in std/crypto, got {declass}")
    cases += 1

    # 3. Verify `slime_cap_fs.c` enforces 16 MiB async buffer cap under SLIME_HAS_TASKS
    #    and `slime_cap_fs_exists` rejects NULL out pointer.
    fs_c = (repo / "runtime" / "slime-rt-io" / "slime_cap_fs.c").read_text(encoding="utf-8")
    if "SLIME_FS_BUF_MAX" not in fs_c or "if (!out) return" not in fs_c:
        raise RuntimeError("slime_cap_fs.c missing SLIME_FS_BUF_MAX or NULL out check")
    cc = shutil.which("clang") or shutil.which("cc")
    if cc:
        harness = work / "fs_cap_attack.c"
        harness.write_text(
            """
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "slime_io_v1.h"
int slime_task_run_blocking_current(int (*fn)(void *), void *ctx, void (*d)(void *), uint64_t dl, int *rc) {
    (void)fn; (void)ctx; (void)d; (void)dl; (void)rc;
    return -1;
}
void slime_io_free_names(char **names, size_t count) {
    (void)names; (void)count;
}
extern uint32_t slime_cap_fs_file_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n);
extern uint32_t slime_cap_fs_file_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n);
extern uint32_t slime_cap_fs_exists(const uint8_t *path, uint64_t len, uint32_t *out);
int main(void) {
    uint8_t dummy[1] = {0};
    uint64_t out_n = 0;
    assert(slime_cap_fs_file_read(1, dummy, (uint64_t)17u * 1024u * 1024u, &out_n) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    assert(slime_cap_fs_file_write(1, dummy, (uint64_t)17u * 1024u * 1024u, &out_n) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    assert(slime_cap_fs_file_read(1, dummy, UINT64_MAX, &out_n) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    assert(slime_cap_fs_exists((const uint8_t *)"a", 1, NULL) == SLIME_IO_ERR_INVALID_INPUT);
    puts("FS_CAP_HARDENED_OK");
    return 0;
}
""",
            encoding="utf-8",
        )
        out_bin = work / "fs_cap_attack"
        comp = subprocess.run(
            [
                cc, "-std=c11", "-O1", "-g", "-Wall", "-Wextra", "-Werror",
                "-fsanitize=address,undefined",
                "-DSLIME_HAS_TASKS",
                "-I", str(repo / "runtime" / "slime-rt-io"),
                "-I", str(repo / "runtime" / "slime-rt-c"),
                str(repo / "runtime" / "slime-rt-io" / "slime_cap_fs.c"),
                str(repo / "runtime" / "slime-rt-io" / "slime_io_v1.c"),
                str(harness),
                "-lpthread",
                "-o", str(out_bin),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if comp.returncode != 0:
            raise RuntimeError(f"fs_cap_attack compile failed: {comp.stderr}")
        run_h = subprocess.run([str(out_bin)], capture_output=True, text=True, check=False)
        if run_h.returncode != 0 or "FS_CAP_HARDENED_OK" not in run_h.stdout:
            raise RuntimeError(f"fs_cap_attack failed: {run_h.stdout} {run_h.stderr}")
        cases += 1

    return {"surface": "compiler", "cases": cases, "declassifications": len(declass), "status": "pass"}


def attack_packages(slime: pathlib.Path, repo: pathlib.Path, work: pathlib.Path) -> dict:
    # 1. Verify shipped advisory feed catches pre-0.1.0 compiler (0.0.10) as blocking.
    shipped = repo / "docs" / "security" / "advisories" / "index.json"
    p_fail = subprocess.run(
        [str(slime), "upgrade", "--advisories", str(shipped), "--check", "--json"],
        capture_output=True,
        text=True,
        check=False,
    )
    if p_fail.returncode != 1:
        # When Cargo.toml bumps to 0.1.0+, blocking becomes false and exit becomes 0.
        data = json.loads(p_fail.stdout)
        if data.get("compiler_version", "").startswith("0.0."):
            raise RuntimeError(f"expected exit 1 on 0.0.x compiler with shipped feed, got {p_fail.returncode}")

    # 2. Signed advisory round-trip, tamper rejection, wrong-key rejection, rollback rejection.
    key_pem = work / "adv_key.pem"
    signer = repo / "tools" / "redteam" / "sign_release.py"
    subprocess.run(
        ["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key_pem)],
        check=True,
        capture_output=True,
    )
    wrong_pem = work / "wrong_key.pem"
    subprocess.run(
        ["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(wrong_pem)],
        check=True,
        capture_output=True,
    )
    feed = work / "clean_feed.json"
    feed.write_text(
        json.dumps({"schema_version": 1, "seq": 5, "generated_at": "2026-12-30T00:00:00Z", "advisories": []}) + "\n",
        encoding="utf-8",
    )
    sig = work / "clean_feed.sig.json"
    subprocess.run(
        [sys.executable, "-B", str(signer), "sign-advisory", "--feed", str(feed), "--key", str(key_pem), "--out", str(sig)],
        check=True,
        capture_output=True,
    )
    pub_hex = json.loads(sig.read_text(encoding="utf-8"))["ed25519_pubkey"]
    wrong_sig = work / "wrong.sig.json"
    subprocess.run(
        [sys.executable, "-B", str(signer), "sign-advisory", "--feed", str(feed), "--key", str(wrong_pem), "--out", str(wrong_sig)],
        check=True,
        capture_output=True,
    )
    wrong_pub = json.loads(wrong_sig.read_text(encoding="utf-8"))["ed25519_pubkey"]

    ok = subprocess.run(
        [str(slime), "upgrade", "--advisories", str(feed), "--advisory-sig", str(sig),
         "--advisory-pubkey", pub_hex, "--min-seq", "5", "--check", "--json"],
        capture_output=True,
        text=True,
        check=False,
    )
    if ok.returncode != 0 or not json.loads(ok.stdout).get("signature_verified"):
        raise RuntimeError(f"signed advisory pass control failed: {ok.stdout} {ok.stderr}")

    # Wrong pubkey must fail.
    bad_pk = subprocess.run(
        [str(slime), "upgrade", "--advisories", str(feed), "--advisory-sig", str(sig),
         "--advisory-pubkey", wrong_pub, "--check"],
        capture_output=True,
        text=True,
        check=False,
    )
    if bad_pk.returncode == 0:
        raise RuntimeError("wrong advisory pubkey unexpectedly passed")

    # Rollback min-seq must fail.
    rollback = subprocess.run(
        [str(slime), "upgrade", "--advisories", str(feed), "--advisory-sig", str(sig),
         "--advisory-pubkey", pub_hex, "--min-seq", "6", "--check"],
        capture_output=True,
        text=True,
        check=False,
    )
    if rollback.returncode == 0:
        raise RuntimeError("advisory rollback unexpectedly passed")

    # Tampered feed bytes must fail.
    tampered = work / "tampered_feed.json"
    tampered.write_bytes(feed.read_bytes() + b" ")
    bad_tamper = subprocess.run(
        [str(slime), "upgrade", "--advisories", str(tampered), "--advisory-sig", str(sig),
         "--advisory-pubkey", pub_hex, "--check"],
        capture_output=True,
        text=True,
        check=False,
    )
    if bad_tamper.returncode == 0:
        raise RuntimeError("tampered advisory feed unexpectedly passed")

    # Deep JSON bomb passed to `slime upgrade --advisories` must fail cleanly (no stack overflow).
    bomb = work / "bomb.json"
    bomb.write_text('{"x":' + "[" * 2048 + "]" * 2048 + "}", encoding="utf-8")
    bad_bomb = subprocess.run(
        [str(slime), "upgrade", "--advisories", str(bomb), "--check"],
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    if bad_bomb.returncode <= 0:
        raise RuntimeError(f"JSON bomb crashed or succeeded: rc={bad_bomb.returncode}")

    return {"surface": "packages", "cases": 6, "status": "pass"}


def attack_recorder(slime: pathlib.Path, repo: pathlib.Path, work: pathlib.Path) -> dict:
    # Exercise malformed SLMRUN01 archives through `slime open` (bad magic, truncated,
    # bad checksum, portable=true with boundary_tainted, huge counts).
    cases = 0
    bad_inputs = {
        "empty.slimerun": b"",
        "bad_magic.slimerun": b"NOTSLMRN" + b"\x00" * 32,
        "truncated.slimerun": b"SLMRUN01\x01\x00",
        "bad_csum.slimerun": b"SLMRUN01" + b"\x00" * 120 + b"\xff" * 8,
    }
    for name, payload in bad_inputs.items():
        p = work / name
        p.write_bytes(payload)
        proc = subprocess.run(
            [str(slime), "open", str(p)],
            capture_output=True,
            timeout=15,
            check=False,
        )
        if proc.returncode <= 0:
            raise RuntimeError(f"recorder `slime open` crashed or accepted {name}: rc={proc.returncode}")
        cases += 1

    # Verify volatile scrub in slime_record.c compiled and tested cleanly.
    rec_c = (repo / "runtime" / "slime-rt-record" / "slime_record.c").read_text(encoding="utf-8")
    if "volatile uint8_t" not in rec_c:
        raise RuntimeError("slime_record.c missing volatile scrub")
    cc = shutil.which("clang") or shutil.which("cc")
    if cc:
        rbin = work / "test_slime_record"
        comp = subprocess.run(
            [
                cc, "-std=c11", "-O2", "-g", "-Wall", "-Wextra", "-Werror",
                "-fsanitize=address,undefined",
                "-I", str(repo / "runtime" / "slime-rt-record"),
                str(repo / "runtime" / "slime-rt-record" / "slime_record.c"),
                str(repo / "runtime" / "slime-rt-record" / "test_slime_record.c"),
                "-o", str(rbin),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if comp.returncode != 0:
            raise RuntimeError(f"test_slime_record compile failed: {comp.stderr}")
        run_r = subprocess.run([str(rbin)], capture_output=True, text=True, check=False)
        if run_r.returncode != 0:
            raise RuntimeError(f"test_slime_record failed: {run_r.stderr}")
        cases += 1

    return {"surface": "recorder", "cases": cases, "status": "pass"}


def raw_http(port: int, request: bytes) -> bytes:
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.settimeout(5)
        try:
            sock.sendall(request)
        except (ConnectionResetError, BrokenPipeError):
            return b""
        chunks = []
        while True:
            try:
                data = sock.recv(4096)
            except (socket.timeout, ConnectionResetError, BrokenPipeError):
                break
            if not data:
                break
            chunks.append(data)
        return b"".join(chunks)


def attack_server(slime: pathlib.Path, repo: pathlib.Path, work: pathlib.Path) -> dict:
    srv_dir = repo / "apps" / "package_registry"
    bin_dir = work / "reg_bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [str(slime), "build", str(srv_dir), "--backend", "native", "--release", "--no-strip", "-o", str(bin_dir)],
        check=True,
        capture_output=True,
    )
    reg_work = work / "reg_run"
    reg_work.mkdir(parents=True, exist_ok=True)
    subprocess.run(["tar", "-xzf", str(srv_dir / "fixture_registry.tar.gz"), "-C", str(reg_work)], check=True)
    db = reg_work / "tables.sqlite"
    env = dict(
        os.environ,
        SLIME_GRANT_DB=str(db),
        SLIME_GRANT_NET="loopback",
        SLIME_GRANT_FS_ROOT=str(reg_work),
        SLIME_GRANT_FS_RO="1",
    )
    proc = subprocess.Popen(
        [str(bin_dir / "package_registry"), "--db", str(db), "--registry", "registry", "--port", "0", "--timeout", "2"],
        cwd=str(reg_work),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        port_line = proc.stdout.readline().strip() if proc.stdout else ""
        if not port_line.isdigit():
            err = proc.stderr.read() if proc.stderr else ""
            raise RuntimeError(f"package_registry failed to start: {port_line!r} {err}")
        port = int(port_line)

        # Positive control + security header check.
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=5) as resp:
            assert resp.status == 200
            assert resp.headers.get("X-Content-Type-Options") == "nosniff"
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/index/math.json", timeout=5) as resp:
            assert resp.status == 200
            assert resp.headers.get("X-Content-Type-Options") == "nosniff"
            idx = json.loads(resp.read())
        digest = idx["versions"][0]["sha256"]
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/content/sha256/{digest}/src/lib.slime", timeout=5) as resp:
            assert resp.status == 200
            assert "immutable" in (resp.headers.get("Cache-Control") or "")

        # Traversal, encoding, control, and method-abuse attacks.
        bad_paths = [
            "/../../etc/passwd",
            "/%2e%2e/etc/passwd",
            "/index/%2E%2E/secret",
            "/index/math%2fjson",
            "/index/math%5cjson",
            "/index//math.json",
            "/index/./math.json",
            "/index/math.json?x=1",
        ]
        for bp in bad_paths:
            resp = raw_http(port, f"GET {bp} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".encode("ascii"))
            first = resp.split(b"\r\n", 1)[0]
            if b" 400 " not in first:
                raise RuntimeError(f"expected 400 for {bp}, got {first!r}")

        for method in ("POST", "DELETE", "TRACE", "PUT"):
            resp = raw_http(port, f"{method} /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".encode("ascii"))
            first = resp.split(b"\r\n", 1)[0]
            if b" 405 " not in first:
                raise RuntimeError(f"expected 405 for {method}, got {first!r}")

        # Oversized header DoS must not kill server.
        giant = b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: " + b"A" * 16384 + b"\r\n\r\n"
        _ = raw_http(port, giant)
        # Server must remain alive and responsive afterward.
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=5) as resp:
            assert resp.status == 200

        cases = 3 + len(bad_paths) + 4 + 1
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)

    return {"surface": "server", "cases": cases, "status": "pass"}


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True, type=pathlib.Path)
    parser.add_argument("--repo", default=pathlib.Path("."), type=pathlib.Path)
    parser.add_argument("--scoreboard", default=None, type=pathlib.Path)
    parser.add_argument("--json-out", default=None, type=pathlib.Path)
    args = parser.parse_args(argv)

    repo = args.repo.resolve()
    slime = args.slime.resolve()
    sb = (args.scoreboard or (repo / "tools" / "redteam" / "scoreboard.json")).resolve()

    sb_errors = check_scoreboard(repo, sb)
    if sb_errors:
        for err in sb_errors:
            print(f"SCOREBOARD FAIL: {err}", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="slime-redteam-") as td:
        work = pathlib.Path(td)
        results = [
            attack_compiler(slime, repo, work),
            attack_packages(slime, repo, work),
            attack_recorder(slime, repo, work),
            attack_server(slime, repo, work),
        ]

    report = {
        "schema_version": 1,
        "compiler_sha256": hashlib.sha256(slime.read_bytes()).hexdigest(),
        "scoreboard_ok": True,
        "results": results,
    }
    rendered = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
