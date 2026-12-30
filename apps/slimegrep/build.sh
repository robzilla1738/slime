#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${OUT:-target/slimegrep}
mkdir -p "$out"
case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) echo "slimegrep requires Linux or macOS" >&2; exit 1 ;;
esac
# Compose one trusted native module with the host's dirent layout.
cat apps/slimegrep/{native,"$os",posix,search,regex,main}.slime > "$out/slimegrep.slime"
"${SLIME:-target/release/slime}" build "$out/slimegrep.slime" --target native --release \
    --opt speed --target-cpu "${CPU:-native}" -o "$out/bin" "$@"
