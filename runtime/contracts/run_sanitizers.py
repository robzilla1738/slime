#!/usr/bin/env python3
"""Compile and run every runtime C test under ASan, TSan and UBSan.

The manifest below is the single list of runtime tests.  Each test is built
separately for each sanitizer with the repository's strict C flags and run in
an isolated temporary directory.  Failures print the sanitizer output and make
the command exit non-zero.  `--selftest` proves the three sanitizers catch
deliberate address, thread and undefined-behaviour bugs.
"""
from __future__ import annotations

import argparse
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
R = "runtime/"

COMMON = ["-std=c11", "-O1", "-g", "-Wall", "-Wextra", "-Werror", "-pedantic",
          "-fno-omit-frame-pointer", "-fno-sanitize-recover=all"]
PTHREAD = ["-pthread"]
SQLITE = ["-lsqlite3"]
LM = ["-lm"]

TESTS = [
    dict(name="slime-rt-c/test_slime_rt",
         sources=[R + "slime-rt-c/test_slime_rt.c", R + "slime-rt-c/slime_rt.c"]),
    dict(name="slime-rt-c/tests/c01_swap_frame_tls_proof",
         sources=[R + "slime-rt-c/tests/c01_swap_frame_tls_proof.c", R + "slime-rt-c/slime_rt.c"]),
    dict(name="slime-rt-c/test_l11_bump_zst",
         sources=[R + "slime-rt-c/test_l11_bump_zst.c", R + "slime-rt-c/slime_rt.c"]),
    dict(name="slime-rt-c/test_l11_memory",
         sources=[R + "slime-rt-c/test_l11_memory.c", R + "slime-rt-c/slime_rt.c"]),
    dict(name="slime-rt-c/test_l13_primitives",
         sources=[R + "slime-rt-c/test_l13_primitives.c", R + "slime-rt-c/slime_rt.c",
                  R + "slime-rt-c/slime_primitives.c"]),
    dict(name="slime-rt-c/test_l13_systems",
         sources=[R + "slime-rt-c/test_l13_systems.c", R + "slime-rt-c/slime_rt.c",
                  R + "slime-rt-c/slime_primitives.c"], flags=PTHREAD),
    dict(name="slime-rt-c/tests/c03_tls_frames",
         sources=[R + "slime-rt-c/tests/c03_tls_frames.c", R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD),
    dict(name="slime-rt-c/tests/l13_review_primitives_adversarial",
         sources=[R + "slime-rt-c/tests/l13_review_primitives_adversarial.c",
                  R + "slime-rt-c/slime_rt.c", R + "slime-rt-c/slime_primitives.c"],
         flags=PTHREAD + ["-I" + str(ROOT / "runtime/slime-rt-c")]),
    dict(name="slime-rt-abi/tests/test_p04_abi_v1",
         sources=[R + "slime-rt-abi/tests/test_p04_abi_v1.c", R + "slime-rt-abi/slime_abi_v1.c"],
         flags=PTHREAD),
    dict(name="slime-rt-abi/tests/p04_review_abi_adversarial",
         sources=[R + "slime-rt-abi/tests/p04_review_abi_adversarial.c",
                  R + "slime-rt-abi/slime_abi_v1.c"], flags=PTHREAD),
    dict(name="slime-rt-abi/tests/test_p07_runtime",
         sources=[R + "slime-rt-abi/tests/test_p07_runtime.c", R + "slime-rt-abi/slime_abi_v1.c",
                  R + "slime-rt-abi/slime_ownership_debug.c", R + "slime-rt-abi/slime_sandbox.c"],
         flags=PTHREAD),
    dict(name="slime-rt-abi/tests/p07_review_runtime_adversarial",
         sources=[R + "slime-rt-abi/tests/p07_review_runtime_adversarial.c",
                  R + "slime-rt-abi/slime_abi_v1.c", R + "slime-rt-abi/slime_ownership_debug.c",
                  R + "slime-rt-abi/slime_sandbox.c"],
         flags=PTHREAD),
    dict(name="slime-rt-tasks/test_slime_tasks",
         sources=[R + "slime-rt-tasks/test_slime_tasks.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, timeout=120),
    dict(name="slime-rt-tasks/tests/s07_worker_lifetime",
         sources=[R + "slime-rt-tasks/tests/s07_worker_lifetime.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, timeout=120),
    dict(name="slime-rt-tasks/tests/s07_reduce_bench",
         sources=[R + "slime-rt-tasks/tests/s07_reduce_bench.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, args=["--verify-results"], timeout=120),
    dict(name="slime-rt-tasks/test_slime_tasks_v007",
         sources=[R + "slime-rt-tasks/test_slime_tasks_v007.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/test_slime_tasks_io",
         sources=[R + "slime-rt-tasks/test_slime_tasks_io.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/test_slime_tasks_nested",
         sources=[R + "slime-rt-tasks/test_slime_tasks_nested.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/c8_nested_reduce",
         sources=[R + "slime-rt-tasks/tests/c8_nested_reduce.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, timeout=120),
    dict(name="slime-rt-tasks/test_slime_tasks_wakeup",
         sources=[R + "slime-rt-tasks/test_slime_tasks_wakeup.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, timeout=180),
    dict(name="slime-rt-tasks/test_slime_tasks_fuzz",
         sources=[R + "slime-rt-tasks/test_slime_tasks_fuzz.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, timeout=300),
    dict(name="slime-rt-tasks/test_slime_tasks_queue",
         sources=[R + "slime-rt-tasks/test_slime_tasks_queue.c"], flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/test_slime_tasks_fiber_cache",
         sources=[R + "slime-rt-tasks/test_slime_tasks_fiber_cache.c"], flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/test_slime_tasks_lifetime",
         sources=[R + "slime-rt-tasks/test_slime_tasks_lifetime.c"], flags=PTHREAD + LM, timeout=180),
    dict(name="slime-rt-tasks/tests/r09_limits",
         sources=[R + "slime-rt-tasks/tests/r09_limits.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/r09_compact_waits",
         sources=[R + "slime-rt-tasks/tests/r09_compact_waits.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/s07_scope_stat",
         sources=[R + "slime-rt-tasks/tests/s07_scope_stat.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")]),
    dict(name="slime-rt-tasks/tests/bugfix_sweep_cancel_prec",
         sources=[R + "slime-rt-tasks/tests/bugfix_sweep_cancel_prec.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/s03_cancel_blk_waiters",
         sources=[R + "slime-rt-tasks/tests/s03_cancel_blk_waiters.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/c01_blocking_current_proof",
         sources=[R + "slime-rt-tasks/tests/c01_blocking_current_proof.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/c03_fiber_tls_frames",
         sources=[R + "slime-rt-tasks/tests/c03_fiber_tls_frames.c", R + "slime-rt-tasks/slime_tasks.c",
                  R + "slime-rt-c/slime_rt.c"], flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/c03_growing_stack",
         sources=[R + "slime-rt-tasks/tests/c03_growing_stack.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")]),
    dict(name="slime-rt-tasks/tests/c03_review_fibers_adversarial",
         sources=[R + "slime-rt-tasks/tests/c03_review_fibers_adversarial.c", R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-c"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")]),
    dict(name="slime-rt-tasks/tests/s03_review_tasks_adversarial",
         sources=[R + "slime-rt-tasks/tests/s03_review_tasks_adversarial.c",
                  R + "slime-rt-tasks/slime_tasks.c"], flags=PTHREAD + LM, timeout=180),
    dict(name="slime-rt-tasks/tests/s04_proof_first",
         sources=[R + "slime-rt-tasks/tests/s04_proof_first.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=180),
    dict(name="slime-rt-tasks/tests/s04_asymmetric_cache",
         sources=[R + "slime-rt-tasks/tests/s04_asymmetric_cache.c"], flags=PTHREAD + LM),
    dict(name="slime-rt-tasks/tests/s04_review_tasks_adversarial",
         sources=[R + "slime-rt-tasks/tests/s04_review_tasks_adversarial.c",
                  R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=180),
    dict(name="slime-rt-tasks/tests/s04_review_timer_race",
         sources=[R + "slime-rt-tasks/tests/s04_review_timer_race.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=180),
    dict(name="slime-rt-tasks/tests/s04_scale_suite",
         sources=[R + "slime-rt-tasks/tests/s04_scale_suite.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM, timeout=240),
    dict(name="slime-rt-tasks/tests/s04_poll_send_cleanup",
         sources=[R + "slime-rt-tasks/tests/s04_poll_send_cleanup.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-tasks/tests/rev_beta_blind_s04",
         sources=[R + "slime-rt-tasks/tests/rev_beta_blind_s04.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-tasks/tests/s06_epoll_fast_poll",
         sources=[R + "slime-rt-tasks/tests/s06_epoll_fast_poll.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM + ["-Wl,--wrap=epoll_wait"], platforms=["linux"], timeout=120),
    dict(name="slime-rt-io/tests/s03_net_close_reuse",
         sources=[R + "slime-rt-io/tests/s03_net_close_reuse.c", R + "slime-rt-tasks/slime_tasks.c",
                  R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-io/tests/s03_coop_waits",
         sources=[R + "slime-rt-io/tests/s03_coop_waits.c", R + "slime-rt-tasks/slime_tasks.c",
                  R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=180),
    dict(name="slime-rt-io/tests/s03_review_net_adversarial",
         sources=[R + "slime-rt-io/tests/s03_review_net_adversarial.c", R + "slime-rt-tasks/slime_tasks.c",
                  R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=180),
    dict(name="slime-rt-io/tests/s03_review_wait_close_hang",
         sources=[R + "slime-rt-io/tests/s03_review_wait_close_hang.c", R + "slime-rt-tasks/slime_tasks.c",
                  R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-io/tests/s04_review_net_adversarial",
         sources=[R + "slime-rt-io/tests/s04_review_net_adversarial.c", R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io")], timeout=180),
    dict(name="slime-rt-io/tests/s04_stream_scaling",
         sources=[R + "slime-rt-io/tests/s04_stream_scaling.c", R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io")], timeout=180),
    dict(name="slime-rt-tls/tests/s03_tls_coop",
         sources=[R + "slime-rt-tls/tests/s03_tls_coop.c", R + "slime-rt-tls/slime_tls.c",
                  R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL", "-I" + str(ROOT / "runtime/slime-rt-tls"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], pkg=["openssl"], timeout=120),
    dict(name="slime-rt-io/test_slime_io",
         sources=[R + "slime-rt-io/test_slime_io.c", R + "slime-rt-io/slime_io.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-io/tests/c7_review_epoll",
         sources=[R + "slime-rt-io/tests/c7_review_epoll.c", R + "slime-rt-io/slime_io.c"],
         flags=PTHREAD + LM + ["-Wl,--wrap=epoll_wait,--wrap=clock_gettime"],
         platforms=["linux"]),
    dict(name="slime-rt-io/test_slime_io_v1",
         sources=[R + "slime-rt-io/test_slime_io_v1.c", R + "slime-rt-io/slime_io.c",
                  R + "slime-rt-io/slime_io_v1.c", R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD"]),
    dict(name="slime-rt-io/test_slime_http_v1",
         sources=[R + "slime-rt-io/test_slime_http_v1.c"],
         flags=PTHREAD + LM, http_ffi=True),
    dict(name="slime-rt-io/test_slime_caps",
         sources=[R + "slime-rt-io/test_slime_caps.c", R + "slime-rt-io/slime_io.c",
                  R + "slime-rt-io/slime_io_v1.c", R + "slime-rt-io/slime_net_v1.c",
                  R + "slime-rt-io/slime_cap_fs.c", R + "slime-rt-io/slime_cap_net.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD"]),
    dict(name="slime-rt-io/tests/c01_cap_io_proof",
         sources=[R + "slime-rt-io/tests/c01_cap_io_proof.c", R + "slime-rt-io/slime_io.c",
                  R + "slime-rt-io/slime_io_v1.c", R + "slime-rt-io/slime_net_v1.c",
                  R + "slime-rt-io/slime_cap_clock.c", R + "slime-rt-io/slime_cap_fs.c",
                  R + "slime-rt-io/slime_cap_net.c", R + "slime-rt-io/slime_cap_process.c",
                  R + "slime-rt-io/lifecycle/slime_lifecycle.c",
                  R + "slime-rt-io/lifecycle/slime_child_scope.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-DSLIME_BINARY_STDIO",
                               "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")]),
    dict(name="slime-rt-io/tests/c01_cap_http_ws_proof",
         sources=[R + "slime-rt-io/tests/c01_cap_http_ws_proof.c",
                  R + "slime-rt-io/slime_cap_http.c", R + "slime-rt-io/slime_cap_ws.c"],
         flags=PTHREAD + LM, http_ffi=True),
    dict(name="slime-rt-io/test_net_wait_tasks",
         sources=[R + "slime-rt-io/test_net_wait_tasks.c", R + "slime-rt-tasks/slime_tasks.c",
                  R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD", "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=180),
    dict(name="slime-rt-io/lifecycle/test_d08_lifecycle",
         sources=[R + "slime-rt-io/lifecycle/test_d08_lifecycle.c",
                  R + "slime-rt-io/lifecycle/slime_lifecycle.c"],
         flags=PTHREAD + ["-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")], timeout=60),
    dict(name="slime-rt-io/lifecycle/test_d08_child_scope",
         sources=[R + "slime-rt-io/lifecycle/test_d08_child_scope.c",
                  R + "slime-rt-io/lifecycle/slime_child_scope.c"],
         flags=PTHREAD + ["-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")], timeout=60),
    dict(name="slime-rt-io/tests/c01_lifecycle_net_proof",
         sources=[R + "slime-rt-io/tests/c01_lifecycle_net_proof.c",
                  R + "slime-rt-io/slime_cap_process.c",
                  R + "slime-rt-io/lifecycle/slime_lifecycle.c",
                  R + "slime-rt-io/lifecycle/slime_child_scope.c",
                  R + "slime-rt-io/slime_net_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_HAS_NET", "-DSLIME_IO_NO_RECORD",
                               "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")], timeout=60),
    dict(name="slime-rt-io/tests/y08_child_pipe_proof",
         sources=[R + "slime-rt-io/tests/y08_child_pipe_proof.c",
                  R + "slime-rt-io/slime_cap_process.c",
                  R + "slime-rt-io/lifecycle/slime_lifecycle.c",
                  R + "slime-rt-io/lifecycle/slime_child_scope.c"],
         flags=PTHREAD + ["-DSLIME_HAS_CHILD_SCOPE", "-DSLIME_IO_NO_RECORD",
                          "-I" + str(ROOT / "runtime/slime-rt-io"),
                          "-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")], timeout=60),
    dict(name="slime-rt-io/lifecycle/test_d08_baseline",
         sources=[R + "slime-rt-io/lifecycle/test_d08_baseline.c",
                  R + "slime-rt-io/slime_cap_process.c",
                  R + "slime-rt-io/lifecycle/slime_lifecycle.c",
                  R + "slime-rt-io/lifecycle/slime_child_scope.c",
                  R + "slime-rt-io/slime_net_v1.c",
                  R + "slime-rt-record/slime_runtime_record.c"],
         flags=PTHREAD + LM + ["-DSLIME_HAS_NET", "-DSLIME_HAS_CHILD_SCOPE", "-DSLIME_IO_NO_RECORD",
                               "-I" + str(ROOT / "runtime/slime-rt-io"),
                               "-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")], timeout=60),
    dict(name="slime-rt-io/lifecycle/test_d08_cap_process",
         sources=[R + "slime-rt-io/lifecycle/test_d08_cap_process.c",
                  R + "slime-rt-io/slime_cap_process.c",
                  R + "slime-rt-io/lifecycle/slime_lifecycle.c",
                  R + "slime-rt-io/lifecycle/slime_child_scope.c",
                  R + "slime-rt-record/slime_runtime_record.c"],
         flags=PTHREAD + ["-DSLIME_HAS_CHILD_SCOPE", "-DSLIME_IO_NO_RECORD",
                          "-I" + str(ROOT / "runtime/slime-rt-io"),
                          "-I" + str(ROOT / "runtime/slime-rt-io/lifecycle")], timeout=60),
    dict(name="slime-rt-io/tests/c01_pr2b_review_adversarial",
         sources=[R + "slime-rt-io/tests/c01_pr2b_review_adversarial.c", R + "slime-rt-io/slime_io.c",
                  R + "slime-rt-io/slime_io_v1.c", R + "slime-rt-io/slime_net_v1.c",
                  R + "slime-rt-io/slime_cap_clock.c", R + "slime-rt-io/slime_cap_fs.c",
                  R + "slime-rt-io/slime_cap_net.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD"]),
    dict(name="slime-rt-io/tests/s04_complete_net_probe",
         sources=[R + "slime-rt-io/tests/s04_complete_net_probe.c", R + "slime-rt-io/slime_io.c",
                  R + "slime-rt-io/slime_io_v1.c", R + "slime-rt-io/slime_net_v1.c",
                  R + "slime-rt-io/slime_cap_clock.c", R + "slime-rt-io/slime_cap_fs.c",
                  R + "slime-rt-io/slime_cap_net.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD"],
         env={"SLIME_GRANT_NET": "loopback"}),
    dict(name="slime-rt-tasks/tests/s04_complete_apis",
         sources=[R + "slime-rt-tasks/tests/s04_complete_apis.c",
                  R + "slime-rt-tasks/slime_tasks.c", R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-tasks/tests/s04_native_coro_apis",
         sources=[R + "slime-rt-tasks/tests/s04_native_coro_apis.c",
                  R + "slime-rt-tasks/slime_tasks.c", R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-tasks/tests/s04_review_helium_native_coro",
         sources=[R + "slime-rt-tasks/tests/s04_review_helium_native_coro.c",
                  R + "slime-rt-tasks/slime_tasks.c", R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD + LM + ["-I" + str(ROOT / "runtime/slime-rt-tasks")], timeout=120),
    dict(name="slime-rt-io/tests/c01_pr4_review_adversarial",
         sources=[R + "slime-rt-io/tests/c01_pr4_review_adversarial.c", R + "slime-rt-io/slime_io.c",
                  R + "slime-rt-io/slime_io_v1.c", R + "slime-rt-io/slime_net_v1.c",
                  R + "slime-rt-io/slime_cap_clock.c", R + "slime-rt-io/slime_cap_fs.c",
                  R + "slime-rt-io/slime_cap_net.c", R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD + LM + ["-DSLIME_IO_NO_RECORD"]),
    dict(name="slime-rt-store/test_slime_store",
         sources=[R + "slime-rt-store/test_slime_store.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE),
    dict(name="slime-rt-store/test_slime_store_faults",
         sources=[R + "slime-rt-store/test_slime_store_faults.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_STORE_FAULT_INJECT", "-DSLIME_STORE_RECORDING"]),
    dict(name="slime-rt-store/test_slime_cap_db",
         sources=[R + "slime-rt-store/test_slime_cap_db.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c"],
         flags=PTHREAD + SQLITE),
    dict(name="slime-rt-store/tests/c01_cap_store_proof",
         sources=[R + "slime-rt-store/tests/c01_cap_store_proof.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c"],
         flags=PTHREAD + SQLITE + LM),
    dict(name="slime-rt-store/tests/c01_d_review_adversarial",
         sources=[R + "slime-rt-store/tests/c01_d_review_adversarial.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + LM + ["-DSLIME_STORE_FAULT_INJECT", "-DSLIME_STORE_RECORDING"]),
    dict(name="slime-rt-store/tests/c01_pr2a_review_witnesses",
         sources=[R + "slime-rt-store/tests/c01_pr2a_review_witnesses.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c"],
         flags=PTHREAD + SQLITE + LM),
    dict(name="slime-rt-store/tests/qual_tls_order_test",
         sources=[R + "slime-rt-store/tests/qual_tls_order_test.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c", R + "slime-rt-record/slime_runtime_record.c"],
         flags=PTHREAD + SQLITE + LM + ["-DSLIME_CAP_DB_ACTIVE", "-DSLIME_STORE_RECORDING",
                                        "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-store/tests/qual_tls_review_adversarial",
         sources=[R + "slime-rt-store/tests/qual_tls_review_adversarial.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c", R + "slime-rt-record/slime_runtime_record.c",
                  R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + SQLITE + LM + ["-DSLIME_CAP_DB_ACTIVE", "-DSLIME_STORE_RECORDING",
                                        "-I" + str(ROOT / "runtime/slime-rt-store"),
                                        "-I" + str(ROOT / "runtime/slime-rt-tasks")]),
    dict(name="slime-rt-store/tests/s03_review_db_timeout",
         sources=[R + "slime-rt-store/tests/s03_review_db_timeout.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c", R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + SQLITE + LM + ["-DSLIME_HAS_TASKS", "-I" + str(ROOT / "runtime/slime-rt-store"),
                                        "-I" + str(ROOT / "runtime/slime-rt-tasks")]),
    dict(name="slime-rt-store/tests/s06_proof_first",
         sources=[R + "slime-rt-store/tests/s06_proof_first.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_STORE_RECORDING", "-DSLIME_STORE_FAULT_INJECT",
                                   "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-store/tests/s06_review_store_adversarial",
         sources=[R + "slime-rt-store/tests/s06_review_store_adversarial.c", R + "slime-rt-store/slime_store.c",
                  R + "slime-rt-store/slime_cap_db.c"],
         flags=PTHREAD + SQLITE + LM + ["-DSLIME_STORE_RECORDING", "-DSLIME_STORE_FAULT_INJECT",
                                        "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-record/tests/c01_cap_record_proof",
         sources=[R + "slime-rt-record/tests/c01_cap_record_proof.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_RECORD_HEAP", "-DSLIME_CAP_DB_ACTIVE",
                                   "-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-tls/tests/c01_cap_tls_proof",
         sources=[R + "slime-rt-tls/tests/c01_cap_tls_proof.c", R + "slime-rt-tls/slime_tls.c",
                  R + "slime-rt-tls/slime_cap_tls.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL", "-I" + str(ROOT / "runtime/slime-rt-tls")],
         pkg=["openssl"], timeout=120),
    dict(name="slime-rt-tls/tests/s03_review_tls_adversarial",
         sources=[R + "slime-rt-tls/tests/s03_review_tls_adversarial.c", R + "slime-rt-tls/slime_tls.c",
                  R + "slime-rt-tasks/slime_tasks.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL", "-I" + str(ROOT / "runtime/slime-rt-tls"),
                               "-I" + str(ROOT / "runtime/slime-rt-tasks")], pkg=["openssl"], timeout=120),
    dict(name="slime-rt-tls/tests/s05_review_tls_adversarial",
         sources=[R + "slime-rt-tls/tests/s05_review_tls_adversarial.c", R + "slime-rt-tls/slime_tls.c",
                  R + "slime-rt-tls/slime_cap_tls.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL", "-I" + str(ROOT / "runtime/slime-rt-tls")],
         pkg=["openssl"], timeout=120),
    dict(name="slime-rt-tls/tests/s05_tls_wait",
         sources=[R + "slime-rt-tls/tests/s05_tls_wait.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL"], pkg=["openssl"], timeout=30),
    dict(name="slime-rt-tls/tests/s05_review_wait_direction",
         sources=[R + "slime-rt-tls/tests/s05_review_wait_direction.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL"], pkg=["openssl"], timeout=30),
    dict(name="slime-rt-tls/tests/s05_tls_concurrency_proof",
         sources=[R + "slime-rt-tls/tests/s05_tls_concurrency_proof.c", R + "slime-rt-tls/slime_tls.c",
                  R + "slime-rt-tls/slime_cap_tls.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL", "-I" + str(ROOT / "runtime/slime-rt-tls")],
         pkg=["openssl"], timeout=180),
    dict(name="slime-rt-record/test_slime_record",
         sources=[R + "slime-rt-record/test_slime_record.c", R + "slime-rt-record/slime_record.c"],
         flags=PTHREAD),
    dict(name="slime-rt-record/tests/c01_c_review_adversarial",
         sources=[R + "slime-rt-record/tests/c01_c_review_adversarial.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_RECORD_HEAP", "-DSLIME_CAP_DB_ACTIVE",
                                   "-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-record/tests/record_perf_heap_mark_test",
         sources=[R + "slime-rt-record/tests/record_perf_heap_mark_test.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_RECORD_HEAP", "-DSLIME_CAP_DB_ACTIVE",
                                   "-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-record/tests/t02_compact_batch_test",
         sources=[R + "slime-rt-record/tests/t02_compact_batch_test.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_RECORD_HEAP", "-DSLIME_CAP_DB_ACTIVE",
                                   "-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-record/tests/t02_review_record_adversarial",
         sources=[R + "slime-rt-record/tests/t02_review_record_adversarial.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_RECORD_HEAP", "-DSLIME_CAP_DB_ACTIVE",
                                   "-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-store")]),
    dict(name="slime-rt-record/tests/review_wide_snapshot",
         sources=[R + "slime-rt-record/tests/review_wide_snapshot.c", R + "slime-rt-record/slime_record.c"],
         flags=PTHREAD + ["-DSLIME_STORE_RECORDING", "-DSLIME_RECORD_HEAP"]),
    dict(name="slime-rt-record/tests/v04_ring_target_triple",
         sources=[R + "slime-rt-record/tests/v04_ring_target_triple.c"],
         flags=PTHREAD + ['-DSLIME_TARGET_TRIPLE="aarch64-apple-darwin"']),
    dict(name="slime-rt-record/tests/rev_beta_blind_v04",
         sources=[R + "slime-rt-record/tests/rev_beta_blind_v04.c"],
         flags=PTHREAD, timeout=120),
    dict(name="slime-rt-record/tests/ws_stream",
         sources=[R + "slime-rt-record/tests/ws_stream.c", R + "slime-rt-record/slime_runtime_record.c"],
         flags=PTHREAD + ["-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-record"),
                          "-I" + str(ROOT / "runtime/slime-rt-c")],
         modes=[["--record-out", "w.slimerun", "whole"],
                ["--record-out", "s.slimerun", "split"],
                ["--record-out", "l.slimerun", "large"],
                ["--record-out", "i.slimerun", "invalid"],
                ["--record-out", "e.slimerun", "eof"],
                ["--record-out", "p.slimerun", "partial"],
                ["--record-out", "f.slimerun", "flush"]]),
    dict(name="slime-rt-record/tests/ws_review_stream",
         sources=[R + "slime-rt-record/tests/ws_review_stream.c",
                  R + "slime-rt-record/slime_runtime_record.c",
                  R + "slime-rt-record/slime_record.c"],
         flags=PTHREAD + ["-DSLIME_STORE_RECORDING"],
         modes=[["--record-out", "v.slimerun", "valid", "1"],
                ["--record-out", "c.slimerun", "control", "1"],
                ["--record-out", "u.slimerun", "unfinished", "1"],
                ["--record-out", "x.slimerun", "close", "1"],
                ["--record-out", "k.slimerun", "continuation", "1"]]),
    dict(name="slime-rt-record/test_runtime_policy",
         sources=[R + "slime-rt-record/test_runtime_policy.c", R + "slime-rt-store/slime_store.c"],
         flags=PTHREAD + SQLITE + ["-DSLIME_RECORD_HEAP", "-DSLIME_CAP_DB_ACTIVE",
                                   "-DSLIME_STORE_RECORDING", "-I" + str(ROOT / "runtime/slime-rt-store")],
         modes=[[], ["frame-storage"], ["saturated.slimerun"], ["windows.slimerun"],
                ["pool.slimerun"], ["whole.slimerun"], ["splits.slimerun"], ["fifo.slimerun"],
                ["fifo-store.slimerun"], ["gap.slimerun"], ["duplicate.slimerun"],
                ["private.slimerun"], ["limit.slimerun"], ["framing.slimerun"],
                ["close.slimerun"], ["keepalive.slimerun"], ["pipeline.slimerun"]],
         timeout=60),
    dict(name="slime-rt-checkpoint/test_slime_checkpoint",
         sources=[R + "slime-rt-checkpoint/test_slime_checkpoint.c",
                  R + "slime-rt-checkpoint/slime_checkpoint.c"], timeout=180),
    dict(name="slime-rt-app/test_slime_app_shell",
         sources=[R + "slime-rt-app/test_slime_app_shell.c", R + "slime-rt-app/slime_app_shell.c"],
         flags=PTHREAD + LM),
    dict(name="slime-rt-native/test_native_host",
         sources=[R + "slime-rt-native/test_native_host.c", R + "slime-rt-native/slime_native_host.c",
                  R + "slime-rt-c/slime_rt.c"], args=["{tmpdir}"]),
    dict(name="slime-rt-native/test_streams",
         sources=[R + "slime-rt-native/test_streams.c", R + "slime-rt-native/slime_streams.c"],
         args=["{tmpdir}"]),
    dict(name="slime-rt-native/tests/c01_cap_native_proof",
         sources=[R + "slime-rt-native/tests/c01_cap_native_proof.c",
                  R + "slime-rt-native/slime_native_host.c",
                  R + "slime-rt-native/slime_streams.c",
                  R + "slime-rt-c/slime_rt.c"],
         flags=LM),
    dict(name="slime-rt-tls/test_slime_tls",
         sources=[R + "slime-rt-tls/test_slime_tls.c", R + "slime-rt-tls/slime_tls.c"],
         flags=PTHREAD),
    dict(name="slime-rt-desktop/test_slime_desktop_v1",
         sources=[R + "slime-rt-desktop/test_slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_cap_desktop.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM, timeout=180),
    dict(name="slime-rt-desktop/tests/c01_cap_desktop_proof",
         sources=[R + "slime-rt-desktop/tests/c01_cap_desktop_proof.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_cap_desktop.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c",
                  R + "slime-rt-desktop/slime_window_sdl.c",
                  R + "slime-rt-native/slime_native_host.c",
                  R + "slime-rt-c/slime_rt.c"],
         flags=PTHREAD + LM + ["-DSLIME_HAS_A11Y"], timeout=180),
    dict(name="slime-rt-desktop/test_slime_a11y_v1",
         sources=[R + "slime-rt-desktop/test_slime_a11y_v1.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"], flags=PTHREAD),
    dict(name="slime-rt-desktop/test_desktop_lossless",
         sources=[R + "slime-rt-desktop/test_desktop_lossless.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_cap_desktop.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_DESKTOP_TEST_HOOKS"], timeout=240),
    dict(name="slime-rt-desktop/test_x02_desktop",
         sources=[R + "slime-rt-desktop/test_x02_desktop.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_HAS_A11Y", "-DSLIME_DESKTOP_TEST_HOOKS"], timeout=180),
    dict(name="slime-rt-desktop/tests/test_x02_review_adversarial",
         sources=[R + "slime-rt-desktop/tests/test_x02_review_adversarial.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_HAS_A11Y", "-DSLIME_DESKTOP_TEST_HOOKS"], timeout=180),
    dict(name="slime-rt-desktop/tests/virtual_picker",
         sources=[R + "slime-rt-desktop/tests/virtual_picker.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM, timeout=180),
    dict(name="slime-rt-desktop/tests/r12_cap_desktop_edges",
         sources=[R + "slime-rt-desktop/tests/r12_cap_desktop_edges.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM, timeout=120),
    dict(name="slime-rt-gpu/tests/inproc_bench",
         sources=[R + "slime-rt-gpu/tests/inproc_bench.c"],
         flags=LM, live_probe=True, timeout=120),
    dict(name="slime-rt-desktop/test_desktop_prompt",
         sources=[R + "slime-rt-desktop/test_desktop_prompt.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + ["-DSLIME_HAS_SDL3"], pkg=["sdl3"]),
    dict(name="slime-rt-gpu/tests/y07_metal_ray_query_runner",
         sources=[R + "slime-rt-gpu/tests/y07_metal_ray_query_runner.m"],
         flags=["-fobjc-arc", "-framework", "Foundation", "-framework", "Metal"],
         platforms=["darwin"], script=R + "slime-rt-gpu/tests/verify_y07_runner.py"),
    dict(name="slime-rt-desktop/test_slime_menu_macos",
         sources=[R + "slime-rt-desktop/test_slime_menu_macos.m",
                  R + "slime-rt-desktop/slime_menu_macos.m",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + ["-x", "objective-c", "-fobjc-arc", "-framework", "AppKit",
                          "-framework", "Foundation"],
         platforms=["darwin"], lsan_supp="runtime/contracts/lsan_appkit.supp"),
    dict(name="slime-rt-desktop/test_a11y_atspi",
         sources=[R + "slime-rt-desktop/test_a11y_atspi.c",
                  R + "slime-rt-desktop/slime_desktop_v1.c",
                  R + "slime-rt-desktop/slime_cap_desktop.c",
                  R + "slime-rt-desktop/slime_a11y_v1.c"],
         flags=PTHREAD + LM + ["-DSLIME_HAS_SDL3", "-DSLIME_HAS_A11Y"], pkg=["sdl3"],
         live_probe=True, timeout=60),
    dict(name="slime-rt-tls/tls_interop",
         sources=[R + "slime-rt-tls/slime_tls.c", R + "slime-rt-tls/tls_interop_server.c"],
         flags=PTHREAD + LM + ["-DSLIME_USE_OPENSSL"], pkg=["openssl"],
         script=R + "slime-rt-tls/verify_tls_interop.py", timeout=240),
]



def unlisted_tests(root: pathlib.Path) -> list[str]:
    """Every C/ObjC runtime test file must be present in the sanitizer manifest."""
    listed: set[pathlib.Path] = set()
    for test in TESTS:
        for source in test["sources"]:
            p = (root / source).resolve()
            if p.name.startswith("test_") or p.parent.name == "tests":
                listed.add(p)
    found: set[pathlib.Path] = set()
    runtime = (root / "runtime").resolve()
    for p in runtime.rglob("*"):
        if not p.is_file():
            continue
        rel = p.relative_to(runtime).parts
        if len(rel) > 1 and rel[1] in ("parts", "contracts", "tools"):
            continue
        if p.suffix in (".c", ".m") and (p.name.startswith("test_") or p.parent.name == "tests"):
            found.add(p.resolve())
    return sorted(str(p.relative_to(root.resolve())) for p in found - listed)


def _platform() -> str:
    if sys.platform == "darwin":
        return "darwin"
    if sys.platform.startswith("linux"):
        return "linux"
    if sys.platform.startswith("win"):
        return "win32"
    return sys.platform


def _pkg_flags(pkgs: list[str], kind: str) -> list[str]:
    flags: list[str] = []
    for pkg in pkgs:
        out = subprocess.check_output(["pkg-config", f"--{kind}", pkg], text=True)
        flags.extend(out.split())
    return flags


def _ensure_http_ffi() -> pathlib.Path:
    standalone = os.environ.get("SLIME_STANDALONE_TARGET_DIR")
    if standalone is not None and not pathlib.Path(standalone).is_absolute():
        raise ValueError("SLIME_STANDALONE_TARGET_DIR must be absolute")
    target = pathlib.Path(standalone) / "slime-net-ffi" if standalone else ROOT / "crates/slime-net/ffi/target"
    archive = target / "release/libslime_net_ffi.a"
    if standalone or not archive.is_file():
        env = dict(os.environ, CARGO_PROFILE_DEV_DEBUG="0", CARGO_INCREMENTAL="0")
        proc = subprocess.run(
            ["cargo", "build", "--locked", "--release", "--manifest-path",
             str(ROOT / "crates/slime-net/ffi/Cargo.toml"), "--target-dir", str(target)],
            cwd=ROOT, env=env, capture_output=True, text=True,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"cannot build slime-net FFI staticlib:\n{proc.stderr}")
    if not archive.is_file():
        raise RuntimeError(f"missing FFI archive {archive}")
    return archive


def _san_flag(san: str) -> list[str]:
    if san == "undefined":
        return ["-fsanitize=undefined", "-fno-sanitize-recover=all"]
    return [f"-fsanitize={san}"]


def _san_env(san: str) -> dict[str, str]:
    env = dict(os.environ)
    if san == "address":
        env["ASAN_OPTIONS"] = "detect_leaks=1:abort_on_error=0"
    elif san == "thread":
        env["TSAN_OPTIONS"] = "halt_on_error=1:second_deadlock_stack=1"
    else:
        env["UBSAN_OPTIONS"] = "print_stacktrace=1:halt_on_error=1"
    return env


def _run_test(test: dict, san: str, root: pathlib.Path, http_ffi: pathlib.Path | None) -> tuple[str, str]:
    name = test["name"]
    flags = list(COMMON)
    flags.extend(_san_flag(san))
    flags.extend(test.get("flags", []))
    flags.extend(_pkg_flags(test.get("pkg", []), "cflags"))
    sources = [str(root / s) for s in test["sources"]]
    if test.get("http_ffi"):
        if http_ffi is None:
            return "FAIL", "missing HTTP FFI staticlib"
        link_extra = [str(http_ffi)]
    else:
        link_extra = []
    libs = _pkg_flags(test.get("pkg", []), "libs") + link_extra
    with tempfile.TemporaryDirectory(prefix=f"slime-san-{san}-{name.replace('/', '-')}-") as td:
        td_path = pathlib.Path(td)
        exe = td_path / "test"
        cmd = ["clang", *flags, *sources, "-o", str(exe), *libs]
        proc = subprocess.run(cmd, capture_output=True, text=True)
        if proc.returncode != 0:
            return "COMPILE_FAIL", "\n".join(proc.stderr.splitlines()[:40])
        if test.get("live_probe") and not os.environ.get("SLIME_RUN_LIVE_A11Y"):
            return "COMPILE_OK", "live AT-SPI probe compiles under sanitizer; runtime needs screen reader"
        env = _san_env(san)
        if test.get("lsan_supp"):
            env["LSAN_OPTIONS"] = "suppressions=" + str(root / test["lsan_supp"])
        env.update(test.get("env", {}))
        modes = test.get("modes", [[]])
        if test.get("script"):
            cwd = td_path
            args = [str(exe)]
            timeout = test.get("timeout", 120)
            proc = subprocess.run([sys.executable, str(root / test["script"]), str(exe)],
                                  cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)
            if proc.returncode != 0:
                return "RUN_FAIL", (proc.stdout + proc.stderr)[-3000:]
            return "PASS", ""
        for mode in modes:
            args = []
            for a in test.get("args", []):
                args.append(str(td_path) if a == "{tmpdir}" else a)
            args.extend(mode)
            cwd = td_path
            if test.get("modes"):
                cwd = td_path / f"mode-{len(args)}-{'-'.join(mode) or 'default'}"
                cwd.mkdir(parents=True, exist_ok=True)
            try:
                proc = subprocess.run([str(exe), *args], cwd=cwd, env=env,
                                      capture_output=True, text=True, timeout=test.get("timeout", 120))
            except subprocess.TimeoutExpired:
                return "TIMEOUT", f"{' '.join(mode) or 'default'} exceeded timeout"
            if proc.returncode != 0:
                text = (proc.stdout + proc.stderr)[-3000:]
                return "RUN_FAIL", f"mode {' '.join(mode) or 'default'}: exit {proc.returncode}\n{text}"
    return "PASS", ""


def selftest() -> int:
    if _platform() == "win32":
        print("sanitizer controls require a POSIX host")
        return 1
    cases = {
        "address": ("int main(void){int *p=__builtin_malloc(sizeof(int));*p=1;__builtin_free(p);return *p;}"),
        "thread": ("#include <pthread.h>\nstatic int x;\nstatic void *f(void *p){(void)p;x++;return 0;}\n"
                   "int main(void){pthread_t a,b;pthread_create(&a,0,f,0);pthread_create(&b,0,f,0);"
                   "pthread_join(a,0);pthread_join(b,0);return 0;}"),
        "undefined": ("int main(void){int x=2147483647;volatile int y=x+1;(void)y;return 0;}"),
    }
    with tempfile.TemporaryDirectory(prefix="slime-sanitizer-control-") as td:
        for san, src in cases.items():
            path = pathlib.Path(td) / f"{san}.c"
            path.write_text(src, encoding="utf-8")
            exe = pathlib.Path(td) / san
            cmd = ["clang", "-std=c11", "-O1", "-g", "-fno-omit-frame-pointer",
                   "-fno-sanitize-recover=all", *_san_flag(san), str(path), "-o", str(exe)]
            if san == "thread":
                cmd.insert(-3, "-pthread")
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode != 0:
                print(f"selftest compile failed for {san}: {proc.stderr}")
                return 1
            env = _san_env(san)
            proc = subprocess.run([str(exe)], env=env, capture_output=True, text=True, timeout=60)
            if proc.returncode == 0:
                print(f"selftest FAIL: {san} control unexpectedly passed")
                return 1
            print(f"selftest PASS: {san} caught injected defect (exit {proc.returncode})")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=ROOT)
    parser.add_argument("--sanitizers", default="address,thread,undefined")
    parser.add_argument("--test", action="append", default=[])
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--selftest", action="store_true")
    parser.add_argument("--json-out", type=pathlib.Path)
    args = parser.parse_args()
    if args.selftest:
        return selftest()
    tests = TESTS
    if args.test:
        wanted = set(args.test)
        tests = [t for t in tests if t["name"] in wanted or any(w in t["name"] for w in wanted)]
    if args.list:
        for t in tests:
            print(t["name"])
        return 0
    root = args.root.resolve()
    sanitizers = [s.strip() for s in args.sanitizers.split(",") if s.strip()]
    for s in sanitizers:
        if s not in ("address", "thread", "undefined"):
            print(f"unknown sanitizer {s}", file=sys.stderr)
            return 2
    unlisted = unlisted_tests(root)
    if unlisted:
        print("runtime test files missing from sanitizer manifest: " + ", ".join(unlisted), file=sys.stderr)
        return 1
    http_ffi = None
    if any(t.get("http_ffi") for t in tests):
        http_ffi = _ensure_http_ffi()
    results = []
    failed = 0
    platform = _platform()
    for t in tests:
        if platform not in t.get("platforms", ["darwin", "linux", "win32"]):
            print(f"SKIP_PLATFORM {t['name']} (requires {t.get('platforms')})")
            continue
        for san in sanitizers:
            status, detail = _run_test(t, san, root, http_ffi)
            results.append({"test": t["name"], "sanitizer": san, "status": status})
            print(f"{status:12} {san:9} {t['name']}", flush=True)
            if status not in ("PASS", "COMPILE_OK"):
                failed += 1
                if detail:
                    print(detail, flush=True)
    if args.json_out:
        args.json_out.write_text(json.dumps({"results": results}, indent=2) + "\n", encoding="utf-8")
    passed = sum(1 for r in results if r["status"] == "PASS")
    compiled_only = sum(1 for r in results if r["status"] == "COMPILE_OK")
    print(f"sanitizer summary: {passed} passed, {compiled_only} compile-only live probes, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
