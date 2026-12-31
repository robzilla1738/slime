#!/usr/bin/env bash
# Compiler-verifies every ```slime fenced code block in skills/slime/SKILL.md
# and docs/spec/*.md against the real `slime` CLI (100% offline & deterministic).
#
# Fence annotations:
#   ```slime                       -> must pass `slime check --json`
#   ```slime,check                 -> must pass `slime check --json`
#   ```slime,run                   -> must pass `slime check --json` AND `slime test`/`slime run`
#   ```slime,pkg                   -> multi-file package (`// === file: <rel> ===` sections) verified via `slime check` (+ `slime test --backend vm` / `slime run --backend vm --no-record` when present)
#   ```slime,compile_fail(CODE)    -> must fail `slime check --json` with CODE (comma-separated allowed)
#   ```slime,ignore                -> allowed ONLY in docs/spec/*.md for syntax grammar fragments
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT"

SLIME_BIN="${SLIME_BIN:-$ROOT/target/debug/slime}"
if [ -z "${SLIME_BIN_PREBUILT:-}" ] && [ "$SLIME_BIN" = "$ROOT/target/debug/slime" ]; then
  cargo --offline build --quiet -p slime-cli --bin slime
fi

if [ ! -x "$SLIME_BIN" ]; then
  echo "ERROR: slime binary not executable: $SLIME_BIN" >&2
  exit 1
fi

python3 - "$ROOT" "$SLIME_BIN" << 'PY'
import glob
import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap

root = sys.argv[1]
slime_bin = sys.argv[2]

files = [os.path.join(root, "skills/slime/SKILL.md")]
files.extend(sorted(glob.glob(os.path.join(root, "docs/spec/*.md"))))
files.extend(sorted(glob.glob(os.path.join(root, "docs/spec/reference/*.md"))))
files.extend(sorted(glob.glob(os.path.join(root, "docs/spec/generated/*.md"))))
files.extend(sorted(glob.glob(os.path.join(root, "docs/book/*.md"))))

# All code blocks in skills/slime/SKILL.md and docs/spec/*.md are verified directly;
# zero legacy unannotated fragments remain.
LEGACY_SPEC_FRAGMENTS = set()
LEGACY_SPEC_FIRST_LINE_COUNTS = {}

FENCE_RE = re.compile(r"^[ \t]*```(slime[^\n]*)\n(.*?)^[ \t]*```[ \t]*$", re.M | re.S)

counts = {"check": 0, "run": 0, "pkg": 0, "compile_fail": 0, "ignore": 0, "legacy_fragment": 0}
failures = []
legacy_seen = {}


def parse_info(info: str):
    info = info.strip()
    if info in ("slime", "slime,check"):
        return ("check", [])
    if info == "slime,run":
        return ("run", [])
    if info == "slime,pkg":
        return ("pkg", [])
    if info == "slime,ignore":
        return ("ignore", [])
    m = re.fullmatch(r"slime,compile_fail\(([A-Z0-9_,]+)\)", info)
    if m:
        codes = [c.strip() for c in m.group(1).split(",") if c.strip()]
        if codes:
            return ("compile_fail", codes)
    return ("invalid", [info])


def run_slime(args):
    return subprocess.run(
        [slime_bin, *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def extract_codes(stdout: str):
    codes = set()
    try:
        payload = json.loads(stdout)
    except json.JSONDecodeError:
        return codes, None
    diags = payload if isinstance(payload, list) else payload.get("diagnostics", []) if isinstance(payload, dict) else []
    for d in diags:
        if isinstance(d, dict) and d.get("code"):
            codes.add(str(d["code"]))
    return codes, payload


with tempfile.TemporaryDirectory(prefix="slime-docblocks-") as tmp:
    block_idx = 0
    for path in files:
        rel = os.path.relpath(path, root).replace(os.sep, "/")
        is_skill = rel == "skills/slime/SKILL.md"
        if not os.path.isfile(path):
            failures.append(f"{rel}: file not found")
            continue
        text = open(path, encoding="utf-8").read()
        for match in FENCE_RE.finditer(text):
            block_idx += 1
            info = match.group(1).strip()
            code = textwrap.dedent(match.group(2))
            line_no = text[: match.start()].count("\n") + 1
            label = f"{rel}:{line_no} ({info})"
            mode, expected_codes = parse_info(info)

            if mode == "invalid":
                failures.append(f"{label}: invalid fence annotation `{info}`")
                continue

            if mode == "ignore":
                if is_skill:
                    failures.append(f"{label}: `slime,ignore` is forbidden in {rel}")
                    continue
                counts["ignore"] += 1
                continue

            if mode == "pkg":
                pkg_dir = os.path.join(tmp, f"pkg_{block_idx}")
                os.makedirs(pkg_dir, exist_ok=True)
                parts = re.split(r"^//\s*===\s*file:\s*([^\n=]+?)\s*===\s*$", code, flags=re.M)
                if len(parts) < 3 or parts[0].strip():
                    failures.append(f"{label}: `slime,pkg` block must start with `// === file: <relative-path> ===`")
                    continue
                for pi in range(1, len(parts), 2):
                    rel_f = os.path.normpath(parts[pi].strip())
                    if os.path.isabs(rel_f) or rel_f.startswith(".."):
                        failures.append(f"{label}: invalid relative file path `{parts[pi].strip()}`")
                        rel_f = None
                        break
                    full_f = os.path.join(pkg_dir, rel_f)
                    os.makedirs(os.path.dirname(full_f), exist_ok=True)
                    with open(full_f, "w", encoding="utf-8") as fh:
                        fh.write(parts[pi + 1].lstrip("\n"))
                if rel_f is None:
                    continue
                check_res = run_slime(["check", pkg_dir, "--json"])
                if check_res.returncode != 0:
                    failures.append(
                        f"{label}: package `slime check` failed (exit {check_res.returncode})\n"
                        f"  stdout: {check_res.stdout.strip()}\n  stderr: {check_res.stderr.strip()}"
                    )
                    continue
                manifest_path = os.path.join(pkg_dir, "slime.toml")
                manifest_txt = open(manifest_path, encoding="utf-8").read() if os.path.isfile(manifest_path) else ""
                has_pkg_test = False
                for dp, _, fns in os.walk(pkg_dir):
                    for fn in fns:
                        if fn.endswith(".slime"):
                            txt = open(os.path.join(dp, fn), encoding="utf-8").read()
                            if re.search(r'^\s*test\s+"', txt, re.M):
                                has_pkg_test = True
                                break
                    if has_pkg_test:
                        break
                if has_pkg_test:
                    test_res = run_slime(["test", pkg_dir, "--backend", "vm", "--json"])
                    if test_res.returncode != 0:
                        failures.append(
                            f"{label}: package `slime test --backend vm` failed (exit {test_res.returncode})\n"
                            f"  stdout: {test_res.stdout.strip()}\n  stderr: {test_res.stderr.strip()}"
                        )
                        continue
                if "[[bin]]" in manifest_txt:
                    run_res = run_slime(["run", pkg_dir, "--backend", "vm", "--no-record"])
                    if run_res.returncode != 0:
                        failures.append(
                            f"{label}: package `slime run --backend vm --no-record` failed (exit {run_res.returncode})\n"
                            f"  stdout: {run_res.stdout.strip()}\n  stderr: {run_res.stderr.strip()}"
                        )
                        continue
                counts["pkg"] += 1
                continue

            src_path = os.path.join(tmp, f"block_{block_idx}.slime")
            with open(src_path, "w", encoding="utf-8") as fh:
                fh.write(code)

            first_line = next((l.strip() for l in code.splitlines() if l.strip()), "")
            legacy_key = (rel, first_line)
            is_legacy = (not is_skill) and (legacy_key in LEGACY_SPEC_FRAGMENTS) and mode == "check"

            check_res = run_slime(["check", src_path, "--json"])
            emitted_codes, _ = extract_codes(check_res.stdout)

            if is_legacy:
                legacy_seen[legacy_key] = legacy_seen.get(legacy_key, 0) + 1
                if check_res.returncode == 0:
                    failures.append(
                        f"{label}: legacy allowlisted fragment now passes `slime check`; remove it from LEGACY_SPEC_FRAGMENTS"
                    )
                    continue
                counts["legacy_fragment"] += 1
                continue

            if mode == "check":
                if check_res.returncode != 0:
                    failures.append(
                        f"{label}: expected `slime check` success (exit 0), got {check_res.returncode}\n"
                        f"  stdout: {check_res.stdout.strip()}\n  stderr: {check_res.stderr.strip()}"
                    )
                    continue
                counts["check"] += 1
            elif mode == "compile_fail":
                if check_res.returncode == 0:
                    failures.append(
                        f"{label}: expected failure with {expected_codes}, but `slime check` succeeded"
                    )
                    continue
                missing = [c for c in expected_codes if c not in emitted_codes]
                if missing:
                    failures.append(
                        f"{label}: expected diagnostic code(s) {expected_codes}, got {sorted(emitted_codes)}\n"
                        f"  stdout: {check_res.stdout.strip()}\n  stderr: {check_res.stderr.strip()}"
                    )
                    continue
                counts["compile_fail"] += 1
            elif mode == "run":
                if check_res.returncode != 0:
                    failures.append(
                        f"{label}: `slime check` failed (exit {check_res.returncode})\n"
                        f"  stdout: {check_res.stdout.strip()}\n  stderr: {check_res.stderr.strip()}"
                    )
                    continue
                has_test = bool(re.search(r'^\s*test\s+"', code, re.M))
                has_main = bool(re.search(r'^\s*(?:pub\s+)?fn\s+main\s*\(', code, re.M))
                if has_test:
                    exec_res = run_slime(["test", src_path, "--json"])
                elif has_main:
                    exec_res = run_slime(["run", src_path, "--backend", "vm", "--json"])
                else:
                    failures.append(
                        f"{label}: `slime,run` block must define either a `test \"...\"` block or `fn main()`"
                    )
                    continue
                if exec_res.returncode != 0:
                    failures.append(
                        f"{label}: execution failed (exit {exec_res.returncode})\n"
                        f"  stdout: {exec_res.stdout.strip()}\n  stderr: {exec_res.stderr.strip()}"
                    )
                    continue
                counts["run"] += 1

for key in sorted(LEGACY_SPEC_FRAGMENTS):
    expected_n = LEGACY_SPEC_FIRST_LINE_COUNTS.get(key, 1)
    actual_n = legacy_seen.get(key, 0)
    if actual_n != expected_n:
        failures.append(
            f"stale LEGACY_SPEC_FRAGMENTS entry {key}: expected {expected_n} match(es), saw {actual_n}"
        )

if failures:
    print("FAIL: doc codeblock verification failed:", file=sys.stderr)
    for f in failures:
        print(f"  - {f}", file=sys.stderr)
    sys.exit(1)

print(
    f"OK: verified {sum(counts.values())} slime code blocks "
    f"(check={counts['check']}, run={counts['run']}, pkg={counts['pkg']}, compile_fail={counts['compile_fail']}, "
    f"ignore={counts['ignore']}, legacy_spec_fragments={counts['legacy_fragment']})"
)
PY
