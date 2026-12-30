#!/usr/bin/env python3
"""Build the E03 per-core-buffer recorder prototype for the native order service.

The experiment owns only experiments/v010/e03/. It obtains the exact native
LLVM IR the Slime compiler emits for the order service with --record-runtime,
then links that IR with the repository runtime sources and the experiment's
prototype recorder (proto/proto_record.c) instead of the production recorder.
No repository file outside this experiment directory is modified.
"""
from __future__ import annotations

import argparse
import re
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
SOURCE = REPO / "apps/order_service/slime_native/src/main.slime"
PROTO = HERE / "prototype/proto_record.c"

RUNTIME_SOURCES = [
    "runtime/slime-rt-io/slime_io.c",
    "runtime/slime-rt-io/slime_io_v1.c",
    "runtime/slime-rt-io/slime_net_v1.c",
    "runtime/slime-rt-io/slime_cap_net.c",
    "runtime/slime-rt-io/slime_cap_fs.c",
    "runtime/slime-rt-io/slime_cap_http.c",
    "runtime/slime-rt-io/slime_cap_clock.c",
    "runtime/slime-rt-io/slime_cap_process.c",
    "runtime/slime-rt-store/slime_store.c",
    "runtime/slime-rt-store/slime_cap_db.c",
    "runtime/slime-rt-tasks/slime_tasks.c",
]
INCLUDE_DIRS = [
    "runtime/slime-rt-io",
    "runtime/slime-rt-store",
    "runtime/slime-rt-tasks",
    "runtime/slime-rt-c",
]
HARNESS = r"""
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
extern int32_t __slime_user_main(void);
extern void slime_cap_process_init(int argc, char **argv);
extern void slime_runtime_record_init(int argc, char **argv);
extern void slime_runtime_record_finish(int failed);
void __slime_trap(int32_t code) { _Exit(100 + code); }
int main(int argc, char **argv) {
  slime_cap_process_init(argc, argv);
  slime_runtime_record_init(argc, argv);
  int rc = (int)__slime_user_main();
  slime_runtime_record_finish(rc != 0);
  return (rc == 0) ? 0 : 1;
}
"""


def run(cmd, **kwargs):
    print("+", " ".join(str(x) for x in cmd), flush=True)
    return subprocess.run(cmd, check=True, **kwargs)


def build(slime: Path, work: Path) -> Path:
    work.mkdir(parents=True, exist_ok=True)
    ll_dir = work / "ll"
    ll_dir.mkdir(parents=True, exist_ok=True)
    run([str(slime), "build", str(SOURCE), "--backend", "native", "--release",
         "--record-runtime", "--emit-llvm", "-o", str(ll_dir)], cwd=REPO)
    candidates = sorted(ll_dir.glob("*.ll"))
    if not candidates:
        raise RuntimeError(f"compiler emitted no .ll in {ll_dir}")
    ll = ll_dir / "main.ll" if (ll_dir / "main.ll").is_file() else candidates[0]
    text = ll.read_text()
    renamed = re.sub(r"(?<![A-Za-z0-9_.$])@main(?![A-Za-z0-9_.$])",
                     "@__slime_user_main", text)
    if renamed == text:
        raise RuntimeError("could not find @main in emitted LLVM IR")
    ll_main = work / "main_recording.ll"
    ll_main.write_text(renamed)
    harness = work / "harness.c"
    harness.write_text(HARNESS)
    sources = [REPO / p for p in RUNTIME_SOURCES]
    missing = [str(p) for p in sources if not p.is_file()]
    if missing:
        raise RuntimeError(f"missing runtime sources: {missing}")
    out_bin = work / "slime_order_prototype"
    net_ffi = REPO / "crates/slime-net/ffi/target/release/libslime_net_ffi.a"
    if not net_ffi.is_file():
        raise RuntimeError(f"missing slime-net FFI archive: {net_ffi}")
    cmd = ["clang", "-O3", "-ffp-contract=off", "-ffunction-sections", "-fdata-sections",
           "-x", "ir", str(ll_main), "-x", "none",
           "-x", "c", "-std=c11"]
    for inc in INCLUDE_DIRS:
        cmd += ["-I", str(REPO / inc)]
    cmd += [
        '-DSLIME_COMPILER_VERSION="0.0.10"',
        "-DSLIME_STORE_RECORDING",
        "-DSLIME_CAP_DB_ACTIVE",
        "-DSLIME_HAS_TASKS",
        *[str(p) for p in sources],
        str(PROTO),
        str(harness),
        "-x", "none",
        str(net_ffi),
        "-lsqlite3", "-lm", "-pthread",
        "-o", str(out_bin),
    ]
    run(cmd, cwd=REPO)
    return out_bin


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    args = parser.parse_args()
    out = build(args.slime.resolve(), args.work.resolve())
    print(out)


if __name__ == "__main__":
    main()
