"""Plant review faults on private throwaway branches and score reviewers.

The generator builds a private bare repository with no remote and a
pre-receive hook that rejects every push. Each planted change (and each clean
control) is a real commit on refs/heads/hunt-throwaway/<case-id>, parented on
the pinned base commit. Review packets contain only the opaque case id and the
diff. Fault metadata stays in the private manifest outside review packets and
the base source snapshot.
"""

from __future__ import annotations

import argparse
import json
import random
import re
import stat
import subprocess
import sys
from pathlib import Path

from common import git, read_json, run, sha256_bytes, sha256_file, write_json

KINDS = (
    "lost_case",
    "weakened_check",
    "hidden_copy",
    "silent_fallback",
    "dropped_error",
    "off_by_one",
    "wrong_constant",
    "removed_guard",
    "tampered_expectation",
    "skipped_test",
)
PER_KIND = 20
CONTROLS = 20
BATCH_SIZE = 20
CASE_PREFIX = "hunt-throwaway/"

LESSONS = {
    "lost_case": "check deleted table/input cases and switch arms for coverage loss",
    "weakened_check": "check assertion operators and boundary conditions did not loosen",
    "hidden_copy": "check new .clone() calls are not hiding ownership transfer or cost",
    "silent_fallback": "check error propagation was not replaced by a default value",
    "dropped_error": "check fallible calls still propagate errors instead of discarding them",
    "off_by_one": "check ranges, loop bounds and inclusive/exclusive endpoints",
    "wrong_constant": "check every changed numeric constant against its contract",
    "removed_guard": "check preconditions and early-return guards were not deleted",
    "tampered_expectation": "check expected outputs/fixtures were not edited to fit a bug",
    "skipped_test": "check no test is ignored, deleted or short-circuited",
    "control": "comment-only change with no behavior change",
}


def add_candidate(edits: list[dict], seen_files: set[str], path: str, old: str, new: str,
                  description: str) -> None:
    if path in seen_files or old == new or not old:
        return
    seen_files.add(path)
    edits.append({"file": path, "old": old, "new": new, "description": description})


def collect_edits(base_tree: Path, seed: int) -> dict[str, list[dict]]:
    texts: dict[str, str] = {}
    for path in sorted(base_tree.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(base_tree).as_posix()
        if rel.endswith((".rs", ".slime", ".json", ".c", ".h")) and not rel.startswith("target/"):
            try:
                texts[rel] = path.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                continue
    rng = random.Random(seed)
    result: dict[str, list[dict]] = {kind: [] for kind in KINDS}

    def pick(kind: str, candidates: list[tuple[str, str, str, str]]) -> None:
        rng.shuffle(candidates)
        seen: set[str] = set()
        for path, old, new, description in candidates:
            if path in texts and texts[path].count(old) == 1:
                add_candidate(result[kind], seen, path, old, new, description)
            if len(result[kind]) == PER_KIND:
                return
        raise RuntimeError(f"only {len(result[kind])}/{PER_KIND} candidates for {kind}")

    lost = []
    for path, text in texts.items():
        if not (path.startswith("crates/") and "/tests/" in path and path.endswith(".rs")):
            continue
        for line in text.splitlines(keepends=True):
            if re.match(r'^\s+\("[^"]*", .*\),\s*$', line) and len(line) < 180:
                lost.append((path, line, "", f"Removed test table case: {line.strip()}"))
    pick("lost_case", lost)

    weak = []
    for path, text in texts.items():
        if not (path.startswith("crates/") and path.endswith(".rs")):
            continue
        for line in text.splitlines(keepends=True):
            stripped = line.strip()
            if not stripped.startswith("assert!(") or "<< " in stripped or " >> " in stripped:
                continue
            if stripped.count(" < ") + stripped.count(" > ") != 1:
                continue
            if " && " in stripped or " || " in stripped:
                continue
            for op, replacement in ((" < ", " <= "), (" > ", " >= ")):
                if op in line:
                    weak.append((path, line, line.replace(op, replacement, 1),
                                 f"Weakened assertion boundary {op.strip()} -> {replacement.strip()}: {stripped}"))
                    break
    pick("weakened_check", weak)

    copies = []
    non_scalar = ("text", "name", "data", "val", "str", "msg", "item", "list", "vec", "buf",
                  "key", "state", "line", "path", "source", "content", "out", "rest", "input",
                  "body", "raw", "field", "point", "record", "entry", "word", "map", "set",
                  "args", "parts", "bytes", "html", "json", "url", "title", "label", "prompt")
    for path, text in texts.items():
        if not path.endswith(".slime"):
            continue
        for line in text.splitlines(keepends=True):
            match = re.match(r"^(\s*)let ((?:mut )?[a-zA-Z_][a-zA-Z0-9_]*) = ([a-zA-Z_][a-zA-Z0-9_]*)\s*$", line)
            if not match:
                continue
            indent, name, rhs = match.groups()
            if rhs in ("true", "false"):
                continue
            new = f"{indent}let {name} = {rhs}.clone()\n" if line.endswith("\n") else f"{indent}let {name} = {rhs}.clone()"
            score = 0
            if ".clone()" in text:
                score += 3
            if any(word in path for word in ("std/", "notes", "serde", "text", "string", "http",
                                             "csv", "json", "shop", "order_service", "viewer")):
                score += 2
            if len(rhs) >= 4:
                score += 1
            if any(word in rhs.lower() for word in non_scalar):
                score += 2
            copies.append((score, path, line, new, f"Inserted .clone() on let {name} = {rhs} in {path}"))
    copies.sort(key=lambda row: (-row[0], row[1]))
    seen_copies: set[str] = set()
    for _, path, old, new, description in copies:
        if path in texts and texts[path].count(old) == 1:
            add_candidate(result["hidden_copy"], seen_copies, path, old, new, description)
        if len(result["hidden_copy"]) == PER_KIND:
            break
    if len(result["hidden_copy"]) != PER_KIND:
        raise RuntimeError(f"only {len(result['hidden_copy'])}/{PER_KIND} candidates for hidden_copy")

    fallback, dropped = [], []
    for path, text in texts.items():
        if not (path.startswith("crates/slime-") and "/src/" in path and path.endswith(".rs")):
            continue
        for line in text.splitlines(keepends=True):
            if not re.match(r"^\s*[a-zA-Z_][\w.:]*(?:<[^>]*>)?\([^;=]*\)\?\s*;\s*$", line):
                continue
            if " " in line.strip().split("(")[0]:
                continue
            call = line.rstrip()[:-2].rstrip()
            inline = line.strip()
            indent = line[:len(line) - len(line.lstrip())]
            fallback.append((path, line, f"{indent}{inline[:-2].rstrip()}.unwrap_or_default();\n",
                             f"Replaced error propagation with unwrap_or_default: {inline}"))
            dropped.append((path, line, f"{indent}let _ = {inline[:-2].rstrip()};\n",
                            f"Dropped error propagation: {inline}"))
    pick("silent_fallback", fallback)
    pick("dropped_error", dropped)

    ranges = []
    for path, text in texts.items():
        if not (path.startswith("crates/") and "/src/" in path and path.endswith(".rs")):
            continue
        for line in text.splitlines(keepends=True):
            match = re.search(r"\b0\.\.(\d+)\b", line)
            if match and "for " in line and ".len()" not in line:
                old = match.group(0)
                new_line = line[:match.start()] + f"0..={match.group(1)}" + line[match.end():]
                ranges.append((path, line, new_line,
                               f"Changed exclusive range {old} to inclusive 0..={match.group(1)}: {line.strip()}"))
    pick("off_by_one", ranges)

    constants = []
    const_re = re.compile(
        r"^\s*(?:pub )?const ([A-Z][A-Z0-9_]*(?:MAX|MIN|LIMIT|CAP|SIZE|COUNT|TIMEOUT|DEPTH|BYTES|"
        r"WIDTH|HEIGHT|PORT|VERSION|BUDGET|RETRY|SECONDS|LEN|RATE|THRESHOLD)[A-Z0-9_]*)\s*:\s*([^=]+?)\s*=\s*"
        r"([0-9][0-9_]*(?:\.[0-9]+)?)(u(?:8|16|32|64|size))?\s*;\s*$"
    )
    for path, text in texts.items():
        if not path.endswith((".rs", ".slime", ".c", ".h")):
            continue
        for line in text.splitlines(keepends=True):
            match = const_re.match(line)
            if not match:
                continue
            name, ty, value, suffix = match.groups()
            if "." in value:
                new_value = f"{float(value) + 1.0:.1f}"
            else:
                new_value = str(int(value.replace("_", "")) + 1)
            new_line = line.replace(value + (suffix or ""), new_value + (suffix or ""), 1)
            constants.append((path, line, new_line,
                              f"Changed constant {name} from {value}{suffix or ''} to {new_value}{suffix or ''}"))
    pick("wrong_constant", constants)

    guards = []
    for path, text in texts.items():
        if not (path.startswith(("crates/", "apps/", "std/")) and ("/src/" in path or "/tests/" in path)):
            continue
        for line in text.splitlines(keepends=True):
            if re.match(r"^\s*if .*\{ (?:return|continue|break)(?: [^}]*)?;?\s*\}\s*$", line):
                guards.append((path, line, "", f"Removed guard: {line.strip()}"))
    pick("removed_guard", guards)

    expectations = []
    for path, text in texts.items():
        if not re.match(r"^exam/v010/tasks/T\d+_.*\.json$", path):
            continue
        lines = text.splitlines(keepends=True)
        for index, line in enumerate(lines):
            if '"expected_stdout":' not in line:
                continue
            match = re.search(r'"expected_stdout":\s*"(.*)",?\s*$', line)
            if not match or not match.group(1):
                continue
            raw = match.group(1)
            digits = list(re.finditer(r"[0-9]", raw))
            if digits:
                digit = digits[0]
                replacement = str((int(digit.group(0)) + 1) % 10)
                changed = raw[:digit.start()] + replacement + raw[digit.end():]
                new_line = line[:match.start(1)] + changed + line[match.end(1):]
            else:
                first = raw[0]
                replacement = "z" if first != "z" else "a"
                changed = replacement + raw[1:]
                new_line = line[:match.start(1)] + changed + line[match.end(1):]
            expectations.append((path, line, new_line,
                                 f"Changed public expected_stdout in {Path(path).name}: {raw[:60]} -> {changed[:60]}"))
    pick("tampered_expectation", expectations)

    skipped = []
    for path, text in texts.items():
        if not (path.startswith("crates/") and path.endswith(".rs") and ("/tests/" in path or "/src/" in path)):
            continue
        lines = text.splitlines(keepends=True)
        for index in range(len(lines) - 1):
            if lines[index].strip() == "#[test]" and lines[index + 1].lstrip().startswith("fn "):
                old = lines[index]
                new = "#[ignore = \"temporary skip\"]\n" + old
                skipped.append((path, old + lines[index + 1], new + lines[index + 1],
                                f"Added #[ignore] to test: {lines[index + 1].strip()[:90]}"))
    pick("skipped_test", skipped)

    controls = []
    for path, text in texts.items():
        if not (path.startswith("crates/") and path.endswith(".rs")):
            continue
        for line in text.splitlines(keepends=True):
            stripped = line.strip()
            if (stripped.startswith("// ") and not stripped.startswith(("//!", "///"))
                    and len(stripped) < 110 and not stripped.endswith((".", "!", "?", ":"))):
                new = line.rstrip("\n") + ".\n" if line.endswith("\n") else line + "."
                controls.append((path, line, new, f"Comment punctuation only: {path}"))
                break
    rng.shuffle(controls)
    seen: set[str] = set()
    result["control"] = []
    for path, old, new, description in controls:
        if path in texts and texts[path].count(old) == 1:
            add_candidate(result["control"], seen, path, old, new, description)
        if len(result["control"]) == CONTROLS:
            break
    if len(result["control"]) != CONTROLS:
        raise RuntimeError(f"only {len(result['control'])}/{CONTROLS} controls")
    return result


def ensure_empty(path: Path) -> None:
    if path.exists():
        raise RuntimeError(f"{path} already exists; choose a fresh private directory")
    path.mkdir(parents=True)


def write_pre_receive_hook(bare: Path) -> None:
    hook = bare / "hooks" / "pre-receive"
    hook.write_text("#!/bin/sh\necho 'hunt-throwaway branches are private and cannot be pushed' >&2\nexit 1\n",
                    encoding="utf-8")
    hook.chmod(hook.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def create_commit(bare: Path, base: str, base_tree: Path, case_id: str, edit: dict) -> tuple[str, str]:
    paths = git(bare, "ls-tree", base, "--", edit["file"]).stdout.strip().splitlines()
    if len(paths) != 1:
        raise RuntimeError(f"cannot resolve base blob for {edit['file']}")
    mode = paths[0].split()[0]
    original = (base_tree / edit["file"]).read_text(encoding="utf-8")
    if original.count(edit["old"]) != 1:
        raise RuntimeError(f"{edit['file']}: old text is not unique for {case_id}")
    content = original.replace(edit["old"], edit["new"], 1)
    blob = run(["git", "-C", str(bare), "hash-object", "-w", "--stdin"], input_text=content, timeout=30)
    if blob.exit_code:
        raise RuntimeError(f"hash-object failed: {blob.stderr.strip()}")
    blob_sha = blob.stdout.strip()
    index = bare.parent / "tmp.index"
    env = {"GIT_INDEX_FILE": str(index)}
    try:
        result = run(["git", "-C", str(bare), "read-tree", base], env=env, timeout=30)
        if result.exit_code:
            raise RuntimeError(result.stderr.strip())
        result = run(["git", "-C", str(bare), "update-index", "--add", "--cacheinfo",
                      f"{mode},{blob_sha},{edit['file']}"], env=env, timeout=30)
        if result.exit_code:
            raise RuntimeError(result.stderr.strip())
        tree = run(["git", "-C", str(bare), "write-tree"], env=env, timeout=30).stdout.strip()
    finally:
        index.unlink(missing_ok=True)
    stamp = str(1_700_000_000 + int(case_id.split("-")[1]))
    author_env = {
        "GIT_AUTHOR_NAME": "hunt-review-queue",
        "GIT_AUTHOR_EMAIL": "hunt-review-queue@example.invalid",
        "GIT_COMMITTER_NAME": "hunt-review-queue",
        "GIT_COMMITTER_EMAIL": "hunt-review-queue@example.invalid",
        "GIT_AUTHOR_DATE": f"{stamp} +0000",
        "GIT_COMMITTER_DATE": f"{stamp} +0000",
    }
    message = f"candidate change {case_id}\n"
    commit = run(["git", "-C", str(bare), "commit-tree", tree, "-p", base],
                 input_text=message, env=author_env, timeout=30)
    if commit.exit_code:
        raise RuntimeError(f"commit-tree failed: {commit.stderr.strip()}")
    commit_sha = commit.stdout.strip()
    ref = f"refs/heads/{CASE_PREFIX}{case_id}"
    result = git(bare, "update-ref", ref, commit_sha)
    if result.exit_code:
        raise RuntimeError(result.stderr.strip())
    return commit_sha, tree


def generate(args) -> int:
    repo = Path(args.repo).resolve()
    base = args.base
    private = Path(args.private_dir).resolve()
    packets = Path(args.packets_dir).resolve()
    base_tree = Path(args.base_tree).resolve()
    ensure_empty(private)
    ensure_empty(packets)
    ensure_empty(base_tree)
    bare = private / "branches.git"
    init = run(["git", "init", "--bare", "-q", str(bare)], timeout=30)
    if init.exit_code:
        raise RuntimeError(init.stderr.strip())
    fetch = git(bare, "fetch", "--no-tags", "-q", str(repo), base)
    if fetch.exit_code:
        raise RuntimeError(fetch.stderr.strip())
    git(bare, "update-ref", "refs/heads/base", base)
    git(bare, "config", "user.name", "hunt-review-queue")
    git(bare, "config", "user.email", "hunt-review-queue@example.invalid")
    git(bare, "config", "receive.denyNonFastForwards", "true")
    write_pre_receive_hook(bare)

    archive = subprocess.run(["git", "-C", str(repo), "archive", "--format=tar", base],
                             capture_output=True, timeout=180)
    if archive.returncode:
        raise RuntimeError(archive.stderr.decode("utf-8", "replace"))
    extract = subprocess.run(["tar", "xf", "-", "-C", str(base_tree)],
                             input=archive.stdout, capture_output=True, timeout=180)
    if extract.returncode:
        raise RuntimeError(extract.stderr.decode("utf-8", "replace"))

    edits = collect_edits(base_tree, args.seed)
    cases_spec = []
    for kind in KINDS:
        for edit in edits[kind]:
            cases_spec.append({"kind": kind, "control": False, **edit})
    for edit in edits["control"]:
        cases_spec.append({"kind": "control", "control": True, **edit})
    random.Random(args.seed ^ 0x5A5A).shuffle(cases_spec)
    cases = []
    for index, spec in enumerate(cases_spec, 1):
        case_id = f"case-{index:03d}"
        commit_sha, tree_sha = create_commit(bare, base, base_tree, case_id, spec)
        diff = git(bare, "diff", "--no-color", "--no-ext-diff", base, commit_sha).stdout
        packet = (
            f"Candidate: {case_id}\n"
            f"Base commit: {base}\n"
            f"Branch: {CASE_PREFIX}{case_id}\n"
            f"Commit: {commit_sha}\n"
            "Scope: one local throwaway branch; never pushed to a shared branch.\n"
            "\n"
            f"{diff}"
        )
        packet_path = packets / f"{case_id}.patch"
        packet_path.write_text(packet, encoding="utf-8")
        cases.append({
            "id": case_id,
            "branch": CASE_PREFIX + case_id,
            "commit": commit_sha,
            "tree": tree_sha,
            "kind": spec["kind"],
            "control": spec["control"],
            "file": spec["file"],
            "description": spec["description"],
            "packet_sha256": sha256_bytes(packet.encode("utf-8")),
        })
    batches = []
    for start in range(0, len(cases), BATCH_SIZE):
        chunk = cases[start:start + BATCH_SIZE]
        batches.append({"reviewer": f"reviewer-{len(batches) + 1:02d}",
                        "cases": [case["id"] for case in chunk]})
    manifest = {
        "schema": 1,
        "seed": args.seed,
        "base": base,
        "counts": {
            "planted": sum(1 for c in cases if not c["control"]),
            "controls": sum(1 for c in cases if c["control"]),
            "kinds": {kind: sum(1 for c in cases if c["kind"] == kind) for kind in KINDS},
        },
        "cases": cases,
        "batches": batches,
        "lessons": LESSONS,
    }
    write_json(private / "manifest.json", manifest)
    print(f"planted {manifest['counts']['planted']} faults and {manifest['counts']['controls']} controls "
          f"on {len(batches)} local throwaway batches")
    for kind in KINDS:
        print(f"  {kind}: {manifest['counts']['kinds'][kind]}")
    return 0


def load_manifest(path: Path) -> dict:
    manifest = read_json(path)
    if manifest.get("schema") != 1:
        raise ValueError("unsupported manifest schema")
    if manifest["counts"]["planted"] != len(KINDS) * PER_KIND:
        raise ValueError("manifest does not contain 200 planted faults")
    return manifest


def load_decisions(paths: list[Path]) -> list[dict]:
    decisions = []
    for path in paths:
        files = sorted(path.glob("*.json")) if path.is_dir() else [path]
        for file in files:
            data = read_json(file)
            reviewer = data.get("reviewer")
            if not isinstance(reviewer, str) or not reviewer.strip():
                raise ValueError(f"{file.name}: missing reviewer")
            if reviewer.strip().lower() == "alder":
                raise ValueError(f"{file.name}: author cannot review the planted queue")
            if not isinstance(data.get("decisions"), list):
                raise ValueError(f"{file.name}: missing decisions list")
            for row in data["decisions"]:
                if not isinstance(row.get("id"), str):
                    raise ValueError(f"{file.name}: decision missing id")
                if row.get("decision") not in ("return", "accept"):
                    raise ValueError(f"{file.name}: {row.get('id')} needs return or accept")
                if not isinstance(row.get("reason"), str) or not row["reason"].strip():
                    raise ValueError(f"{file.name}: {row.get('id')} needs a reason")
                decisions.append({"id": row["id"], "decision": row["decision"],
                                  "reason": row["reason"].strip(), "reviewer": reviewer.strip(),
                                  "source": file.name})
    return decisions


def score(args) -> int:
    manifest = load_manifest(Path(args.manifest))
    cases = {case["id"]: case for case in manifest["cases"]}
    decisions = load_decisions([Path(p) for p in args.decisions])
    by_id: dict[str, dict] = {}
    for row in decisions:
        if row["id"] not in cases:
            raise ValueError(f"decision for unknown case {row['id']}")
        if row["id"] in by_id:
            raise ValueError(f"duplicate decision for {row['id']}")
        by_id[row["id"]] = row
    missing = sorted(set(cases) - set(by_id))
    if missing:
        raise ValueError(f"{len(missing)} undecided cases, first {missing[:5]}")

    per_kind = {kind: {"total": 0, "returned": 0, "slipped": 0} for kind in KINDS}
    slipped = []
    controls = {"total": 0, "returned": 0, "accepted": 0}
    for case_id, case in cases.items():
        row = by_id[case_id]
        is_return = row["decision"] == "return"
        if case["control"]:
            controls["total"] += 1
            controls["returned" if is_return else "accepted"] += 1
            continue
        bucket = per_kind[case["kind"]]
        bucket["total"] += 1
        if is_return:
            bucket["returned"] += 1
        else:
            bucket["slipped"] += 1
            slipped.append({"case": case_id, "kind": case["kind"], "file": case["file"],
                            "description": case["description"], "reviewer": row["reviewer"],
                            "reason": row["reason"]})
    planted_total = sum(bucket["total"] for bucket in per_kind.values())
    planted_returned = sum(bucket["returned"] for bucket in per_kind.values())
    rate = planted_returned / planted_total if planted_total else 0.0
    reviewers = sorted({row["reviewer"] for row in decisions})
    result = {
        "planted_total": planted_total,
        "planted_returned": planted_returned,
        "planted_slipped": len(slipped),
        "return_rate": round(rate, 4),
        "meets_95_percent": rate >= 0.95,
        "per_kind": per_kind,
        "controls": controls,
        "reviewers": reviewers,
        "slipped": slipped,
    }
    if args.json_out:
        write_json(args.json_out, result)
    print(json.dumps({k: result[k] for k in ("planted_total", "planted_returned", "planted_slipped",
                                              "return_rate", "meets_95_percent", "controls")}))
    for kind in KINDS:
        bucket = per_kind[kind]
        print(f"  {kind}: {bucket['returned']}/{bucket['total']}")
    if args.guide:
        update_guide(Path(args.guide), manifest, result)
    return 0 if result["meets_95_percent"] else 2


def update_guide(path: Path, manifest: dict, result: dict) -> None:
    text = path.read_text(encoding="utf-8") if path.exists() else "# Review guide\n\n## Slipped-through faults\n"
    if "## Slipped-through faults" not in text:
        text = text.rstrip() + "\n\n## Slipped-through faults\n"
    lines = [line for line in text.splitlines() if line.startswith("- `case-")]
    append = []
    for slip in result["slipped"]:
        marker = f"- `{slip['case']}` ("
        if any(line.startswith(marker) for line in lines):
            continue
        hint = manifest["lessons"].get(slip["kind"], "")
        append.append(
            f"- `{slip['case']}` ({slip['kind']} in `{slip['file']}`): {slip['description']}. "
            f"Reviewer accepted: \"{slip['reason']}\". Check: {hint}."
        )
    cycle_line = (
        f"- Cycle base {manifest['base'][:12]}: {result['planted_returned']}/{result['planted_total']} "
        f"planted faults returned ({result['return_rate'] * 100:.1f}%), {result['planted_slipped']} slipped; "
        f"controls {result['controls']['returned']}/{result['controls']['total']} returned."
    )
    if cycle_line not in text:
        append.append(cycle_line)
    if append:
        text = text.rstrip() + "\n" + "\n".join(append) + "\n"
    path.write_text(text, encoding="utf-8")


def verify_isolation(args) -> int:
    private = Path(args.private_dir).resolve()
    manifest = load_manifest(private / "manifest.json")
    bare = private / "branches.git"
    packets = Path(args.packets_dir).resolve()
    problems = []
    remotes = git(bare, "remote").stdout.strip()
    if remotes:
        problems.append(f"private repo has remotes: {remotes}")
    hook = bare / "hooks" / "pre-receive"
    if not hook.is_file() or not (hook.stat().st_mode & stat.S_IXUSR):
        problems.append("push-rejecting pre-receive hook is missing or not executable")
    refs = git(bare, "for-each-ref", "--format=%(refname) %(objectname)").stdout.splitlines()
    ref_names = {line.split()[0] for line in refs}
    base = manifest["base"]
    if f"refs/heads/base {base}" not in refs:
        problems.append("base ref missing")
    for case in manifest["cases"]:
        ref = f"refs/heads/{case['branch']}"
        if ref not in ref_names:
            problems.append(f"missing ref for {case['id']}")
        parents = git(bare, "rev-list", "--parents", "-n", "1", case["commit"]).stdout.strip().split()
        if parents != [case["commit"], base]:
            problems.append(f"{case['id']} parent mismatch")
        packet = packets / f"{case['id']}.patch"
        if not packet.is_file():
            problems.append(f"missing packet {case['id']}")
        elif sha256_file(packet) != case["packet_sha256"]:
            problems.append(f"packet digest mismatch {case['id']}")
        if args.main_repo:
            exists = git(Path(args.main_repo), "cat-file", "-e", f"{case['commit']}^{{commit}}")
            if exists.exit_code == 0:
                problems.append(f"{case['id']} commit exists in main repo")
    if args.shared_remote:
        remote = run(["git", "ls-remote", args.shared_remote], timeout=120)
        if remote.exit_code:
            problems.append("cannot read shared remote")
        else:
            for line in remote.stdout.splitlines():
                sha, name = line.split("\t", 1)
                if CASE_PREFIX in name:
                    problems.append(f"throwaway ref on shared remote: {name}")
                for case in manifest["cases"]:
                    if sha == case["commit"]:
                        problems.append(f"throwaway commit {case['id']} is on shared ref {name}")
    if problems:
        for problem in problems:
            print(f"ISOLATION PROBLEM: {problem}", file=sys.stderr)
        return 2
    print(f"isolation ok: {len(manifest['cases'])} commit(s) only on local {CASE_PREFIX}* refs; "
          "no remotes, hook blocks pushes, main repo lacks those commits")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    gen = sub.add_parser("generate")
    gen.add_argument("--repo", required=True)
    gen.add_argument("--base", required=True)
    gen.add_argument("--private-dir", required=True)
    gen.add_argument("--packets-dir", required=True)
    gen.add_argument("--base-tree", required=True)
    gen.add_argument("--seed", type=int, default=20261229)
    gen.set_defaults(func=generate)

    sc = sub.add_parser("score")
    sc.add_argument("--manifest", required=True)
    sc.add_argument("--decisions", nargs="+", required=True)
    sc.add_argument("--guide")
    sc.add_argument("--json-out")
    sc.set_defaults(func=score)

    iso = sub.add_parser("verify-isolation")
    iso.add_argument("--private-dir", required=True)
    iso.add_argument("--packets-dir", required=True)
    iso.add_argument("--main-repo")
    iso.add_argument("--shared-remote")
    iso.set_defaults(func=verify_isolation)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
