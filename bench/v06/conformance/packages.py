"""Check all in-tree package entry points against a clean offline source snapshot."""

import hashlib
import json
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
INVALID = "packages/priority_queue/tests/invalid"
REQUIRED = Path(__file__).with_name("package-roots.txt")


def snapshot(root):
    paths = subprocess.check_output([
        "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard",
        "--", "apps", "packages", "examples", "std",
    ], cwd=ROOT).decode().split("\0")
    files = {}
    packages = set()
    for name in sorted(set(paths)):
        path = Path(name)
        if path.name != "slime.toml" and path.suffix != ".slime":
            continue
        if path.name == "slime.toml":
            packages.add(path.parent.as_posix())
        output = root / path
        output.parent.mkdir(parents=True, exist_ok=True)
        data = (ROOT / path).read_bytes()
        output.write_bytes(data)
        files[name] = hashlib.sha256(data).hexdigest()
    missing = set(REQUIRED.read_text().splitlines()) - packages
    if missing:
        raise ValueError(f"Missing package roots: {sorted(missing)}")
    return sorted(packages), hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()


def main(binary):
    compiler = Path(binary).resolve(strict=True)
    identity = hashlib.sha256(compiler.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="slime-packages-") as scratch:
        root = Path(scratch)
        packages, source = snapshot(root)

        def check(name):
            proc = subprocess.run([compiler, "check", ".", "--json", "--offline"],
                                  cwd=root / name, text=True, capture_output=True, timeout=120)
            if proc.returncode != int(name == INVALID):
                raise ValueError(f"{name}: {proc.stdout[:1200]} {proc.stderr[:1200]}")
            result = json.loads(proc.stdout)
            if name == INVALID:
                codes = [error["code"] for error in result]
                if codes != ["E0301", "E0404", "E0404", "E0318"]:
                    raise ValueError(f"Incorrect negative control: {codes}")
                return {"root": name, "diagnostics": codes}
            if result.get("ok") is not True or not result.get("package") or result["packages"] < 1:
                raise ValueError(f"{name}: {result}")
            return {"root": name, **result}

        with ThreadPoolExecutor(max_workers=3) as pool:
            checks = list(pool.map(check, packages))
        if hashlib.sha256(compiler.read_bytes()).hexdigest() != identity:
            raise ValueError("Compiler changed during package checks")
        print(json.dumps(dict(compiler=identity, source=source, checks=checks), indent=2))


if __name__ == "__main__":
    main(sys.argv[1])
