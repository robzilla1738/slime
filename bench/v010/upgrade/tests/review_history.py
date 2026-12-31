"""Independent P03 regression. Run with the path to the built slime binary."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def check(directory):
    for version in ("1", "2"):
        package = directory / version
        (package / "src").mkdir(parents=True)
        (package / "slime.toml").write_text(f"""[package]
name = "shipping"
version = "0.1.{version}"
edition = "2026"
[lib]
path = "src/lib.slime"
""")
        (package / "src/lib.slime").write_text(
            "pub fn fee(km: i32) -> i32 { km * " + version + "i32 }\n"
        )
    order = dict(package="shipping", function="fee", args=["i32:17"],
                 id="east", expect="i32:17")

    def run(records):
        (directory / "cases").write_text(
            "".join(json.dumps(r) + "\n" for r in records)
        )
        result = subprocess.run(
            [Path(sys.argv[1]).resolve(), "upgrade-diff", "1", "2",
             "--history", "cases", "--json"], cwd=directory,
            capture_output=True, text=True, check=False,
        )
        if result.returncode not in (0, 3):
            raise AssertionError(result.stderr + result.stdout)
        return result.returncode, json.loads(result.stdout)

    status, report = run([order])
    assert status == 3 and report["breaking"], report
    authorized = dict(order, wanted="i32:34")
    status, report = run([authorized])
    assert status == 0 and not report["breaking"], report
    # An approved difference for one customer cannot bless the next one.
    status, report = run([authorized, dict(order, id="west")])
    assert status == 3 and report["breaking"], report


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        check(Path(root))
