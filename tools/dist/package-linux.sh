#!/usr/bin/env bash
# Produce a relocatable Linux x86-64 offline SDK from a pinned git tree.
set -euo pipefail
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Linux x86_64 required' >&2; exit 2; }
exec "$(cd "$(dirname "$0")" && pwd)/package-kit.sh"
