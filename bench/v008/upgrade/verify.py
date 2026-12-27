"""Exercise trusted older installations and replay their recordings after a clean upgrade."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[3]
CASES = ROOT / "bench/v008/cases"
sys.path.insert(0, str(CASES))
import native_matrix
import shop
import w5

SHOP = Path(__file__).with_name("shop-v007.slimerun").resolve()


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def run(*argv, code=0, **kwargs):
    result = subprocess.run(argv, capture_output=True, text=True, timeout=90, **kwargs)
    if result.returncode != code:
        raise RuntimeError(f"{argv} returned {result.returncode}, expected {code}\n{result.stdout}\n{result.stderr}")
    return result


def install(source, version, work):
    prefix = work / version
    actual = None
    if source.is_dir():
        # A previous install may include a bin-links directory pointing at a live prefix.
        for name in ("bin", "share"):
            shutil.copytree(source / name, prefix / name)
        for name in ("LICENSE", "SHA256SUMS"):
            shutil.copy2(source / name, prefix)
    else:
        actual = digest(source)
        assert source.with_name(source.name + ".sha256").read_text().split() == [actual, source.name]
        env = dict(os.environ, SLIME_VERSION=version, SLIME_DOWNLOAD_BASE=source.parent.as_uri(),
                   SLIME_INSTALL_DIR=str(prefix), SLIME_BIN_DIR=str(work / f"links-{version}"))
        output = run("sh", ROOT / "tools/dist/install.sh", env=env)
        assert source.as_uri() in output.stdout, output
        assert (work / f"links-{version}/slime").resolve() == prefix / "bin/slime"
    run("shasum", "-a", "256", "--check", "--quiet", "SHA256SUMS", cwd=prefix)
    cli = prefix / "bin/slime"
    assert run(cli, "--version").stdout.strip() == "slime " + version
    print(json.dumps(dict(version=version, archive=actual,
                          installed_sha256=digest(cli), manifest_sha256=digest(prefix / "SHA256SUMS"))))
    return cli


def legacy(old, work):
    tape = work / "debit.slimerun"
    for name, body in (("bad", "stock - qty"), ("decoy", "999u32"),
                       ("fixed", "if qty > stock { stock } else { stock - qty }")):
        (work / f"{name}.slime").write_text(f"pub fn debit(stock: u32, qty: u32) -> u32 {{ {body} }}\n")
    run(old, "run", "bad.slime", "--fn", "debit", "--arg", "u32:2", "--arg", "u32:5",
        "--save-run", tape, code=1)
    assert tape.read_bytes().startswith(b"SLMRUN01")
    return tape


def package_upgrade(compilers, work):
    client = work / "client"
    client.mkdir()
    (client / "slime.toml").write_text(
        '[package]\nname = "client"\nversion = "1.0.0"\n'
        '[[bin]]\nname = "client"\npath = "main.slime"\n'
    )
    (client / "main.slime").write_text("pub fn main() -> i32 { 42 }\n")
    lock = client / "slime.lock"
    packages = []
    for version, cli in compilers.items():
        if lock.exists():
            original = digest(lock)
            error = run(cli, "check", client, "--offline", "--locked", code=1)
            assert "E0221" in error.stderr and "toolchain mismatch" in error.stderr, error
            assert digest(lock) == original
        out = work / f"build-{version}"
        run(cli, "build", client, "--offline", "--out", out)
        assert run(out / "client").stdout.strip() == "42"
        pin = tomllib.loads(lock.read_text())
        assert pin["toolchain"] == "slime-" + version
        packages.append(pin["package"])
        run(cli, "check", client, "--offline", "--locked")
        shutil.copytree(client, work / f"snapshot-{version}")
    assert packages[0] == packages[1] == packages[2]
    for version, cli in compilers.items():
        run(cli, "check", work / f"snapshot-{version}", "--offline", "--locked")
    print("PASS native builds, stale lock refusal, explicit regeneration and rollback", packages[0])


def compare_rewind(previous, current, tape, *args):
    def rewind(cli):
        result = run(cli, "rewind", tape, *args, "--json")
        report = json.loads(result.stdout)
        assert report["verdict"] == "ok" and report["confidence_scope"]["live_io"] is False
        return report

    baseline = digest(tape)
    report = rewind(current)
    assert report == rewind(previous)
    damaged = tape.with_suffix(".truncated.slimerun")
    damaged.write_bytes(tape.read_bytes()[:105])
    rejected = run(current, "rewind", damaged, *args, "--json", code=1)
    assert "checksum mismatch" in rejected.stderr or "header truncated" in rejected.stderr, rejected
    assert digest(tape) == baseline
    print("PASS identical rewind and damaged copy rejected", tape.name, baseline)
    return report


def verify_legacy(previous, current, tape):
    report = compare_rewind(previous, current, tape, "--at", "end")
    assert report["confidence_scope"]["format"] == "SLMRUN01"
    assert "2 - 5 overflowed u32" in report["actual"]
    for name, code, verdict in [("bad", 1, "still_broken"), ("decoy", 1, "still_broken"),
                                ("fixed", 0, "fixed_for_case")]:
        proof = run(current, "prove", tape, "--source", name + ".slime",
                    "--expect", "u32:2", "--json", code=code)
        assert json.loads(proof.stdout)["verdict"] == verdict, proof
    print("PASS 0.0.6 underflow, decoy and repair")


def verify_services(previous, current, work):
    # The original 0.0.7 Mac toolchain lacks the offline HTTP archive. Preserve the
    # original recorder's tape. A W5 control runs in the reverse direction.
    assert digest(SHOP) == "40db257210c5bf903e60840ebeadb3a375ac47d7f7a300b518cd3aee83160f3d"
    tape = Path(shutil.copy2(SHOP, work))
    report = compare_rewind(previous, current, tape, "--request", "A_retry", "--at", "commit")
    assert report["confidence_scope"]["compiler_version"] == "0.0.7"
    assert report["request_id"] == "A_retry" and report["actual"]["outcome"] == "rolled_back"
    assert report["db_state"]["balance"][0]["cols"]["ledger"] == 7500
    src = (shop.APP / "server/main.slime").read_text()
    assert src.count(shop.demo.RETRY_ORIG) == 1
    broken = src.replace(shop.demo.RETRY_ORIG, shop.demo.BROKEN_BODY)
    faulty = shop.demo._build_native_variant(current, broken, work / "broken-shop", "shop", True)
    good = shop.demo._build_native_variant(current, src, work / "fixed-shop", "shop", True)
    check_candidates(current, tape, "shop", faulty, good, "A_retry", 12000)

    faulty = w5.build(current, work, True)
    tape = w5.capture(faulty, work, True)
    report = compare_rewind(previous, current, tape, "--request", "A_retry", "--at", "commit")
    assert report["confidence_scope"]["compiler_version"] == "0.0.8"
    assert report["db_state"]["ledger"][0]["cols"]["total"] == 18
    assert {row["pk"]: row["cols"]["cents"] for row in report["db_state"]["orders"]} == {"7": 8, "11": 12}
    good = w5.build(current, work, False)
    check_candidates(current, tape, "w5", faulty, good, "A", 8)


def check_candidates(current, tape, service, faulty, good, request, actual):
    contract = Path(shutil.copy2(CASES / f"{service}.contract", tape.parent))
    case = native_matrix.retain(current, tape, contract, tape.parent)
    failure = native_matrix.check(current, tape, contract, case, faulty, 1, request, actual)
    assert failure["error_code"] == "E_DURABLE_MISMATCH", failure
    success = native_matrix.check(current, tape, contract, case, good, 0)
    assert success["verdict"] == "pass", success


def main():
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("v006", "v007", "candidate"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    sources = [path.resolve(strict=True) for path in vars(args).values()]
    work = Path(tempfile.mkdtemp(prefix="slime-archive-upgrade-")).resolve()
    print(work)
    os.chdir(work)
    path = os.environ["PATH"]
    os.environ.clear()
    os.environ.update(HOME=str(work), TMPDIR=str(work), PATH=path,
                      RUSTUP_AUTO_INSTALL="0", CARGO_NET_OFFLINE="true")
    versions = ("0.0.6", "0.0.7", "0.0.8")
    compilers = {version: install(source, version, work) for version, source in zip(versions, sources)}
    old, previous, current = compilers.values()
    package_upgrade(compilers, work)
    verify_legacy(previous, current, legacy(old, work))
    verify_services(previous, current, work)


if __name__ == "__main__":
    main()
