"""Crash sweep over repository Slime files, synthetic adversarial inputs and
CLI error boundaries. A signal exit, Rust panic, stack overflow or timeout is
a failure; ordinary diagnostics exits are recorded but not failures.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import sys
from pathlib import Path

from common import run, sha256_file, write_json

EXCLUDED_PREFIXES = ("target/", "docs/v0.1.0/evidence/0.0.10/check-only/")


def is_crash(result) -> bool:
    if result.timed_out or result.exit_code < 0 or result.exit_code >= 128:
        return True
    combined = result.stdout + result.stderr
    return any(token in combined for token in ("panicked at", "stack overflow", "fatal runtime error"))


def corpus_files(repo: Path) -> list[Path]:
    files = []
    for path in sorted(repo.rglob("*.slime")):
        if not path.is_file():
            continue
        rel = path.relative_to(repo).as_posix()
        if any(rel.startswith(prefix) or f"/{prefix}" in rel for prefix in EXCLUDED_PREFIXES):
            continue
        if path.stat().st_size <= 512 * 1024:
            files.append(path)
    return files


def synthetic_inputs() -> list[tuple[str, bytes]]:
    deep = "fn f() { " + "(" * 4000 + "1" + ")" * 4000 + " }\n"
    soup = " ".join(["fn", "let", "{", "}", "(", ")", "<", ">", "match", "if", "else"] * 800)
    long_line = "fn main() { let x = \"" + "a" * 100_000 + "\" }\n"
    nested = "fn f() { let v = " + "Vec<" * 500 + "i32" + ">" * 500 + " }\n"
    return [
        ("empty", b""),
        ("whitespace", b" \n\t\r\n"),
        ("nul_bytes", b"fn main() {}\x00\x00\x00"),
        ("invalid_utf8", b"\xff\xfe\x00fn main() {}\n"),
        ("deep_parens", deep.encode()),
        ("token_soup", soup.encode()),
        ("long_line", long_line.encode()),
        ("nested_generics", nested.encode()),
        ("unterminated_string", b'fn main() { let s = "unterminated'),
        ("unterminated_comment", b"fn main() { /* /* /* "),
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--workers", type=int, default=8)
    parser.add_argument("--timeout", type=float, default=30.0)
    args = parser.parse_args(argv)

    slime = str(Path(args.slime).resolve())
    repo = Path(args.repo).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    failures = []
    counts = {}

    def check_path(path: Path) -> dict:
        result = run([slime, "check", "--json", str(path)], cwd=repo, timeout=args.timeout)
        fmt = run([slime, "fmt", "--check", str(path)], cwd=repo, timeout=args.timeout)
        return {
            "file": path.relative_to(repo).as_posix() if path.is_relative_to(repo) else path.name,
            "check_exit": result.exit_code,
            "fmt_exit": fmt.exit_code,
            "check_crash": is_crash(result),
            "fmt_crash": is_crash(fmt),
            "detail": (result.stderr + fmt.stderr)[:300],
        }

    files = corpus_files(repo)
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        rows = list(pool.map(check_path, files))
    for row in rows:
        key = f"check_exit_{row['check_exit']}"
        counts[key] = counts.get(key, 0) + 1
        if row["check_crash"] or row["fmt_crash"]:
            failures.append(row)

    synthetic_dir = out / "synthetic"
    synthetic_dir.mkdir(exist_ok=True)
    synthetic_rows = []
    for name, data in synthetic_inputs():
        path = synthetic_dir / f"{name}.slime"
        path.write_bytes(data)
        result = run([slime, "check", "--json", str(path)], timeout=args.timeout)
        fmt = run([slime, "fmt", "--check", str(path)], timeout=args.timeout)
        row = {"name": name, "bytes": len(data), "check_exit": result.exit_code,
               "fmt_exit": fmt.exit_code, "crash": is_crash(result) or is_crash(fmt),
               "detail": (result.stderr + fmt.stderr)[:300]}
        synthetic_rows.append(row)
        if row["crash"]:
            failures.append(row)

    cli_rows = []
    for argv_test in ([slime], [slime, "check"], [slime, "fmt"], [slime, "nonesuch"],
                      [slime, "check", "/nonexistent/path.slime"], [slime, "fmt", "/nonexistent/path.slime"]):
        result = run(argv_test, timeout=args.timeout)
        row = {"argv": argv_test[1:], "exit": result.exit_code, "crash": is_crash(result),
               "detail": (result.stderr + result.stdout)[:200]}
        cli_rows.append(row)
        if row["crash"]:
            failures.append(row)

    if failures:
        write_json(out / "failures.json", failures[:20])
    report = {
        "command": "crash_sweep",
        "slime": slime,
        "slime_sha256": sha256_file(slime),
        "repo_head": run(["git", "-C", str(repo), "rev-parse", "HEAD"]).stdout.strip(),
        "corpus_files": len(files),
        "exit_histogram": counts,
        "synthetic": synthetic_rows,
        "cli": cli_rows,
        "failures": failures[:20],
        "ok": not failures,
    }
    write_json(out / "report.json", report)
    print(f"crash sweep: corpus={len(files)} synthetic={len(synthetic_rows)} "
          f"cli={len(cli_rows)} failures={len(failures)} ok={report['ok']}")
    return 0 if report["ok"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
