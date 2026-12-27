"""Exercise two real Slime clients against isolated, offline package releases."""

import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import select
import subprocess
import tempfile
import tomllib
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[3]
BASE, PATCH, BREAK = "0.1.0", "0.1.1", "0.2.0"
LIB = "src/lib.slime"


class Client(NamedTuple):
    dependency: str
    application: str
    entry: str
    symbol: str
    replacement: str
    addition: str


DISPATCH = Client("dispatch_score", "dispatch/server", "dispatch.slime", "best", "choose_nearest",
                  "pub fn has_capacity(p: Point) -> bool { p.capacity > 0u32 && p.closed == 0u32 }")
IMPORTER = Client("order_policy", "slime_importer", "src/main.slime", "checked_add_total", "sum_checked",
                  "pub fn is_negative(row: Order) -> bool { row.cents < 0i64 }")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def cli(binary, cwd, *args, status=0):
    env = dict(os.environ, SLIME_CACHE_DIR=str(cwd / "cache"))
    proc = subprocess.run([binary, *args], cwd=cwd, env=env, capture_output=True,
                          text=True, timeout=120)
    if proc.returncode != status:
        raise RuntimeError(f"{args} exited {proc.returncode}, expected {status}\n"
                           f"{proc.stdout}\n{proc.stderr}")
    return proc.stdout.strip() or proc.stderr.strip()


def rename_symbol(case, source):
    result, count = re.subn(rf"\b{case.symbol}\b", case.replacement, source)
    assert count > 0, f"{case.symbol} no longer used"
    return result


def stage_release(case, path, version):
    original = ROOT / "packages" / case.dependency
    manifest = (original / "slime.toml").read_text()
    assert tomllib.loads(manifest)["package"]["version"] == BASE
    source = (original / LIB).read_text()
    if version == PATCH:
        source += f"\n{case.addition}\n"
    if version == BREAK:
        source = rename_symbol(case, source)
    (path / "src").mkdir(parents=True)
    (path / "slime.toml").write_text(manifest.replace(f'version = "{BASE}"', f'version = "{version}"'))
    (path / LIB).write_text(source)


def stage_client(case, path, version, migrate=False):
    original = ROOT / "apps" / case.application
    manifest = (original / "slime.toml").read_text()
    pinned, count = re.subn(rf'path = "[^"]*packages/{case.dependency}"',
                            f'vendor = "{version}"', manifest)
    assert count == 1
    source = (original / case.entry).read_text()
    (path / case.entry).parent.mkdir(parents=True)
    (path / "slime.toml").write_text(pinned)
    (path / case.entry).write_text(rename_symbol(case, source) if migrate else source)


def assert_refusal(binary, path, code, message, *, locked=True):
    flags = ["--locked"] if locked else []
    errors = json.loads(cli(binary, path, "check", ".", "--offline", "--json", *flags, status=1))
    return next(e for e in errors if e["code"] == code and message in e["message"])


def assert_upgrade(binary, case, path, old, candidate, *, repin, breaking):
    before = [digest(path / f) for f in ("slime.toml", "slime.lock", case.entry)]
    flags = ["--repin"] if repin else []
    result = json.loads(cli(binary, path, "upgrade-diff", old, candidate, "--consumer", ".",
                            "--json", *flags, status=3 if breaking else 0))
    assert [digest(path / f) for f in ("slime.toml", "slime.lock", case.entry)] == before
    assert result["name"] == case.dependency and result["breaking"] is breaking
    assert (result["from"], result["to"]) == (BASE, candidate.name)
    assert {c["target"] for c in result["consumers"]} == {"native", "web"}
    for target in result["consumers"]:
        changes = [c for c in result["changes"] if c["target"] == target["target"]]
        errors = target["errors"]
        if candidate.name == BREAK:
            assert any(c["item"] == case.symbol and c["breaking"] for c in changes)
            assert any("E0203" in e and case.symbol in e for e in errors), errors
        else:
            assert changes and not any(c["breaking"] for c in changes)
            if repin:
                assert not errors, errors
            else:
                assert any("E0213" in e for e in errors), errors


def exercise_dispatch(binary, root):
    db = root / "state.sqlite"
    env = dict(os.environ, SLIME_GRANT_DB=str(db), SLIME_GRANT_NET="loopback")
    with subprocess.Popen([binary, "--db", db, "--port", "0"], cwd=root, env=env,
                          stdout=subprocess.PIPE, text=True) as proc:
        try:
            if not select.select([proc.stdout], [], [], 30)[0]:
                raise TimeoutError("Dispatch did not announce a loopback port")
            port = int(proc.stdout.readline())
            command = {"id": 1, "point": 7, "version": 0, "x": 10, "y": 10, "radius": 1}
            for _ in range(2):
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
                try:
                    conn.request("POST", "/reserve", json.dumps(command, separators=(",", ":")),
                                 {"Content-Type": "text/plain"})
                    reply = conn.getresponse()
                    assert (reply.status, json.load(reply)) == (201, {"id": 1, "point": 7, "version": 1})
                finally:
                    conn.close()
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()


def build(binary, case, path, version, *, locked=False):
    flags = ["--backend", "native"] if case == DISPATCH else ["--lib", "--target", "web"]
    lock = path / "slime.lock"
    previous = lock.read_bytes() if locked else None
    if locked:
        flags.append("--locked")
    cli(binary, path, "build", ".", "--offline", "--release", "--out", "out", *flags)
    if locked:
        assert lock.read_bytes() == previous
    packages = tomllib.loads(lock.read_text())["package"]
    dependency = next(p for p in packages if p["name"] == case.dependency)
    assert dependency["version"] == version
    if version == BASE:
        upstream = ROOT / "apps" / case.application / "slime.lock"
        expected = tomllib.loads(upstream.read_text())["package"]
        assert dependency["sha256"] == next(p["sha256"] for p in expected if p["name"] == case.dependency)
    cli(binary, path, "check", ".", "--offline", "--locked")
    if case == DISPATCH:
        artifact = path / "out/dispatch"
        exercise_dispatch(artifact, path)
        if b"/slime_native_" in artifact.read_bytes():
            raise AssertionError("Release executable includes a private linker staging path")
    else:
        artifact = path / "out/slime_importer.wasm"
        tests = json.loads(cli(binary, path, "test", ".", "--offline", "--locked", "--fresh",
                               "--all", "--json", "--no-record"))
        assert tests["failed"] == 0 and tests["executed"] == tests["passed"] >= 4
    return {"lock": digest(lock), "package": dependency["sha256"], "artifact": digest(artifact)}


def verify(binary, case, root):
    old, patch, major = [root / "sources" / v for v in (BASE, PATCH, BREAK)]
    for release in (old, patch, major):
        stage_release(case, release, release.name)

    baseline = root / "baseline"
    stage_client(case, baseline, BASE)
    cli(binary, baseline, "vendor", old, "--into", ".")
    first = build(binary, case, baseline, BASE)
    assert_upgrade(binary, case, baseline, old, patch, repin=False, breaking=True)
    assert_upgrade(binary, case, baseline, old, patch, repin=True, breaking=False)
    assert_upgrade(binary, case, baseline, old, major, repin=True, breaking=True)
    lock = (baseline / "slime.lock").read_bytes()

    upgrade = root / "compatible"
    stage_client(case, upgrade, PATCH)
    cli(binary, upgrade, "vendor", patch, "--into", ".")
    (upgrade / "slime.lock").write_bytes(lock)
    assert_refusal(binary, upgrade, "E0221", f"`{case.dependency}` version mismatch")
    assert (upgrade / "slime.lock").read_bytes() == lock
    compatible = build(binary, case, upgrade, PATCH)
    assert compatible["package"] != first["package"]

    rejected = root / "incompatible"
    stage_client(case, rejected, BREAK)
    cli(binary, rejected, "vendor", major, "--into", ".")
    error = assert_refusal(binary, rejected, "E0203", case.symbol, locked=False)
    assert error["primary_span"]["file"].endswith(case.entry)
    migrated = root / "migrated"
    stage_client(case, migrated, BREAK, migrate=True)
    cli(binary, migrated, "vendor", major, "--into", ".")
    migration = build(binary, case, migrated, BREAK)

    archive = baseline / ".slime/vendor" / case.dependency / BASE
    # Model a withdrawn source using an isolated cache with only the newer
    # version installed. The lock must never drift to the available candidate.
    offline = root / "offline"
    stage_client(case, offline, BASE)
    (offline / "slime.lock").write_bytes(lock)
    cli(binary, offline, "vendor", patch, "--into", ".")
    assert_refusal(binary, offline, "E0202", case.dependency)
    assert (offline / "slime.lock").read_bytes() == lock
    cli(binary, offline, "vendor", archive, "--into", ".")
    recovered = build(binary, case, offline, BASE, locked=True)
    assert recovered == first, (first, recovered)

    clean = root / "regenerated"
    stage_client(case, clean, BASE)
    cli(binary, clean, "vendor", archive, "--into", ".")
    assert build(binary, case, clean, BASE) == first

    altered = offline / ".slime/vendor" / case.dependency / BASE / LIB
    changed = altered.read_bytes() + b"\n// divergent release\n"
    altered.write_bytes(changed)
    assert_refusal(binary, offline, "E0221", f"`{case.dependency}` content hash mismatch")
    failure = cli(binary, offline, "vendor", archive, "--into", ".", status=1)
    assert "cache contains different sources" in failure
    assert altered.read_bytes() == changed and (offline / "slime.lock").read_bytes() == lock
    assert digest(archive / LIB) == digest(old / LIB)
    return {"dependency": case.dependency, "client": case.application, "baseline": first,
            "compatible": compatible, "migration": migration, "break": error["message"],
            "pinConflict": "E0213", "lockConflict": "E0221", "missing": "E0202",
            "tampering": "E0221", "offlineRebuild": recovered, "regenerated": True}


def registry_yank(binary, case, root):
    # The credential is ephemeral. Only the public key and a signature over
    # the immutable package digest are placed in the temporary static index.
    registry = root / "registry"
    (registry / "index").mkdir(parents=True)
    name = case.dependency
    source = registry / name
    stage_release(case, source, BASE)
    upstream = ROOT / "apps" / case.application / "slime.lock"
    entries = tomllib.loads(upstream.read_text())["package"]
    sha = next(p["sha256"] for p in entries if p["name"] == name)
    message = root / "message"
    message.write_bytes(f"slime-pkg-sig-v1\n{name}\n{BASE}\n{sha}".encode())
    key = root / "test-only.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    # SubjectPublicKeyInfo for an Ed25519 key has the RFC 8410 prefix.
    assert public[:-32].hex() == "302a300506032b6570032100"
    pk = public[-32:].hex()
    signature = subprocess.check_output([
        "openssl", "pkeyutl", "-sign", "-inkey", key, "-rawin", "-in", message,
    ]).hex()
    index = registry / "index" / f"{name}.json"
    index.write_text(json.dumps({"name": name, "versions": [{
        "version": BASE, "path": name, "sha256": sha,
        "ed25519_pubkey": pk, "ed25519_sig": signature,
    }]}))
    index_hash = digest(index)
    spec = f"{name}@{BASE}"
    add = ["add", spec, "--registry", registry, "--pubkey", pk]
    original = root / "pinned"
    stage_client(case, original, BASE)
    cli(binary, original, *add)
    lock = (original / "slime.lock").read_bytes()
    manifest = (original / "slime.toml").read_bytes()
    assert signature.encode() in lock and pk.encode() in lock
    cli(binary, root, "yank", spec, "--registry", registry)
    assert digest(index) == index_hash
    cli(binary, original, "check", ".", "--locked", "--offline")
    fresh = root / "fresh"
    stage_client(case, fresh, BASE)
    rejection = cli(binary, fresh, *add, status=1)
    assert "yanked" in rejection and not (fresh / ".slime").exists(), rejection
    (fresh / "slime.toml").write_bytes(manifest)
    assert "slime.lock" in cli(binary, fresh, "restore", name, status=1)
    (fresh / "slime.lock").write_bytes(lock)
    cli(binary, fresh, "restore", name)
    cli(binary, fresh, "check", ".", "--locked", "--offline")
    assert (fresh / "slime.lock").read_bytes() == lock
    assert (fresh / "slime.toml").read_bytes() == manifest
    assert digest(fresh / ".slime/vendor" / name / BASE / LIB) == digest(source / LIB)
    return {"yanked": spec, "freshAddRejected": True, "signedRestore": True}


def main():
    if not __debug__:
        raise RuntimeError("Assertions are required")
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path, nargs="?", default=ROOT / "target/release/slime")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--registry-only", action="store_true")
    mode.add_argument("--foreign-only", action="store_true")
    args = parser.parse_args()
    binary = args.compiler.resolve(strict=True)
    compiler_hash = digest(binary)
    with tempfile.TemporaryDirectory(prefix="slime-offline-") as base:
        root = Path(base)
        print(json.dumps({"compiler": compiler_hash, "version": cli(binary, root, "--version")}), flush=True)
        if not args.registry_only:
            from foreign import verify_links
            hosts = verify_links(binary, root / "foreign", cli=cli, digest=digest,
                                 stage_release=stage_release, cases=(IMPORTER, DISPATCH), version=BASE)
            print(json.dumps(hosts, sort_keys=True), flush=True)
        for case in (() if args.foreign_only else (IMPORTER, DISPATCH)):
            path = root / case.dependency
            report = registry_yank(binary, case, path / "signed")
            if not args.registry_only:
                report.update(verify(binary, case, path))
            print(json.dumps(report, sort_keys=True), flush=True)
    assert digest(binary) == compiler_hash


if __name__ == "__main__":
    main()
