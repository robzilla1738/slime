"""Compare two isolated builds and require exact cross-host bytes for each module."""
from argparse import ArgumentParser
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
MODULES = {
    "order_policy": ("packages/order_policy", "--lib"),
    "slime_importer": ("apps/slime_importer",),
    "orbit": ("apps/orbit/orbit.slime", "--lib", "--emit-compute"),
}


def cold(binary, name):
    with tempfile.TemporaryDirectory(prefix="slime-wasm-") as tmp:
        work = Path(tmp)
        for file in ("packages/order_policy/slime.toml", "packages/order_policy/src/lib.slime",
                     "apps/slime_importer/slime.toml", "apps/slime_importer/src/main.slime",
                     "apps/orbit/orbit.slime"):
            (work / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / file, work / file)
        home = work / "home"
        home.mkdir()
        env = dict(os.environ, HOME=str(home), XDG_CACHE_HOME=str(home / "cache"),
                   SLIME_HOME=str(home / ".slime"))
        subprocess.run([binary, "build", *MODULES[name], "--offline", "--target", "web",
                        "--release", "--out", "out"], cwd=work, env=env, check=True,
                       stdout=subprocess.DEVNULL, timeout=120)
        data = (work / "out" / (name + ".wasm")).read_bytes()
        if not data.startswith(b"\0asm\1\0\0\0") or len(data) <= 8:
            raise ValueError(f"invalid module {name}")
        return data


def identity(data):
    return {"bytes": len(data), "sha256": sha256(data).hexdigest()}


def build(binary, out):
    out.mkdir(parents=True)
    rows = {}
    for name in MODULES:
        data = cold(binary, name)
        if data != cold(binary, name):
            raise ValueError(f"cold builds differ for {name}")
        (out / (name + ".wasm")).write_bytes(data)
        rows[name] = identity(data)
    report = dict(compiler=identity(binary.read_bytes()), builds_per_module=2, modules=rows)
    (out / "cold.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


def verify(folder):
    report = json.loads((folder / "cold.json").read_bytes())
    data = {name: (folder / (name + ".wasm")).read_bytes() for name in MODULES}
    if report["builds_per_module"] != 2 or report["modules"] != {k: identity(v) for k, v in data.items()}:
        raise ValueError(f"inconsistent cold build report in {folder}")
    return data


def compare(left, right):
    a, b = verify(left), verify(right)
    for name in MODULES:
        if a[name] != b[name]:
            raise ValueError(f"cross-host difference in {name}")
        print(name, identity(a[name]))


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("build", "compare"))
    parser.add_argument("first", type=Path)
    parser.add_argument("second", type=Path)
    args = parser.parse_args()
    (build if args.action == "build" else compare)(args.first.resolve(), args.second.resolve())
