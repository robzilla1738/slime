"""Read-only verification of held-out native purchases under writer contention."""

import argparse
import json
import re
from pathlib import Path

from audit_cancellation import INSERT_SQL, contention, events, evidence_files, proof, retained, snapshots
from cancel_edits import candidate, groups
from cancel_variant import POLICY, variant
from run import digest


def unique(pairs):
    fields = dict(pairs)
    assert len(fields) == len(pairs), "duplicate JSON key"
    return fields


def read(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def live(folder, first, cents, *, fault, blind=False, insert_sql=INSERT_SQL):
    cancelled = first + 1
    receipt = f'{{"purchase":{cancelled},"cents":{cents}}}'
    assert read(folder / "client.json") == [
        [str(first), 201, f'{{"purchase":{first},"cents":{cents}}}'],
        [str(first + 2), 503, "{}"],
        [str(cancelled), 499, "{}"],
        [f"{cancelled}_2", 201, receipt],
        [f"{cancelled}_3", 201, receipt],
    ], folder
    contention(
        events(folder / "register.slimerun"),
        events(folder / "peer.slimerun"),
        fault,
        blind,
        first=first,
        cents=cents,
        insert_sql=insert_sql,
    )
    snapshots(folder, fault, first=first, cents=cents)


def interfaces(folder, first, cents):
    proof(folder, first=first, cents=cents)
    expected = None if folder.name == "missing" else digest(folder / "service")
    for route in ("direct", "case", "companion"):
        cli = read(folder / f"{route}.json")
        decision = cli["proof"] if route == "companion" else cli
        assert decision.get("candidate_sha256") == expected, (folder, route)
        message = read(folder / f"{route}.mcp.json")
        assert set(message) == {"jsonrpc", "id", "result"} and message["jsonrpc"] == "2.0"
        assert type(message["id"]) is int and message["id"] == 1
        result = message["result"]
        assert result["isError"] is (cli["exit_code"] != 0), (folder, route)
        (content,) = result["content"]
        assert content["type"] == "text"
        mcp = json.loads(content["text"], object_pairs_hook=unique)
        # Compare identical routes first, including paths and JSON scalar types.
        assert json.dumps(mcp, sort_keys=True) == json.dumps(cli, sort_keys=True), (folder, route)


def check_group(folder, spec):
    first, cents = spec["first"], spec["cents"]
    values = {"4101": first, "4102": first + 1, "379": cents}
    contract = re.sub(r"4101|4102|379", lambda m: str(values[m[0]]), POLICY.read_text())
    policy = folder / "cancellation.contract"
    assert policy.read_text() == contract, folder
    live(folder / "original", first, cents, fault=True)
    retained(folder / "cancellation.slimecase", folder / "original/register.slimerun", policy)
    for name in ("commit", "rollback", "blind"):
        trial = folder / name
        source, sql = candidate(spec, name)
        assert (trial / "service.slime").read_text() == source, trial
        live(trial, first, cents, fault=name == "commit", blind=name == "blind", insert_sql=sql)
        interfaces(trial, first, cents)
    missing = folder / "missing"
    retained(missing / "cancellation.slimecase", folder / "blind/register.slimerun", policy)
    interfaces(missing, first, cents)


def audit(slime: Path, out: Path, count: int):
    manifest = read(out / "rotation.json")
    assert manifest["schema"] == "slime-cancel-rotation/1" and manifest["compiler"] == digest(slime)
    assert type(manifest["groups"]) is int and manifest["groups"] == count > 0
    assert type(manifest["seed"]) is int
    files = evidence_files(out)
    del files["rotation.json"]
    files.update({str(p.relative_to(out)): digest(p) for p in out.rglob("*.contract")})
    assert files == manifest["files"], "rotation evidence digest mismatch"
    binaries = {path: sha for path, sha in files.items() if Path(path).name == "service"}
    assert len(set(binaries.values())) == len(binaries) == 2 + 3 * count, "missing or duplicate candidate"
    for folder, role in (("original", "commit"), ("peer", "rollback")):
        assert f"{folder}/service" in binaries
        assert (out / folder / "service.slime").read_text() == variant(role)
    for index, spec in enumerate(groups(manifest["seed"], count)):
        check_group(out / f"{index:03}", spec)
    print(f"Verified {count} cancellation groups, {3 * count} native edits and {24 * count} proof responses.")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--groups", type=int, required=True)
    args = parser.parse_args()
    audit(args.slime.resolve(), args.out.resolve(), args.groups)
