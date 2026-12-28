"""Exercise trusted older installations and replay their recordings after a clean upgrade."""
import argparse
import copy
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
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


def verify_payload(prefix, version, manifest_digest):
    """Cover exactly the Slime payload, independent of order in historical manifests."""
    manifest = prefix / "SHA256SUMS"
    if manifest.is_symlink() or digest(manifest) != manifest_digest:
        raise ValueError("installed manifest differs from supplied toolchain")
    listed = {}
    for line in manifest.read_text().splitlines():
        match = re.fullmatch(r"([0-9a-fA-F]{64}) [ *]\./([^\\]+)", line)
        if not match or match[2] in listed:
            raise ValueError(f"invalid or duplicate manifest entry {line!r}")
        listed[match[2]] = match[1].lower()

    # Distribution staging owns these paths only. User links and other
    # programs in the parent bin and share directories are outside the test.
    for name in ("bin", "share", "share/slime"):
        if (prefix / name).is_symlink() or not (prefix / name).is_dir():
            raise ValueError(f"expected installed directory {name}")
    files = {}
    for path in (prefix / "bin/slime", prefix / "LICENSE", *(prefix / "share/slime").rglob("*")):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError(f"expected ordinary installed member {path}")
        if path.is_file():
            files[path.relative_to(prefix).as_posix()] = digest(path)
    if files != listed:
        changed = min(name for name in files.keys() | listed.keys() if files.get(name) != listed.get(name))
        raise ValueError(f"installed manifest mismatch at {changed}")
    required = ["bin/slime", "LICENSE", "share/slime/skills/slime/SKILL.md",
                "share/slime/runtime/slime-rt-record/slime_record.c"]
    if version == "0.0.8":
        required.extend(["share/slime/lib/libslime_net_ffi.a",
                         "share/slime/runtime/slime-rt-record/slime_runtime_record.c"])
    for name in required:
        if name not in files or not (prefix / name).stat().st_size:
            raise ValueError(f"missing or empty installed member {name}")
    if not os.access(prefix / "bin/slime", os.X_OK):
        raise ValueError("installed bin/slime is not executable")
    return len(files)


def host_target():
    machine = os.uname()
    system = {"Linux": "linux", "Darwin": "macos"}[machine.sysname]
    architecture = "arm64" if machine.machine == "aarch64" else machine.machine
    return f"{system}-{architecture}"


def recorded_v007():
    record = json.loads((ROOT / "bench/v007/packaging_audit.json").read_bytes())
    target = host_target().replace("-", "_")
    return record["platforms"].get(target, {}).get("toolchain_archive")


def archive_identity(source, version):
    # Older archives predate normalized metadata and sorted Python manifests.
    # Bind the precise archive and its original manifest without imposing the
    # 0.0.8 archiver format on them.
    root = f"slime-{version}-{host_target()}"
    if source.name != root + ".tar.gz":
        raise ValueError(f"expected toolchain {root}.tar.gz")
    actual = digest(source)
    if source.with_name(source.name + ".sha256").read_text().split() != [actual, source.name]:
        raise ValueError("supplied archive checksum mismatch")
    with tarfile.open(source, "r:gz") as archive:
        entries = [entry for entry in archive if entry.name == root + "/SHA256SUMS"]
        if len(entries) != 1 or not entries[0].isfile():
            raise ValueError("missing or duplicate archive manifest")
        with archive.extractfile(entries[0]) as file:
            return actual, sha256(file.read()).hexdigest()


def install(source, version, work, *, require_release=False):
    prefix = work / version
    actual = None
    pin = recorded_v007() if version == "0.0.7" else None
    if require_release and (not pin or source.is_dir()):
        raise ValueError("the recorded 0.0.7 release archive is required")
    if source.is_dir():
        manifest = digest(source / "SHA256SUMS")
        verify_payload(source, version, manifest)
        (prefix / "bin").mkdir(parents=True)
        shutil.copy2(source / "bin/slime", prefix / "bin")
        shutil.copytree(source / "share/slime", prefix / "share/slime")
        for name in ("LICENSE", "SHA256SUMS"):
            shutil.copy2(source / name, prefix)
    else:
        actual, manifest = archive_identity(source, version)
        if require_release and (source.name != pin["file"] or actual != pin["sha256"]):
            raise ValueError("0.0.7 archive differs from the recorded release")
        env = dict(os.environ, SLIME_VERSION=version, SLIME_DOWNLOAD_BASE=source.parent.as_uri(),
                   SLIME_INSTALL_DIR=str(prefix), SLIME_BIN_DIR=str(work / f"links-{version}"))
        output = run("sh", ROOT / "tools/dist/install.sh", env=env)
        downloads = [line for line in output.stdout.splitlines() if line.startswith("Downloading ")]
        assert downloads == [f"Downloading {source.as_uri()} ..."], output
        link = work / f"links-{version}/slime"
        assert link.is_symlink() and link.resolve(strict=True) == prefix / "bin/slime"
    members = verify_payload(prefix, version, manifest)
    run("shasum", "-a", "256", "--check", "--quiet", "SHA256SUMS", cwd=prefix)
    cli = prefix / "bin/slime"
    installed = digest(cli)
    recorded = {}
    if pin:
        recorded["matches_v007_archive"] = actual == pin["sha256"] if actual else None
        recorded["matches_v007_install"] = (
            installed == pin["installed_binary_sha256"] and manifest == pin["files_sha256"]
        )
        if require_release and not recorded["matches_v007_install"]:
            raise ValueError("0.0.7 installed bytes differ from the recorded release")
    assert run(cli, "--version").stdout.strip() == "slime " + version
    print(json.dumps(dict(version=version, archive=actual, members=members,
                          installed_sha256=installed, manifest_sha256=manifest, **recorded)))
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


def assert_shop_v007_rewind_match(previous_report, current_report):
    """Compare 0.0.7 vs 0.0.8 rewind on shop-v007.slimerun.

    0.0.7 skipped bootstrap prestate and upserted full SLMP v1 snapshots via
    MemDb::stage, yielding balance[1].version=4 and receipts[1].version=2.
    0.0.8 (commit f181e70a) restores authoritative SLMP v1 row versions (1).
    Pin both sides explicitly and require exact equality everywhere else.
    """
    expected_versions = {("balance", "1"): (4, 1), ("receipts", "1"): (2, 1)}
    prev_copy = copy.deepcopy(previous_report)
    curr_copy = copy.deepcopy(current_report)
    for (table, pk), (exp_prev, exp_curr) in expected_versions.items():
        prev_matches = [r for r in prev_copy["db_state"][table] if r["pk"] == pk]
        curr_matches = [r for r in curr_copy["db_state"][table] if r["pk"] == pk]
        assert len(prev_matches) == 1 and len(curr_matches) == 1, (table, pk, prev_matches, curr_matches)
        assert prev_matches[0]["version"] == exp_prev, (table, pk, prev_matches[0]["version"])
        assert curr_matches[0]["version"] == exp_curr, (table, pk, curr_matches[0]["version"])
        prev_matches[0]["version"] = curr_matches[0]["version"]
    assert curr_copy == prev_copy, (curr_copy, prev_copy)


def tape_has_deltas(tape):
    """Parse SLMRUN02 frame JSONs to detect SLMP v2 row-delta snapshots."""
    raw = Path(tape).read_bytes()
    if len(raw) < 20 or raw[:8] != b"SLMRUN02":
        raise ValueError(f"invalid SLMRUN02 archive: {tape}")
    hlen = struct.unpack_from("<I", raw, 8)[0]
    pos = 20 + hlen
    if pos > len(raw):
        raise ValueError(f"truncated SLMRUN02 header: {tape}")
    while pos < len(raw):
        if pos + 22 > len(raw):
            raise ValueError(f"truncated SLMRUN02 frame header: {tape}")
        flen = struct.unpack_from("<I", raw, pos)[0]
        end = pos + 22 + flen
        if end > len(raw):
            raise ValueError(f"truncated SLMRUN02 frame body: {tape}")
        event = json.loads(raw[pos + 22:end])
        if event.get("kind_name") in ("TxPrestate", "TxCommitIntent"):
            for table in event.get("payload", {}).get("tables", ()):
                if isinstance(table, dict) and table.get("delta_version") == 1:
                    return True
        pos = end
    return False


def assert_w5_v008_reverse_rewind_match(previous_report, current_report, *, has_deltas=True):
    """Compare 0.0.7 vs 0.0.8 rewind on a 0.0.8 W5 tape.

    On Linux (`has_deltas=True`), 0.0.8 emits SLMP v2 row-delta snapshots
    (`delta_version: 1`) which the released 0.0.7 reader predates, yielding
    `"db_state": {}` while agreeing on request/outcome/header fields. Pin that
    exact difference and require exact equality everywhere else. On full-snapshot
    (`has_deltas=False`) tapes, require exact equality across the entire report.
    """
    prev_copy = copy.deepcopy(previous_report)
    curr_copy = copy.deepcopy(current_report)
    assert curr_copy["confidence_scope"]["compiler_version"] == "0.0.8"
    assert curr_copy["db_state"]["ledger"][0]["cols"]["total"] == 18
    assert {row["pk"]: row["cols"]["cents"] for row in curr_copy["db_state"]["orders"]} == {"7": 8, "11": 12}
    assert {row["pk"] for row in curr_copy["db_state"]["requests"]} == {"A", "B"}
    if has_deltas:
        assert prev_copy["db_state"] == {}, prev_copy["db_state"]
        prev_copy["db_state"] = curr_copy["db_state"]
    assert curr_copy == prev_copy, (curr_copy, prev_copy)


def compare_rewind(previous, current, tape, *args, compare=None):
    def rewind(cli):
        result = run(cli, "rewind", tape, *args, "--json")
        report = json.loads(result.stdout)
        assert report["verdict"] == "ok" and report["confidence_scope"]["live_io"] is False
        return report

    baseline = digest(tape)
    report = rewind(current)
    previous_report = rewind(previous)
    if compare is None:
        assert report == previous_report
    else:
        compare(previous_report, report)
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
    report = compare_rewind(previous, current, tape, "--request", "A_retry", "--at", "commit",
                            compare=assert_shop_v007_rewind_match)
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
    has_deltas = tape_has_deltas(tape)
    report = compare_rewind(
        previous, current, tape, "--request", "A_retry", "--at", "commit",
        compare=lambda p, c: assert_w5_v008_reverse_rewind_match(p, c, has_deltas=has_deltas),
    )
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
    parser.add_argument("--require-v007-release", action="store_true",
                        help="require the original recorded 0.0.7 archive and installed bytes")
    args = parser.parse_args()
    sources = [path.resolve(strict=True) for path in (args.v006, args.v007, args.candidate)]
    work = Path(tempfile.mkdtemp(prefix="slime-archive-upgrade-")).resolve()
    print(work)
    os.chdir(work)
    path = os.environ["PATH"]
    os.environ.clear()
    os.environ.update(HOME=str(work), TMPDIR=str(work), PATH=path,
                      RUSTUP_AUTO_INSTALL="0", CARGO_NET_OFFLINE="true")
    versions = ("0.0.6", "0.0.7", "0.0.8")
    compilers = {version: install(source, version, work,
                                  require_release=args.require_v007_release and version == "0.0.7")
                 for version, source in zip(versions, sources, strict=True)}
    old, previous, current = compilers.values()
    package_upgrade(compilers, work)
    verify_legacy(previous, current, legacy(old, work))
    verify_services(previous, current, work)


if __name__ == "__main__":
    main()
