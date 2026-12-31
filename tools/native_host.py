"""Build the repository's C++17 CLI clients against a published Slime library."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time


def digest(data):
    return hashlib.sha256(data).hexdigest()


def file_digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as stream:
        while block := stream.read(1 << 20):
            h.update(block)
    return h.hexdigest()


def snapshot(out, stem, work):
    # The caller holds Slime's publication lock. Link from verified copies so
    # even an external rewrite after this point cannot change the inputs.
    receipt = json.loads((out / f"{stem}.slime-native.json").read_bytes())
    if receipt["schema_version"] != 1:
        raise ValueError("unknown native receipt version")
    entries = {item["name"]: item for item in receipt["artifacts"]}
    if len(entries) != len(receipt["artifacts"]):
        raise ValueError("duplicate native receipt entry")
    for name in (f"{stem}.h", f"lib{stem}.a"):
        info = entries[name]
        data = (out / name).read_bytes()
        if len(data) != info["bytes"] or digest(data) != info["sha256"]:
            raise ValueError(f"native receipt mismatch for {name}")
        (work / name).write_bytes(data)
    return entries[f"lib{stem}.a"]["sha256"]


def compiler_identity(driver, args, source, root):
    # -pipe keeps the GCC dry-run free of random assembler filenames.
    # Hash the actual frontend and assembler too (Apple c++ can be a shim).
    plan = subprocess.check_output([driver, "-###", *args, "-o", "consumer.o"], cwd=root, stderr=subprocess.STDOUT)
    # Modern LLVM Clang prints a standalone " (in-process)" marker line before
    # the real -cc1 invocation when -fintegrated-cc1 is active.
    commands = [
        cmd
        for line in plan.decode().splitlines()
        if line.startswith(" ") and (cmd := shlex.split(line)) and cmd != ["(in-process)"]
    ]
    tools = {driver}
    for command in commands:
        tool = command[0]
        if tool == "as":
            tool = subprocess.check_output([driver, "-print-prog-name=as"], text=True).strip()
        tools.add(Path(shutil.which(tool) or tool).resolve(strict=True))
    if not commands:
        raise ValueError("expected a GCC or Clang compilation plan")
    files = [(str(p), file_digest(p)) for p in sorted(tools)]
    return json.dumps([str(driver), str(source), args, digest(plan), file_digest(__file__),
                       files, sorted(os.environ.items())]).encode()


def read_object(slot, key):
    try:
        record = slot.read_bytes()
    except FileNotFoundError:
        return None
    # A torn record, mismatched object or different input is a cold compile.
    if len(record) > 64 and record[:32] == key and hashlib.sha256(key + record[64:]).digest() == record[32:64]:
        return record[64:]
    return None


def build(options, work):
    root = options.root.resolve()
    importer = options.client != "lens"
    stem = "slime_importer" if importer else "lens_core"
    source = root / {"slime-import": "apps/slime_importer/native/main.cpp",
                     "test-workers": "apps/slime_importer/native/test_workers.cpp",
                     "lens": "apps/lens/native/cli.cpp"}[options.client]
    archive = snapshot(options.out, stem, work)
    driver = shutil.which(os.environ.get("CXX", "c++"))
    if not driver:
        raise ValueError("C++ driver not found")
    # Preserve argv[0] for drivers selected through a c++ symlink.
    driver = Path(driver).absolute()
    threading = ["-pthread"] if importer else []
    flags = ["-std=c++17", "-O3" if importer else "-O2", *threading, "-Wall", "-Wextra", "-Werror"]
    includes = ["-I" + str(root / "runtime/slime-rt-native")] if importer else []
    args = [*flags, "-pipe", "-x", "c++-cpp-output", "-c", "-"]
    libraries = ["-lsqlite3"] if importer else []
    obj = work / "consumer.o"
    exe = work / options.client
    output = options.out / options.client
    library = work / f"lib{stem}.a"
    command = [driver, *flags, obj, library, *libraries, "-o", exe]
    link = None
    if options.reuse_link:
        from native_link import Link
        obj.touch()  # Clang checks for the input even during a driver dry run.
        link = Link(command, output, obj, library)
    start = time.monotonic()
    # The compiler plan uses stdin and never reads the translation unit.
    # Finish both checks before consulting the slot, even on a warm build.
    with ThreadPoolExecutor(max_workers=2) as worker:
        previous = worker.submit(link.prepare) if link else None
        identity = worker.submit(compiler_identity, driver, args, source, root)
        text = subprocess.check_output([driver, *flags, *includes, "-I.", "-E", source], cwd=work)
        h = hashlib.sha256(identity.result())
        prior_key = previous.result() if previous else None
    h.update(text)
    key = h.digest()
    prep_ms = (time.monotonic() - start) * 1000
    slot = options.cache / (options.client + ".slot")
    cached = read_object(slot, key)
    if cached is None:
        subprocess.run([driver, *args, "-o", obj], cwd=root, input=text, check=True)
        data = obj.read_bytes()
    else:
        data = cached
    decision = dict(phase="link", reused=cached is not None, key=key.hex(), object=digest(data),
                    archive=archive, prepMs=prep_ms)
    # Preserve all original optimization flags at link time too.
    if link:
        link_key = [key.hex(), decision["object"], archive]
        if cached is not None and prior_key == link_key:
            return dict(decision, link_reuse="hit")
    if cached is not None:
        obj.write_bytes(data)
    if link:
        decision["link_reuse"] = link.run(link_key)
    else:
        subprocess.run(command, cwd=work, check=True)
    if cached is None:
        options.cache.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=options.cache) as tmp:
            new = Path(tmp) / "record"
            new.write_bytes(key + hashlib.sha256(key + data).digest() + data)
            os.replace(new, slot)
    os.replace(exe, output)
    return decision


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", choices=["slime-import", "test-workers", "lens"])
    parser.add_argument("out", type=Path)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    parser.add_argument("--cache", type=Path)
    parser.add_argument("--reuse-link", action="store_true",
                        help="verify local linker inputs and the previous executable before relinking")
    options = parser.parse_args()
    options.out = options.out.resolve()
    private = options.out / ".slime-native"
    options.cache = options.cache or private / "clients"
    with (private / "writer.lock").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if any(os.path.lexists(private / name) for name in ("pending", "binary-pending")):
            raise ValueError("unfinished publication, run slime build to recover before linking")
        with tempfile.TemporaryDirectory(prefix="client-", dir=private) as tmp:
            print(json.dumps(build(options, Path(tmp))))


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stderr:
            sys.stderr.buffer.write(error.stderr)
        sys.exit(error.returncode if error.returncode > 0 else 1)
    except (OSError, KeyError, ValueError) as error:
        sys.exit(f"native host build failed: {error}")
