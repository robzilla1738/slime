"""Run host sanitizer builds that are available without Linux-only tooling.

C runtime suites are compiled with clang AddressSanitizer and
UndefinedBehaviorSanitizer exactly as the repository CI commands do. A focused
Rust crate is built with -Zsanitizer=address using the installed bootstrap
compiler. The Linux-only tools/check_jit_asan.sh is invoked and recorded as
blocked when its host checks reject macOS.
"""

from __future__ import annotations

import argparse
import time
from pathlib import Path

from common import run, write_json


def compile_and_run(name: str, repo: Path, out: Path, compile_argv: list[str], run_argv: list[str],
                    *, timeout: float = 300.0, cwd: Path | None = None) -> dict:
    started = time.perf_counter()
    built = run(compile_argv, cwd=repo, timeout=timeout)
    row = {
        "name": name,
        "compile_argv": compile_argv,
        "compile_exit": built.exit_code,
        "compile_elapsed_s": round(time.perf_counter() - started, 3),
        "compile_stderr_tail": built.stderr[-400:],
        "ok": False,
    }
    if built.exit_code != 0 or built.timed_out:
        return row
    run_started = time.perf_counter()
    executed = run(run_argv, cwd=cwd or repo, timeout=timeout)
    row.update({
        "run_argv": run_argv,
        "run_exit": executed.exit_code,
        "run_elapsed_s": round(time.perf_counter() - run_started, 3),
        "run_stdout_tail": executed.stdout[-400:],
        "run_stderr_tail": executed.stderr[-400:],
        "ok": executed.exit_code == 0 and not executed.timed_out,
    })
    return row


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--skip-rust", action="store_true")
    parser.add_argument("--rust-jobs", type=int, default=2)
    parser.add_argument("--timeout", type=float, default=600.0)
    args = parser.parse_args(argv)

    repo = Path(args.repo).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    c_dir = out / "c"
    c_dir.mkdir(exist_ok=True)
    native_tmp = out / "native_tmp"
    streams_tmp = out / "streams_tmp"
    native_tmp.mkdir(exist_ok=True)
    streams_tmp.mkdir(exist_ok=True)

    asan = ["-fsanitize=address,undefined", "-fno-omit-frame-pointer", "-fno-sanitize-recover=all"]
    common_flags = ["-O1", "-g", "-Wall", "-Wextra", "-Werror", "-pedantic"]
    rows = []
    rows.append(compile_and_run(
        "slime_rt_c_asan_ubsan", repo, out,
        ["clang", "-std=c11", *common_flags, "-fsanitize=address,undefined", "-fno-omit-frame-pointer",
         "runtime/slime-rt-c/slime_rt.c", "runtime/slime-rt-c/test_slime_rt.c", "-o", str(c_dir / "t_asan")],
        [str(c_dir / "t_asan")], timeout=args.timeout))
    rows.append(compile_and_run(
        "tasks_queue_asan_ubsan", repo, out,
        ["clang", "-std=c11", *common_flags, "-pthread", *asan,
         "runtime/slime-rt-tasks/test_slime_tasks_queue.c", "-lm", "-o", str(c_dir / "t_queue")],
        [str(c_dir / "t_queue")], timeout=args.timeout))
    rows.append(compile_and_run(
        "io_caps_asan_ubsan", repo, out,
        ["clang", "-std=c11", *common_flags, "-pthread", "-fsanitize=address,undefined",
         "-fno-omit-frame-pointer", "-DSLIME_IO_NO_RECORD",
         "runtime/slime-rt-io/slime_io.c", "runtime/slime-rt-io/slime_io_v1.c",
         "runtime/slime-rt-io/slime_net_v1.c", "runtime/slime-rt-io/slime_cap_fs.c",
         "runtime/slime-rt-io/slime_cap_net.c", "runtime/slime-rt-io/test_slime_caps.c",
         "-o", str(c_dir / "t_caps")],
        [str(c_dir / "t_caps")], timeout=args.timeout))
    rows.append(compile_and_run(
        "store_cap_db_asan_ubsan", repo, out,
        ["clang", "-std=c11", *common_flags, "-pthread", "-fsanitize=address,undefined",
         "-fno-omit-frame-pointer", "runtime/slime-rt-store/slime_store.c",
         "runtime/slime-rt-store/slime_cap_db.c", "runtime/slime-rt-store/test_slime_cap_db.c",
         "-lsqlite3", "-o", str(c_dir / "t_cap_db")],
        [str(c_dir / "t_cap_db")], timeout=args.timeout))
    rows.append(compile_and_run(
        "native_host_asan_ubsan", repo, out,
        ["clang", "-std=c11", *common_flags, "-fsanitize=address,undefined", "-fno-omit-frame-pointer",
         "runtime/slime-rt-c/slime_rt.c", "runtime/slime-rt-native/slime_native_host.c",
         "runtime/slime-rt-native/test_native_host.c", "-o", str(c_dir / "n_asan")],
        [str(c_dir / "n_asan"), str(native_tmp)], timeout=args.timeout))
    rows.append(compile_and_run(
        "streams_asan_ubsan", repo, out,
        ["clang", "-std=c11", *common_flags, "-fsanitize=address,undefined", "-fno-omit-frame-pointer",
         "runtime/slime-rt-native/slime_streams.c", "runtime/slime-rt-native/test_streams.c",
         "-o", str(c_dir / "s_asan")],
        [str(c_dir / "s_asan"), str(streams_tmp)], timeout=args.timeout))

    rust_row = {"name": "rust_slime_syntax_asan", "ok": False, "skipped": args.skip_rust}
    if not args.skip_rust:
        target = out / "rust-asan-target"
        env = {
            "RUSTC_BOOTSTRAP": "1",
            "RUSTFLAGS": "-Zsanitizer=address -Cdebuginfo=1",
            "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1",
            "CARGO_PROFILE_DEV_DEBUG": "0",
            "CARGO_INCREMENTAL": "0",
            "CARGO_BUILD_JOBS": str(args.rust_jobs),
            "CARGO_TARGET_DIR": str(target),
        }
        argv_rust = ["cargo", "test", "--locked", "--target", "aarch64-apple-darwin",
                     "-p", "slime-syntax", "--lib"]
        started = time.perf_counter()
        result = run(argv_rust, cwd=repo, env=env, timeout=args.timeout)
        rust_row.update({
            "argv": argv_rust,
            "env": {k: env[k] for k in ("RUSTC_BOOTSTRAP", "RUSTFLAGS", "ASAN_OPTIONS",
                                        "CARGO_PROFILE_DEV_DEBUG", "CARGO_INCREMENTAL", "CARGO_BUILD_JOBS")},
            "exit_code": result.exit_code,
            "elapsed_s": round(time.perf_counter() - started, 3),
            "timed_out": result.timed_out,
            "stdout_tail": result.stdout[-600:],
            "stderr_tail": result.stderr[-600:],
            "ok": result.exit_code == 0 and not result.timed_out,
        })

    jit_check = run(["bash", "tools/check_jit_asan.sh"], cwd=repo, timeout=120)
    jit_text = jit_check.stdout + jit_check.stderr
    jit_blocked = bool(jit_check.exit_code) and ("/proc/self/maps" in jit_text or "Linux" in jit_text)
    jit_row = {
        "name": "check_jit_asan_linux_only",
        "exit_code": jit_check.exit_code,
        "stdout_tail": jit_check.stdout[-300:],
        "stderr_tail": jit_check.stderr[-300:],
        "blocked_on_macos": jit_blocked,
    }

    ok = all(row["ok"] for row in rows) and rust_row["ok"]
    report = {
        "command": "sanitizer_run",
        "repo": str(repo),
        "repo_head": run(["git", "-C", str(repo), "rev-parse", "HEAD"]).stdout.strip(),
        "c_suites": rows,
        "rust": rust_row,
        "check_jit_asan": jit_row,
        "ok": ok,
        "open_checks": ["tools/check_jit_asan.sh requires Linux with /proc/self/maps"] if jit_row["blocked_on_macos"] else [],
    }
    write_json(out / "report.json", report)
    print(f"sanitizers: c={sum(1 for r in rows if r['ok'])}/{len(rows)} "
          f"rust_asan={rust_row['ok']} check_jit_asan_exit={jit_check.exit_code} ok={ok}")
    return 0 if ok else 2


if __name__ == "__main__":
    raise SystemExit(main())
