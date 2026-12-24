#!/usr/bin/env bash
# Run after verifying the archive digest, from any working directory.
set -euo pipefail
prefix=$(cd "$(dirname "$0")/.." && pwd)
(cd "$prefix" && sha256sum --check --quiet files.sha256)
for command in clang clang++ ar wasm-ld node tar; do
    command -v "$command" >/dev/null || { echo "Missing $command" >&2; exit 1; }
done
node -e 'if (Number(process.versions.node.split(".")[0]) < 18) throw Error("Node 18 or newer required")'
"$prefix/bin/slime" --version
"$prefix/bin/slime-lens" verify
clang --version | head -1
wasm-ld --version
node --version
printf 'Verified %s\n' "$prefix"
