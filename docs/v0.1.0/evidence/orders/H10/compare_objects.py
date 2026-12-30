#!/usr/bin/env python3
"""Compare emitted objects/IR from two slime compilers over every .slime file.

Usage: compare_objects.py BASE_SLIME HEAD_SLIME REPO_ROOT RUST_WASM_OR_WEB OUT_JSON
"""
import hashlib
import json
import pathlib
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor


def run_one(repo, base, head, target, path):
    rel = str(path.relative_to(repo))
    record = {"path": rel}
    with tempfile.TemporaryDirectory() as td:
        outs = []
        for label, compiler in (("base", base), ("head", head)):
            out = pathlib.Path(td) / label
            try:
                result = subprocess.run(
                    [
                        compiler, "build", str(path), "--lib", "--target", target,
                        "--release", "--emit-llvm", "--out", str(out),
                    ],
                    capture_output=True,
                    text=True,
                    timeout=120,
                )
                suffix = ".o" if target == "native" else ".wasm"
                objs = sorted(out.glob("*" + suffix))
                lls = sorted(out.glob("*.ll"))
                obj = hashlib.sha256(objs[0].read_bytes()).hexdigest() if objs else None
                ir = hashlib.sha256(lls[0].read_bytes()).hexdigest() if lls else None
                outs.append((result.returncode, obj, ir))
            except subprocess.TimeoutExpired:
                outs.append(("timeout", None, None))
        record["base"] = outs[0]
        record["head"] = outs[1]
        record["same"] = outs[0] == outs[1]
    return record


def main():
    if len(sys.argv) != 6:
        sys.exit("usage: compare_objects.py BASE_SLIME HEAD_SLIME REPO_ROOT native|web OUT_JSON")
    base, head, repo, target, out_json = sys.argv[1:]
    root = pathlib.Path(repo).resolve()
    files = sorted(
        p for p in root.rglob("*.slime")
        if "target" not in p.parts and ".git" not in p.parts
    )
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(lambda p: run_one(root, base, head, target, p), files))
    produced = [r for r in results if r["base"][0] == 0]
    mismatches = [r for r in results if not r["same"]]
    payload = {
        "target": target,
        "files": len(results),
        "produced": len(produced),
        "failed_identically": len(results) - len(produced),
        "mismatches": len(mismatches),
        "results": results,
    }
    pathlib.Path(out_json).write_text(json.dumps(payload, indent=1) + "\n")
    print(
        f"target={target} files={len(results)} produced={len(produced)} "
        f"failed={len(results) - len(produced)} mismatches={len(mismatches)}"
    )
    for row in mismatches[:20]:
        print(row)
    sys.exit(1 if mismatches else 0)


if __name__ == "__main__":
    main()
