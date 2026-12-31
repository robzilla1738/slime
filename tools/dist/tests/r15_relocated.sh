#!/usr/bin/env bash
# A relocated consumer must work through a path alias without rewriting its locks.
set -euo pipefail
repo=$(git rev-parse --show-toplevel)
revision=$(git -C "$repo" rev-parse HEAD)
bin=${1:?absolute compiler path}
[[ $bin == /* && -x $bin ]]
stage=$(mktemp -d "${TMPDIR:-/tmp}/slime-r15.XXXXXXXX")
export HOME="$stage/clean home" SLIME_CACHE_DIR="$stage/cold cache"
mkdir -p "$HOME" "$stage/λ workspace"
# Enumerate and stage the same committed tree, including package fixtures.
git -C "$repo" archive "$revision" | tar -xf - -C "$stage/λ workspace"
ln -s "$stage/λ workspace" "$stage/consumer"
cd "$stage"
python3 -B - "$bin" "$repo" "$revision" <<'PY'
from pathlib import Path
import subprocess
import sys

compiler, repo, revision = sys.argv[1:]
files = subprocess.check_output(["git", "-C", repo, "ls-tree", "-rz", "--name-only", revision])
locks = [Path("consumer", p) for p in files.decode().split("\0") if Path(p).name == "slime.lock"]
before = {lock: lock.read_bytes() for lock in locks}
# The restore golden ships a local registry and a signed pin, without a
# vendored dependency. Prove a cold restore preserves the original lock.
fixture = Path("consumer/crates/slime-cli/tests/golden/commands/restore/fixtures")
cold = subprocess.run([compiler, "check", ".", "--offline", "--locked"], cwd=fixture,
                      text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
if cold.returncode == 0 or "E0202" not in cold.stdout or "helper_pkg" not in cold.stdout:
    sys.exit(f"expected a missing helper_pkg before restore: {cold.stdout}")
subprocess.run([compiler, "restore", "helper_pkg"], cwd=fixture, check=True)
for lock in locks:
    subprocess.run([compiler, "check", lock.parent, "--offline", "--locked"], check=True)
if not locks or before != {lock: lock.read_bytes() for lock in locks}:
    sys.exit("empty lock set or changed lock bytes")
print("Immutable relocated locks:", len(locks))
PY
"$bin" new dispatch_app --template dispatch
"$bin" build dispatch_app/apps/dispatch/server --offline --release --out "λ workspace/output folder"
test -n "$(find "λ workspace/output folder" -type f -print -quit)"
