#!/usr/bin/env bash
# Produce a relocatable macOS ARM64 offline SDK from a pinned git tree.
set -euo pipefail
[[ $(uname -sm) == 'Darwin arm64' ]] || { echo 'Darwin arm64 required' >&2; exit 2; }
exec "$(cd "$(dirname "$0")" && pwd)/package-kit.sh"
