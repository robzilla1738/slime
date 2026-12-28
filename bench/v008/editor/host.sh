#!/usr/bin/env bash
# Run the real editor API against a temporary generated fixture.
set -euo pipefail
cd "$(dirname "$0")/../../.."
editor="${1:?path to a VS Code compatible executable}"
export SLIME_TEST_BIN="$(node -p 'require("node:path").resolve(process.argv[1])' "${2:-target/debug/slime}")"
work="$(mktemp -d)"
mkdir -p "$work/user/User" "$work/extensions"
printf '{"slime.lsp.enabled":false,"workbench.startupEditor":"none","telemetry.telemetryLevel":"off"}\n' >"$work/user/User/settings.json"
node bench/v008/editor/parity.mjs "$SLIME_TEST_BIN" 2 >"$work/report"
root="$(tail -1 "$work/report" | node -pe 'JSON.parse(require("node:fs").readFileSync(0,"utf8")).root')"
echo "Testing isolated editor at $work"
"$editor" --disable-extensions --disable-updates --skip-welcome --skip-release-notes \
    --user-data-dir="$work/user" --extensions-dir="$work/extensions" \
    --extensionDevelopmentPath="$PWD/editors/vscode-slime" \
    --extensionTestsPath="$PWD/bench/v008/editor/host.cjs" "$root/importer/new"
