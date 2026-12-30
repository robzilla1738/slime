#!/usr/bin/env python3
"""Generate, sign, and verify Slime release manifests and advisory feeds with Ed25519.

Uses OpenSSL `pkeyutl -sign/-verify -rawin` (standard in OpenSSL 3.x and 4.x) so
zero third-party Python dependencies are required. Domain separators match the
Rust verifier (`crates/slime-pkg/src/ed25519.rs` and `advisory.rs`).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import subprocess
import sys
import tempfile

RELEASE_DOMAIN = "slime-release-sig-v1"
ADVISORY_DOMAIN = "slime-advisory-feed-v1"


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def run_openssl(args: list[str], data: bytes | None = None) -> bytes:
    proc = subprocess.run(
        ["openssl", *args],
        input=data,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        err = proc.stderr.decode("utf-8", errors="replace").strip()
        raise RuntimeError(f"openssl {' '.join(args)} failed: {err}")
    return proc.stdout


def extract_ed25519_raw_pubkey_hex(key_pem: pathlib.Path) -> str:
    der = run_openssl(["pkey", "-in", str(key_pem), "-pubout", "-outform", "DER"])
    # RFC 8410 SubjectPublicKeyInfo for Ed25519 is fixed 44 bytes: 12-byte prefix + 32-byte key.
    prefix = bytes.fromhex("302a300506032b6570032100")
    if len(der) != 44 or not der.startswith(prefix):
        raise RuntimeError("expected Ed25519 key (RFC 8410 SPKI DER)")
    return der[12:].hex()


def raw_pubkey_hex_to_spki_pem(pub_hex: str, out_path: pathlib.Path) -> None:
    if len(pub_hex) != 64:
        raise ValueError(f"expected 64 hex chars for Ed25519 public key, got {len(pub_hex)}")
    raw = bytes.fromhex(pub_hex)
    der = bytes.fromhex("302a300506032b6570032100") + raw
    import base64
    b64 = base64.b64encode(der).decode("ascii")
    pem = "-----BEGIN PUBLIC KEY-----\n" + b64 + "\n-----END PUBLIC KEY-----\n"
    out_path.write_text(pem, encoding="utf-8")


def build_manifest(tag: str, files: list[pathlib.Path]) -> dict:
    entries = []
    for p in sorted(files, key=lambda x: x.name):
        if not p.is_file():
            raise FileNotFoundError(f"missing manifest asset: {p}")
        entries.append({
            "name": p.name,
            "bytes": p.stat().st_size,
            "sha256": sha256_file(p),
        })
    return {
        "schema_version": 1,
        "tag": tag,
        "assets": entries,
    }


def sign_message(key_pem: pathlib.Path, message: bytes) -> str:
    with tempfile.TemporaryDirectory(prefix="slime-sign-") as td:
        msg_path = pathlib.Path(td) / "msg"
        sig_path = pathlib.Path(td) / "sig"
        msg_path.write_bytes(message)
        run_openssl([
            "pkeyutl", "-sign", "-inkey", str(key_pem),
            "-rawin", "-in", str(msg_path), "-out", str(sig_path),
        ])
        sig = sig_path.read_bytes()
        if len(sig) != 64:
            raise RuntimeError(f"unexpected Ed25519 signature length: {len(sig)}")
        return sig.hex()


def verify_message(pub_hex: str, message: bytes, sig_hex: str) -> None:
    if len(sig_hex) != 128:
        raise ValueError(f"expected 128 hex chars for Ed25519 signature, got {len(sig_hex)}")
    sig_bytes = bytes.fromhex(sig_hex)
    with tempfile.TemporaryDirectory(prefix="slime-verify-") as td:
        pub_path = pathlib.Path(td) / "pub.pem"
        msg_path = pathlib.Path(td) / "msg"
        sig_path = pathlib.Path(td) / "sig"
        raw_pubkey_hex_to_spki_pem(pub_hex, pub_path)
        msg_path.write_bytes(message)
        sig_path.write_bytes(sig_bytes)
        run_openssl([
            "pkeyutl", "-verify", "-pubin", "-inkey", str(pub_path),
            "-rawin", "-in", str(msg_path), "-sigfile", str(sig_path),
        ])


def verify_manifest_assets(manifest_path: pathlib.Path, manifest: dict) -> None:
    base = manifest_path.parent
    assets = manifest.get("assets")
    if not isinstance(assets, list):
        raise ValueError("manifest missing `assets` list")
    for asset in assets:
        name = asset["name"]
        if "/" in name or "\\" in name or name in ("", ".", ".."):
            raise ValueError(f"unsafe asset name in manifest: {name!r}")
        p = base / name
        if not p.is_file():
            raise FileNotFoundError(f"manifest asset missing: {p}")
        if p.stat().st_size != asset["bytes"]:
            raise ValueError(f"asset size mismatch for {name}")
        actual = sha256_file(p)
        if actual != asset["sha256"].lower():
            raise ValueError(f"asset SHA-256 mismatch for {name}: expected {asset['sha256']}, got {actual}")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_man = sub.add_parser("manifest")
    p_man.add_argument("--tag", required=True)
    p_man.add_argument("--out", required=True, type=pathlib.Path)
    p_man.add_argument("files", nargs="+", type=pathlib.Path)

    p_sign = sub.add_parser("sign")
    p_sign.add_argument("--tag", required=True)
    p_sign.add_argument("--manifest", required=True, type=pathlib.Path)
    p_sign.add_argument("--key", required=True, type=pathlib.Path)
    p_sign.add_argument("--out", required=True, type=pathlib.Path)

    p_ver = sub.add_parser("verify")
    p_ver.add_argument("--manifest", required=True, type=pathlib.Path)
    p_ver.add_argument("--sig", required=True, type=pathlib.Path)
    p_ver.add_argument("--pubkey", required=True)
    p_ver.add_argument("--skip-assets", action="store_true")

    p_sa = sub.add_parser("sign-advisory")
    p_sa.add_argument("--feed", required=True, type=pathlib.Path)
    p_sa.add_argument("--key", required=True, type=pathlib.Path)
    p_sa.add_argument("--out", required=True, type=pathlib.Path)

    p_va = sub.add_parser("verify-advisory")
    p_va.add_argument("--feed", required=True, type=pathlib.Path)
    p_va.add_argument("--sig", required=True, type=pathlib.Path)
    p_va.add_argument("--pubkey", required=True)

    args = parser.parse_args(argv)
    if args.cmd == "manifest":
        man = build_manifest(args.tag, args.files)
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(man, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        return 0
    if args.cmd == "sign":
        digest = sha256_file(args.manifest)
        msg = f"{RELEASE_DOMAIN}\n{args.tag}\n{digest}".encode("utf-8")
        pub_hex = extract_ed25519_raw_pubkey_hex(args.key)
        sig_hex = sign_message(args.key, msg)
        env = {
            "schema_version": 1,
            "domain": RELEASE_DOMAIN,
            "tag": args.tag,
            "manifest_sha256": digest,
            "ed25519_pubkey": pub_hex,
            "ed25519_sig": sig_hex,
        }
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(env, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        return 0
    if args.cmd == "verify":
        env = json.loads(args.sig.read_text(encoding="utf-8"))
        if env.get("schema_version") != 1 or env.get("domain") != RELEASE_DOMAIN:
            raise ValueError("invalid release signature envelope schema/domain")
        digest = sha256_file(args.manifest)
        if digest != env["manifest_sha256"].lower():
            raise ValueError(f"manifest SHA-256 mismatch: expected {env['manifest_sha256']}, got {digest}")
        if env["ed25519_pubkey"].lower() != args.pubkey.lower():
            raise ValueError("signature public key does not match pinned --pubkey")
        man = json.loads(args.manifest.read_text(encoding="utf-8"))
        if man.get("tag") != env.get("tag"):
            raise ValueError("manifest tag does not match signature tag")
        msg = f"{RELEASE_DOMAIN}\n{env['tag']}\n{digest}".encode("utf-8")
        verify_message(args.pubkey.lower(), msg, env["ed25519_sig"].lower())
        if not args.skip_assets:
            verify_manifest_assets(args.manifest, man)
        print(f"OK: verified {env['tag']} ({digest[:12]}...)")
        return 0
    if args.cmd == "sign-advisory":
        feed = json.loads(args.feed.read_text(encoding="utf-8"))
        seq = int(feed["seq"])
        digest = sha256_file(args.feed)
        msg = f"{ADVISORY_DOMAIN}\n{seq}\n{digest}".encode("utf-8")
        pub_hex = extract_ed25519_raw_pubkey_hex(args.key)
        sig_hex = sign_message(args.key, msg)
        env = {
            "schema_version": 1,
            "seq": seq,
            "feed_sha256": digest,
            "ed25519_pubkey": pub_hex,
            "ed25519_sig": sig_hex,
        }
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(env, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        return 0
    if args.cmd == "verify-advisory":
        env = json.loads(args.sig.read_text(encoding="utf-8"))
        feed = json.loads(args.feed.read_text(encoding="utf-8"))
        if env.get("schema_version") != 1:
            raise ValueError("invalid advisory signature schema_version")
        if int(env["seq"]) != int(feed["seq"]):
            raise ValueError("advisory sequence mismatch")
        digest = sha256_file(args.feed)
        if digest != env["feed_sha256"].lower():
            raise ValueError("advisory SHA-256 mismatch")
        if env["ed25519_pubkey"].lower() != args.pubkey.lower():
            raise ValueError("advisory public key mismatch")
        msg = f"{ADVISORY_DOMAIN}\n{int(env['seq'])}\n{digest}".encode("utf-8")
        verify_message(args.pubkey.lower(), msg, env["ed25519_sig"].lower())
        print(f"OK: verified advisory feed seq={env['seq']} ({digest[:12]}...)")
        return 0
    raise RuntimeError(f"unknown subcommand: {args.cmd}")


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
