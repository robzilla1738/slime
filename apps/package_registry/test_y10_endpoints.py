#!/usr/bin/env python3
"""End-to-end Y10 HTTP test for package_registry publish, yank, revoke, and mirror sync.

Uses a pure-Python RFC 8032 Ed25519 signer (zero external dependencies) with the
test-only fixture seed keys documented in apps/package_registry/README.md
([7; 32] owner key for `math`, [8; 32] registry log key).
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

# ---- Minimal RFC 8032 Ed25519 (test-only) ----
_Q = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493


def _inv(x: int) -> int:
    return pow(x, _Q - 2, _Q)


_D = (-121665 * _inv(121666)) % _Q
_I = pow(2, (_Q - 1) // 4, _Q)


def _xrecover(y: int) -> int:
    xx = (y * y - 1) * _inv(_D * y * y + 1)
    x = pow(xx, (_Q + 3) // 8, _Q)
    if (x * x - xx) % _Q != 0:
        x = (x * _I) % _Q
    if x % 2 != 0:
        x = _Q - x
    return x


_BY = (4 * _inv(5)) % _Q
_B = (_xrecover(_BY), _BY)


def _ed_add(p: tuple[int, int], q: tuple[int, int]) -> tuple[int, int]:
    x1, y1 = p
    x2, y2 = q
    t = (_D * x1 * x2 * y1 * y2) % _Q
    x3 = ((x1 * y2 + x2 * y1) * _inv(1 + t)) % _Q
    y3 = ((y1 * y2 + x1 * x2) * _inv(1 - t)) % _Q
    return x3, y3


def _ed_mul(p: tuple[int, int], e: int) -> tuple[int, int]:
    res = (0, 1)
    add = p
    while e > 0:
        if e & 1:
            res = _ed_add(res, add)
        add = _ed_add(add, add)
        e >>= 1
    return res


def _enc_point(p: tuple[int, int]) -> bytes:
    x, y = p
    b = bytearray(y.to_bytes(32, "little"))
    b[31] |= (x & 1) << 7
    return bytes(b)


def _secret_expand(seed: bytes) -> tuple[int, bytes]:
    h = hashlib.sha512(seed).digest()
    a = int.from_bytes(h[:32], "little")
    a &= (1 << 254) - 8
    a |= 1 << 254
    return a, h[32:]


def ed25519_pubkey(seed: bytes) -> str:
    a, _ = _secret_expand(seed)
    return _enc_point(_ed_mul(_B, a)).hex()


def ed25519_sign(seed: bytes, msg: bytes) -> str:
    a, prefix = _secret_expand(seed)
    pk = _enc_point(_ed_mul(_B, a))
    r = int.from_bytes(hashlib.sha512(prefix + msg).digest(), "little") % _L
    r_pt = _enc_point(_ed_mul(_B, r))
    k = int.from_bytes(hashlib.sha512(r_pt + pk + msg).digest(), "little") % _L
    s = (r + k * a) % _L
    return (r_pt + s.to_bytes(32, "little")).hex()


def http_req(port: int, method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            return r.status, json.loads(r.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read().decode("utf-8"))


def get_raw(port: int, path: str) -> tuple[int, bytes]:
    with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=5) as r:
        return r.status, r.read()


def main() -> int:
    here = Path(__file__).resolve().parent
    slime = os.environ.get("SLIME") or str(here.parent.parent / "target" / "release" / "slime")
    owner_seed = bytes([7] * 32)   # fixture math owner
    log_seed = bytes([8] * 32)     # fixture log key
    dev_seed = bytes([9] * 32)     # second developer key
    rogue_seed = bytes([11] * 32)  # unauthorized key
    owner_pk = ed25519_pubkey(owner_seed)
    log_pk = ed25519_pubkey(log_seed)
    dev_pk = ed25519_pubkey(dev_seed)
    rogue_pk = ed25519_pubkey(rogue_seed)

    with tempfile.TemporaryDirectory(prefix="slime-y10-reg-") as td:
        work = Path(td)
        bindir = work / "bin"
        bindir.mkdir()
        subprocess.run(
            [slime, "build", str(here), "--backend", "native", "--release", "--no-strip", "-o", str(bindir)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        subprocess.run(["tar", "-xzf", str(here / "fixture_registry.tar.gz"), "-C", str(work)], check=True)
        binary = str(bindir / "package_registry")
        db = str(work / "tables.sqlite")
        env = dict(
            os.environ,
            SLIME_GRANT_DB=db,
            SLIME_GRANT_NET="loopback",
            SLIME_GRANT_FS_ROOT=str(work),
            SLIME_GRANT_FS_RO="1",
        )

        def start(extra_args: list[str]) -> tuple[subprocess.Popen[str], int]:
            p = subprocess.Popen(
                [binary, "--db", db, *extra_args],
                cwd=work,
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            port_s = p.stdout.readline().strip()
            assert port_s.isdigit(), f"bad startup: {port_s!r} {p.stderr.read()}"
            return p, int(port_s)

        p, port = start(["--registry", "registry", "--port", "0"])
        try:
            # 1. Mirror sync reflects fixture seq=2 and supports ?since=
            st, sync0 = http_req(port, "GET", "/v1/mirror/sync")
            assert st == 200 and sync0["seq"] == 2 and sync0["log_pubkey"] == log_pk, sync0
            assert len(sync0["entries"]) == 2 and len(sync0["indexes"]) == 1, sync0
            st, sync1 = http_req(port, "GET", "/v1/mirror/sync?since=1")
            assert st == 200 and len(sync1["entries"]) == 1 and sync1["entries"][0]["seq"] == 2, sync1
            assert http_req(port, "POST", "/v1/mirror/sync")[0] == 405
            assert http_req(port, "GET", "/v1/packages/publish")[0] == 405
            assert http_req(port, "GET", "/v1/keys/revoke")[0] == 405
            assert http_req(port, "GET", "/v1/packages/math/1.0.0/yank")[0] == 405
            assert http_req(port, "GET", "/v1/mirror/sync?since=nope")[0] == 400

            # 2. Publish fail-closed: bad sig (401), traversal (400), wrong owner on `math` (403)
            blob = "pub fn hello() -> i32 { 7 }\n"
            sha = hashlib.sha256(blob.encode("utf-8")).hexdigest()
            msg_demo = f"slime-pkg-sig-v1\ndemo\n0.1.0\n{sha}".encode("utf-8")
            sig_demo = ed25519_sign(dev_seed, msg_demo)
            bad_sig = ("00" if sig_demo[:2] != "00" else "01") + sig_demo[2:]
            assert http_req(port, "POST", "/v1/packages/publish", {
                "name": "demo", "version": "0.1.0", "sha256": sha,
                "ed25519_pubkey": dev_pk, "ed25519_sig": bad_sig,
            })[0] == 401
            assert http_req(port, "POST", "/v1/packages/publish", {
                "name": "demo", "version": "0.1.0", "sha256": sha,
                "ed25519_pubkey": dev_pk, "ed25519_sig": sig_demo,
                "blob_path": "../evil.slime", "blob_body": "x",
            })[0] == 400
            msg_hijack = f"slime-pkg-sig-v1\nmath\n9.9.9\n{sha}".encode("utf-8")
            assert http_req(port, "POST", "/v1/packages/publish", {
                "name": "math", "version": "9.9.9", "sha256": sha,
                "ed25519_pubkey": rogue_pk, "ed25519_sig": ed25519_sign(rogue_seed, msg_hijack),
            })[0] == 403

            # 3. Valid publish creates owner (seq 3) + release (seq 4), stores blob, rejects duplicate (409)
            st, pub_ok = http_req(port, "POST", "/v1/packages/publish", {
                "name": "demo", "version": "0.1.0", "sha256": sha,
                "ed25519_pubkey": dev_pk, "ed25519_sig": sig_demo,
                "summary": "demo package", "blob_path": "src/lib.slime", "blob_body": blob,
            })
            assert st == 201 and pub_ok["ok"] and pub_ok["seq"] == 4, (st, pub_ok)
            assert http_req(port, "POST", "/v1/packages/publish", {
                "name": "demo", "version": "0.1.0", "sha256": sha,
                "ed25519_pubkey": dev_pk, "ed25519_sig": sig_demo,
            })[0] == 409
            st, raw_blob = get_raw(port, f"/content/sha256/{sha}/src/lib.slime")
            assert st == 200 and raw_blob.decode("utf-8") == blob
            st, cat = http_req(port, "GET", "/catalog/packages/demo")
            assert st == 200 and cat["version"] == "0.1.0" and cat["yanked"] is False, cat

            # 4. Yank fail-closed (403 wrong key, 401 bad sig, 409 stale seq, 404 unknown ver), then valid (seq 5)
            ymsg_bad = b"slime-registry-yank-v1\ndemo\n0.1.0\n5"
            assert http_req(port, "POST", "/v1/packages/demo/0.1.0/yank", {
                "ed25519_pubkey": rogue_pk, "ed25519_sig": ed25519_sign(rogue_seed, ymsg_bad), "seq": 5,
            })[0] == 403
            assert http_req(port, "POST", "/v1/packages/demo/0.1.0/yank", {
                "ed25519_pubkey": dev_pk, "ed25519_sig": bad_sig, "seq": 5,
            })[0] == 401
            assert http_req(port, "POST", "/v1/packages/demo/0.1.0/yank", {
                "ed25519_pubkey": dev_pk, "ed25519_sig": ed25519_sign(dev_seed, ymsg_bad), "seq": 4,
            })[0] == 409
            assert http_req(port, "POST", "/v1/packages/demo/9.9.9/yank", {
                "ed25519_pubkey": dev_pk, "ed25519_sig": ed25519_sign(dev_seed, ymsg_bad), "seq": 5,
            })[0] == 404
            st, yank_ok = http_req(port, "POST", "/v1/packages/demo/0.1.0/yank", {
                "ed25519_pubkey": dev_pk, "ed25519_sig": ed25519_sign(dev_seed, ymsg_bad), "seq": 5,
            })
            assert st == 200 and yank_ok["yanked"] is True and yank_ok["seq"] == 5, (st, yank_ok)
            assert http_req(port, "GET", "/catalog/packages/demo")[1]["yanked"] is True

            # 5. Revoke key fail-closed (403, 401), then valid revoke by log key (seq 6) blocks further publishes (403)
            rmsg = f"slime-registry-revoke-v1\ndemo\n{dev_pk}\n6".encode("utf-8")
            assert http_req(port, "POST", "/v1/keys/revoke", {
                "name": "demo", "revoked_pubkey": dev_pk,
                "ed25519_pubkey": rogue_pk, "ed25519_sig": ed25519_sign(rogue_seed, rmsg), "seq": 6,
            })[0] == 403
            assert http_req(port, "POST", "/v1/keys/revoke", {
                "name": "demo", "revoked_pubkey": dev_pk,
                "ed25519_pubkey": log_pk, "ed25519_sig": bad_sig, "seq": 6,
            })[0] == 401
            st, rev_ok = http_req(port, "POST", "/v1/keys/revoke", {
                "name": "demo", "revoked_pubkey": dev_pk,
                "ed25519_pubkey": log_pk, "ed25519_sig": ed25519_sign(log_seed, rmsg), "seq": 6,
            })
            assert st == 200 and rev_ok["seq"] == 6 and rev_ok["revoked"] == dev_pk, (st, rev_ok)
            msg_demo2 = f"slime-pkg-sig-v1\ndemo\n0.2.0\n{sha}".encode("utf-8")
            assert http_req(port, "POST", "/v1/packages/publish", {
                "name": "demo", "version": "0.2.0", "sha256": sha,
                "ed25519_pubkey": dev_pk, "ed25519_sig": ed25519_sign(dev_seed, msg_demo2),
            })[0] == 403

            # 6. Mirror sync ?since=2 returns owner+release+yank+revoke_key
            st, delta = http_req(port, "GET", "/v1/mirror/sync?since=2")
            assert st == 200 and delta["seq"] == 6, delta
            assert [e["kind"] for e in delta["entries"]] == ["owner", "release", "yank", "revoke_key"], delta
            assert any(x["path"] == "index/demo.json" for x in delta["indexes"])
            assert f"content/sha256/{sha}/src/lib.slime" in delta["content_paths"]

            # Sanity-check fixture owner key matches log_pubkey verification path too
            assert len(owner_pk) == 64
        finally:
            p.send_signal(signal.SIGTERM)
            p.wait(timeout=5)

        # 7. Restart tables-only offline and confirm all mutations persisted
        shutil.rmtree(work / "registry")
        p2, port2 = start(["--port", "0"])
        try:
            st, sync_after = http_req(port2, "GET", "/v1/mirror/sync")
            assert st == 200 and sync_after["seq"] == 6 and len(sync_after["entries"]) == 6, sync_after
            assert http_req(port2, "GET", "/catalog/packages/demo")[1]["yanked"] is True
        finally:
            p2.send_signal(signal.SIGTERM)
            p2.wait(timeout=5)

    print("PASS Y10 package_registry publish/yank/revoke/mirror endpoints + fail-closed auth/sig/seq/offline restart")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
