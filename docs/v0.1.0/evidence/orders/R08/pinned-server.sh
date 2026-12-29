#!/usr/bin/env bash
set -euo pipefail
exec taskset -c "${R08_CPUS:?}" "${R08_SERVER:?}" "$@"
