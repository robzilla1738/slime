"""Plant a private dependency regression in an isolated copy of Shop."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    here = Path(__file__).resolve().parent
    cli = Path(sys.argv[1]).resolve()
    work = Path(tempfile.mkdtemp(prefix="shop-retry-"))
    package = work / "slime_shop"
    for folder in (".", "catalog", "payments"):
        (package / folder).mkdir()
        shutil.copyfile(here / folder / "slime.toml", package / folder / "slime.toml")
        shutil.copytree(here / folder / "src", package / folder / "src")

    def run(*args, code=0):
        result = subprocess.run([cli, *args], cwd=work, text=True, capture_output=True,
                                env=dict(os.environ, SLIME_CACHE_DIR=str(work / "cache")))
        if result.returncode != code:
            raise AssertionError((args, result.returncode, result.stdout, result.stderr))
        return result.stdout

    def plan(code=0):
        report = json.loads(run("test", package, "--plan", "--json", "--no-record", code=code))
        return next(test for test in report["tests"] if test["name"] == "retry_after_timeout")

    assert plan()["passed"]
    assert plan()["would_reuse"]
    source = package / "payments/src/lib.slime"
    correct = source.read_text()
    bug = correct.replace("prior_qty != 0u32", "prior_qty > 3u32")
    assert bug != correct
    source.write_text(bug)
    changed = plan(code=1)
    assert not changed["passed"] and not changed["would_reuse"], changed
    assert changed["reason"] == "behavior_or_context_changed", changed
    assert any(name.endswith("has_receipt") for name in changed["dependencies"]), changed

    broken = work / "broken.slime"
    broken.write_text(bug)
    archive = work / "retry.slimerun"
    run("run", broken, "--fn", "checkout_status", "--arg", "u32:101", "--arg", "u32:3",
        "--arg", "u32:101", "--arg", "u32:3", "--save-run", archive, code=1)
    source.write_text(correct)
    assert plan()["passed"]
    args = (archive, "--source", source, "--expect", "u32:200")
    assert json.loads(run("prove", *args, "--json"))["verdict"] == "fixed_for_case"
    guard = work / "guard.slime"
    run("keep", *args, "--name", "stored receipt", "--out", guard)
    # Execute the emitted assertion in isolation, including against a third
    # implementation that returns without trapping but asks for another charge.
    for label, body, code in [
        ("broken", bug, 1),
        ("wrong", correct.replace("    200u32\n", "    201u32\n"), 1),
        ("fixed", correct, 0),
    ]:
        path = work / f"check_{label}.slime"
        path.write_text(body + "\n" + guard.read_text())
        report = json.loads(run("test", path, "--filter", "stored receipt", "--json",
                                "--no-record", code=code))
        assert report["executed"] == 1 and report["failed"] == code
    print(f"Private retry change caught in Shop, generated guard verified: {work}")


if __name__ == "__main__":
    main()
