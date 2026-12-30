"""Deterministic parser, formatter and check crash/idempotence fuzzer.

Runs the built Slime CLI as a process boundary over repository corpus files,
token soup and byte/string mutations. Any nonzero-signal exit, panic text,
timeout, formatter non-idempotence or check change after formatting is a
failure; the failing input is minimized with delta debugging and saved.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import shutil
import sys
import tempfile
from pathlib import Path

from common import run, sha256_file, shrink_text, write_json

TOKENS = [
    "fn", "struct", "enum", "trait", "impl", "capability", "mod", "use", "pub", "let", "mut",
    "take", "const", "type", "extern", "test", "if", "else", "match", "for", "in", "while",
    "loop", "break", "continue", "return", "assert", "where", "uses", "with", "self", "Self",
    "true", "false", "x", "Foo", "_", "(", ")", "{", "}", "[", "]", "<", ">", "<<", ">>", "<=",
    ">=", "==", "!=", "=", "+=", ".", "..", "..=", ",", ";", ":", "::", "->", "=>", "@", "@!",
    "?", "+", "-", "*", "/", "%", "!", "~", "&", "&&", "|", "||", "^", "0", "1.5f32", "0xff",
    "\"s\"", "r#\"raw\"#", "'a'", "\n", "// c\n", "/* c */", "\"\\u{1F600}\"", "é", "😀",
]


def collect_corpus(repo: Path) -> list[Path]:
    excluded = ("target/", "docs/v0.1.0/evidence/0.0.10/check-only/")
    files = []
    for path in sorted(repo.rglob("*.slime")):
        if not path.is_file():
            continue
        rel = path.relative_to(repo).as_posix()
        if any(rel.startswith(prefix) or f"/{prefix}" in rel for prefix in excluded):
            continue
        if path.stat().st_size <= 256 * 1024:
            files.append(path)
    return files


def next_u64(state: int) -> tuple[int, int]:
    state ^= (state << 13) & ((1 << 64) - 1)
    state ^= state >> 7
    state ^= (state << 17) & ((1 << 64) - 1)
    return state, state


def make_inputs(repo: Path, corpus: list[Path], count: int, seed: int) -> list[tuple[str, str]]:
    state = seed & ((1 << 64) - 1)
    corpus_texts = []
    for path in corpus:
        try:
            corpus_texts.append(path.read_text(encoding="utf-8"))
        except UnicodeDecodeError:
            continue
    inputs = []
    for index in range(count):
        state, value = next_u64(state)
        mode = index % 3
        if mode == 0 or not corpus_texts:
            state, length = next_u64(state)
            length %= 28
            pieces = []
            for _ in range(length):
                state, value = next_u64(state)
                pieces.append(TOKENS[value % len(TOKENS)])
            text = " ".join(pieces)
            inputs.append((f"soup-{index}", text))
        elif mode == 1:
            state, value = next_u64(state)
            base = corpus_texts[value % len(corpus_texts)]
            text = base
            state, edits = next_u64(state)
            edits = 1 + (edits % 4)
            for _ in range(edits):
                state, value = next_u64(state)
                if not text:
                    break
                pos = value % len(text)
                op = value % 4
                if op == 0:
                    end = min(len(text), pos + 1 + (value % 6))
                    text = text[:pos] + text[end:]
                elif op == 1:
                    state, value = next_u64(state)
                    text = text[:pos] + TOKENS[value % len(TOKENS)] + text[pos:]
                elif op == 2:
                    end = min(len(text), pos + 1 + (value % 4))
                    state, value = next_u64(state)
                    text = text[:pos] + TOKENS[value % len(TOKENS)] + text[end:]
                else:
                    state, value = next_u64(state)
                    text = text + TOKENS[value % len(TOKENS)]
            inputs.append((f"mut-{index}", text))
        else:
            state, value = next_u64(state)
            base = corpus_texts[value % len(corpus_texts)]
            text = base
            state, edits = next_u64(state)
            edits = 1 + (edits % 3)
            for _ in range(edits):
                state, value = next_u64(state)
                if not text:
                    break
                pos = value % len(text)
                start = max(0, pos - 1)
                end = min(len(text), pos + 1 + (value % 5))
                state, value = next_u64(state)
                replacement = ("", TOKENS[value % len(TOKENS)], "\n", "(", ")")[value % 5]
                text = text[:start] + replacement + text[end:]
            inputs.append((f"repl-{index}", text))
    return inputs


def not_crash(result) -> bool:
    if result.timed_out or result.exit_code < 0 or result.exit_code >= 128:
        return False
    combined = result.stdout + result.stderr
    return "panicked at" not in combined and "stack overflow" not in combined


def evaluate_case(slime: str, text: str, timeout: float, work_root: Path) -> dict:
    with tempfile.TemporaryDirectory(dir=work_root, prefix="case-") as tmp:
        path = Path(tmp) / "case.slime"
        path.write_text(text, encoding="utf-8")
        check = run([slime, "check", "--json", str(path)], timeout=timeout)
        if not not_crash(check):
            return {"ok": False, "kind": "check-crash", "detail": (check.stderr or check.stdout)[:400]}
        before_ok = check.exit_code == 0
        check_out_before = check.stdout if before_ok else ""
        fmt = run([slime, "fmt", str(path)], timeout=timeout)
        if not not_crash(fmt):
            return {"ok": False, "kind": "fmt-crash", "detail": (fmt.stderr or fmt.stdout)[:400]}
        if fmt.exit_code == 0:
            formatted = path.read_bytes()
            second = run([slime, "fmt", str(path)], timeout=timeout)
            if not not_crash(second):
                return {"ok": False, "kind": "fmt-crash", "detail": (second.stderr or second.stdout)[:400]}
            if second.exit_code != 0 or path.read_bytes() != formatted:
                return {"ok": False, "kind": "format-not-idempotent", "detail": "second fmt changed bytes"}
            fmt_check = run([slime, "fmt", "--check", str(path)], timeout=timeout)
            if not not_crash(fmt_check) or fmt_check.exit_code != 0:
                return {"ok": False, "kind": "fmt-check-failed",
                        "detail": (fmt_check.stderr or fmt_check.stdout)[:400]}
            if before_ok:
                after = run([slime, "check", "--json", str(path)], timeout=timeout)
                if not not_crash(after):
                    return {"ok": False, "kind": "check-crash", "detail": (after.stderr or after.stdout)[:400]}
                if after.exit_code != 0:
                    return {"ok": False, "kind": "format-breaks-check",
                            "detail": (after.stderr or after.stdout)[:400]}
    return {"ok": True}


def check_reproduces(slime: str, kind: str, text: str, timeout: float, work_root: Path) -> bool:
    result = evaluate_case(slime, text, timeout, work_root)
    return not result["ok"] and result["kind"] == kind


def shrink_failure(slime: str, kind: str, text: str, timeout: float, work_root: Path) -> tuple[str, int]:
    return shrink_text(text, lambda candidate: check_reproduces(slime, kind, candidate, timeout, work_root))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--count", type=int, default=1500)
    parser.add_argument("--seed", type=int, default=20261229)
    parser.add_argument("--workers", type=int, default=8)
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--corpus-sweep", action="store_true")
    args = parser.parse_args(argv)

    slime = str(Path(args.slime).resolve())
    repo = Path(args.repo).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    work = out / "work"
    work.mkdir(exist_ok=True)
    corpus = collect_corpus(repo)
    failures_dir = out / "failures"
    if failures_dir.exists():
        shutil.rmtree(failures_dir)
    failures_dir.mkdir()

    corpus_results = []
    if args.corpus_sweep:
        def check_file(path: Path) -> dict:
            text = path.read_text(encoding="utf-8", errors="replace")
            result = evaluate_case(slime, text, args.timeout, work)
            return {"file": path.relative_to(repo).as_posix(), "ok": result["ok"], "kind": result.get("kind")}
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
            corpus_results = list(pool.map(check_file, corpus))
    corpus_failures = [row for row in corpus_results if not row["ok"]]

    inputs = make_inputs(repo, corpus, args.count, args.seed)
    def run_one(item):
        name, text = item
        return name, text, evaluate_case(slime, text, args.timeout, work)
    failures = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        for name, text, result in pool.map(run_one, inputs):
            if not result["ok"]:
                failures.append((name, text, result))
    for index, (name, text, result) in enumerate(failures[:10], 1):
        minimized, attempts = shrink_failure(slime, result["kind"], text, args.timeout, work)
        target = failures_dir / f"fail-{index:02d}-{name}.slime"
        target.write_text(minimized, encoding="utf-8")
        write_json(failures_dir / f"fail-{index:02d}-{name}.json", {
            "name": name, "kind": result["kind"], "detail": result["detail"],
            "original_bytes": len(text.encode("utf-8")),
            "minimized_bytes": len(minimized.encode("utf-8")),
            "shrink_attempts": attempts, "minimized_sha256": sha256_file(target),
        })
    shutil.rmtree(work, ignore_errors=True)
    report = {
        "command": "parser_format_fuzz",
        "slime": slime,
        "slime_sha256": sha256_file(slime),
        "repo_head": run(["git", "-C", str(repo), "rev-parse", "HEAD"]).stdout.strip(),
        "seed": args.seed,
        "count": args.count,
        "workers": args.workers,
        "corpus_files": len(corpus),
        "corpus_checked": len(corpus_results),
        "corpus_failures": corpus_failures[:10],
        "mutated_failures": len(failures),
        "failures": [{"name": n, "kind": r["kind"], "detail": r["detail"]} for n, _, r in failures[:10]],
        "ok": not failures and not corpus_failures,
    }
    write_json(out / "report.json", report)
    print(f"parser/format fuzz: corpus={len(corpus_results)} mutations={args.count} "
          f"failures={len(failures)} corpus_failures={len(corpus_failures)} ok={report['ok']}")
    return 0 if report["ok"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
