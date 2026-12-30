"""Build distinct native SQL variants against a single real incident per service."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256
import json
from pathlib import Path
import random
import secrets
import shutil
import sqlite3
import subprocess
import tempfile

import dispatch
import shop
import w5
from native_matrix import check, retain

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]

# Each target binds the value being persisted. SQLite parameter numbers remain
# constant even when an alternative expression uses the same argument twice.
TARGETS = {
    "dispatch": (dispatch.APP / "dispatch.slime", "capacity=capacity-1, version=",
                 "version+1", "(version+1)", "reserve", 1),
    "shop": (shop.APP / "server/main.slime", "UPDATE balance SET stock=?, reserved=?, ledger=",
             "?", "?3", "A", 4500),
    "w5": (w5.APP, "INSERT INTO orders VALUES(?,", "?", "?2", "A", 7),
}


def capture(name, slime, work):
    if name == "dispatch":
        return dispatch.capture(dispatch.faulty_build(slime, work), work)
    if name == "w5":
        return w5.capture(w5.build(slime, work, True), work, True)
    src = TARGETS[name][0].read_text()
    assert src.count(shop.demo.RETRY_ORIG) == 1
    broken = src.replace(shop.demo.RETRY_ORIG, shop.demo.BROKEN_BODY)
    binary = shop.demo._build_native_variant(slime, broken, work / "broken", "broken", True)
    return shop.demo.step_2_capture_faulty_native(binary, shop.APP / "record-native.toml", work)


def variants(seed, groups):
    rng = random.Random(seed)
    cases = []
    for index, salt in enumerate(rng.sample(range(2, 32000), groups * 3)):
        kind = ("valid", "invalid", "incomplete")[index % 3]
        expr = [
            f"((X/{salt})*{salt} + X%{salt})",
            f"coalesce(nullif(X,{salt}),{salt})",
            f"((X & {salt}) | (X & ~{salt}))",
            f"(X - min(X,{salt}) + min(X,{salt}))",
            f"(CASE WHEN X<{salt} THEN max(0,X) ELSE X END)",
        ][(index // 3) % 5]
        delta = salt if kind == "invalid" else 0
        if delta:
            expr = f"({expr} + {delta})"
        cases.append((index, kind, expr, delta))
    rng.shuffle(cases)
    return cases


def validate_sql(cases):
    # Verify generated transformations independently before touching the server.
    with closing(sqlite3.connect(":memory:")) as db:
        for _, _, expr, delta in cases:
            for x in (0, 1, 2, 7, 11, 4500, 7500, 2**31, 2**53 + 3):
                result = db.execute("SELECT " + expr.replace("X", "?1"), (x,)).fetchone()
                assert result == (x + delta,), (expr, x, result)


def qualify(service, slime, work, archive, fixture, variant, text):
    index, kind, expression, delta = variant
    src, prefix, value, token, rid, expected = TARGETS[service]
    assert text.count(prefix + value) == 1, service
    edited = text.replace(prefix + value, prefix + expression.replace("X", token))
    with tempfile.TemporaryDirectory(dir=work, prefix=f"candidate-{index}-") as tmp:
        out = Path(tmp)
        project = out / src.name
        project.write_text(edited)
        if service == "dispatch":
            manifest = (dispatch.APP / "slime.toml").read_text().replace(
                "../../../packages", str(ROOT / "packages"))
            (out / "slime.toml").write_text(manifest)
            project = out
        else:
            (out / "slime.toml").write_text(f'[package]\nname = "{src.stem}"\nedition = "0.4"\n')
        args = [slime, "build", project, "--backend", "native", "--release", "-o", out / "out"]
        if kind != "incomplete":
            args.append("--record-runtime")
        subprocess.run(args, check=True, stdout=subprocess.DEVNULL, timeout=600)
        binary = out / "out" / src.stem
        code = {"valid": 0, "invalid": 1, "incomplete": 4}[kind]
        result = check(slime, archive, HERE / (service + ".contract"), fixture, binary,
                       code, rid if delta else None, expected + delta if delta else None)
        if kind == "incomplete":
            assert "missing_input:handle_lifecycle" in result["missing_evidence"], result
        if delta:
            assert result["error_code"] == "E_DURABLE_MISMATCH", result
        return dict(index=index, kind=kind, expression=expression,
                    source_sha256=sha256(edited.encode()).hexdigest(),
                    binary_sha256=sha256(binary.read_bytes()).hexdigest(),
                    verdict=result["verdict"], error_code=result["error_code"],
                    first_wrong_effect=result.get("first_wrong_effect"))


def run(args):
    seed = args.seed if args.seed is not None else secrets.randbits(64)
    print(f"{args.service} seed {seed}", flush=True)
    # Freeze the template once, even if a developer saves during a long campaign.
    source = TARGETS[args.service][0]
    template = source.read_text()
    contract = HERE / (args.service + ".contract")
    contract_bytes = contract.read_bytes()
    cases = variants(seed, args.groups)
    validate_sql(cases)
    with tempfile.TemporaryDirectory(prefix="slime-campaign-") as tmp:
        work = Path(tmp)
        slime = args.slime.resolve()
        tool_digest = sha256(slime.read_bytes()).hexdigest()
        if args.capture:
            archive = work / "incident.slimerun"
            shutil.copyfile(args.capture, archive)
        else:
            archive = capture(args.service, slime, work)
        fixture = retain(slime, archive, contract, work)
        results = []
        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            for row in pool.map(lambda v: qualify(args.service, slime, work, archive, fixture, v, template), cases):
                print(json.dumps(row), flush=True)
                results.append(row)
        for field in ("source_sha256", "binary_sha256"):
            assert len({row[field] for row in results}) == len(cases), field
        if sha256(slime.read_bytes()).hexdigest() != tool_digest:
            raise RuntimeError("toolchain changed during campaign")
        if source.read_text() != template or contract.read_bytes() != contract_bytes:
            raise RuntimeError("source or contract changed during campaign")
        report = dict(template_sha256=sha256(template.encode()).hexdigest(),
                      service=args.service, seed=seed, groups=args.groups, tool_sha256=tool_digest,
                      incident_sha256=sha256(archive.read_bytes()).hexdigest(),
                      contract_sha256=sha256(contract_bytes).hexdigest(),
                      cases=results)
        with args.out.open("x") as output:
            json.dump(report, output, indent=2)
        print(f"Verified {len(results)} independent {args.service} builds")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("service", choices=TARGETS)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--capture", type=Path)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--groups", type=int, default=34)
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--out", type=Path, required=True)
    options = parser.parse_args()
    if not 1 <= options.groups <= 1000 or options.jobs < 1 or options.out.exists():
        parser.error("use 1..1000 groups, positive jobs and a new output file")
    run(options)
