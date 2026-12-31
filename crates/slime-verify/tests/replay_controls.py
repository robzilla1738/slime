"""Execute the C05 target snippets with a separately built Slime CLI."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


TRAPS = {
    "postcondition_violated": "AssertFailed",
    "assertion_failed": "AssertFailed",
    "overflow": "IntegerOverflow",
    "index_out_of_bounds": "OutOfBounds",
}
RING = "control_fail.ring_head_plus_count_overflow"


def fixture(directory, source, snippet):
    """Use the actual module or package, keeping the checkout pristine."""
    case = directory / "case.slime"
    if source.startswith("inline:"):
        case.write_text(snippet)
        return case
    if source == "apps/slime_shop/src/lib.slime":
        shop = directory / "shop"
        shutil.copytree(
            "apps/slime_shop", shop,
            ignore=shutil.ignore_patterns(".slime", "target", ".git"),
        )
        with (shop / "src/lib.slime").open("a") as module:
            module.write("\n" + snippet)
        return shop
    original = Path(source).read_text()
    if source == "std/map.slime":
        # Only std can define inherent impls for Map. Keep erase_index verbatim.
        original = original[original.index("@no_alloc\nfn erase_index("):]
    case.write_text(original + "\n" + snippet)
    return case


def check_ring(report, error):
    ring = report["witness"][0]["value"]
    capacity = int(re.search(r"of len (\d+)", ring)[1])
    head = int(re.search(r"head: (\d+)usize", ring)[1])
    count = int(re.search(r"count: (\d+)usize", ring)[1])
    if not (head < capacity and count < capacity and head + count >= 2**64):
        raise ValueError(f"invalid 64-bit overflow witness {ring}")
    if f"{head} + {count} overflowed u64" not in error:
        raise ValueError(f"wrong operation for {ring}: {error}")


def check_control(cli, controls, key, report):
    snippet = (controls / (key.replace(".", "_") + ".slime")).read_text()
    name = re.search(r'^test "([^"]+)"', snippet, re.MULTILINE)[1]
    with tempfile.TemporaryDirectory() as tmp:
        path = fixture(Path(tmp), report["source_file"], snippet)
        process = subprocess.run(
            [cli, "test", path, "--backend", "vm", "--no-record", "--offline",
             "--filter", name, "--json"],
            capture_output=True, text=True, timeout=60, check=False,
        )
    result = json.loads(process.stdout)
    if (process.returncode != 1 or not isinstance(result, dict)
            or result.get("executed") != 1 or result.get("failed") != 1
            or result.get("reused") != 0 or result["tests"][0]["name"] != name):
        raise ValueError(f"{key}: expected one fresh failure, got {result}")
    error = result["tests"][0]["error"]
    trap = TRAPS[report["failure_kind"]]
    if f": {trap}:" not in error:
        raise ValueError(f"{key}: expected {trap}, got {error}")
    if key == RING:
        check_ring(report, error)
    return trap


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("targets", type=Path)
    parser.add_argument("controls", type=Path)
    args = parser.parse_args()
    proofs = concrete = projected = 0
    seen = set()
    for target in json.loads(args.targets.read_text()):
        key = target["id"]
        report = target["report"]
        ms = report["total_elapsed_ms"]
        if key in seen or ms >= 10_000:
            raise ValueError(f"duplicate or over budget: {key} {ms} ms")
        seen.add(key)
        if target["expect_failure"]:
            if (report["verdict"] != "counterexample"
                    or report["replay_confirmed"] != (key != RING)):
                raise ValueError(f"{key}: unexpected verdict or replay status")
            trap = check_control(args.cli.resolve(), args.controls, key, report)
            projected += key == RING
            concrete += key != RING
            status = f"{trap} " + ("arithmetic only" if key == RING else "full input")
        else:
            if (report["verdict"] != "proved" or report["step_reached"] != "solver"
                    or report["vacuous_precondition"] or not report["termination_proved"]):
                raise ValueError(f"{key}: expected total, non-vacuous proof")
            proofs += 1
            status = "proved"
        print(f"{key} {ms} ms {status}")
    if (proofs, concrete, projected) != (11, 8, 1):
        raise ValueError(f"unexpected coverage {proofs=} {concrete=} {projected=}")


if __name__ == "__main__":
    main()
