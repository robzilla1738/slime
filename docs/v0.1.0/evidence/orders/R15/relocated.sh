#!/usr/bin/env bash
# A relocated consumer must work through a path alias without rewriting its locks.
set -euo pipefail
repo=$(git rev-parse --show-toplevel)
bin=${1:?absolute compiler path}
[[ $bin == /* && -x $bin ]]
stage=$(mktemp -d "${TMPDIR:-/tmp}/slime-r15.XXXXXXXX")
export HOME="$stage/clean home" SLIME_CACHE_DIR="$stage/cold cache"
mkdir -p "$HOME" "$stage/λ workspace"
git -C "$repo" archive HEAD apps packages examples std tools | tar -xf - -C "$stage/λ workspace"
ln -s "$stage/λ workspace" "$stage/consumer"
cd "$stage"
python3 -B - "$bin" "$repo" <<'PY'
from pathlib import Path
import subprocess
import sys

compiler, repo = sys.argv[1:]
files = subprocess.check_output(["git", "-C", repo, "ls-files", "-z", "*slime.lock"])
locks = [Path("consumer", p) for p in files.decode().split("\0") if p]
before = {lock: lock.read_bytes() for lock in locks}
for lock in locks:
    subprocess.run([compiler, "check", lock.parent, "--offline", "--locked"], check=True)
if not locks or before != {lock: lock.read_bytes() for lock in locks}:
    sys.exit("empty lock set or changed lock bytes")
print("Immutable relocated locks:", len(locks))
PY
"$bin" new dispatch_app --template dispatch
"$bin" build dispatch_app/apps/dispatch/server --offline --release --out "λ workspace/output folder"
test -n "$(find "λ workspace/output folder" -type f -print -quit)"
