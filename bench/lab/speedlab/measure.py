"""Low-noise process measurement for the speed lab.

Wall time is measured around posix_spawn -> waitid(WNOWAIT) -> wait4.
CPU time and peak RSS come from wait4.  On macOS, XNU's proc_pid_rusage
(RUSAGE_INFO_V6) adds retired instructions, cycles and chip-reported
per-process energy (ri_energy_nj).  Those counters are optional: on hosts
where they are unavailable the lab records None and falls back to time-based
guards.  Every measurement states its source.
"""
from __future__ import annotations

import ctypes
import datetime
import os
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

IS_MACOS = sys.platform == "darwin"
IS_LINUX = sys.platform.startswith("linux")


# --------------------------------------------------------------------------
# macOS rusage_info_v6 (sys/resource.h).  Field order and offsets are checked
# by tests against a small C probe when a compiler is available, and by size.
# --------------------------------------------------------------------------

class _RusageInfoV6(ctypes.Structure):
    _fields_ = [
        ("ri_uuid", ctypes.c_uint8 * 16),
        ("ri_user_time", ctypes.c_uint64),
        ("ri_system_time", ctypes.c_uint64),
        ("ri_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_interrupt_wkups", ctypes.c_uint64),
        ("ri_pageins", ctypes.c_uint64),
        ("ri_wired_size", ctypes.c_uint64),
        ("ri_resident_size", ctypes.c_uint64),
        ("ri_phys_footprint", ctypes.c_uint64),
        ("ri_proc_start_abstime", ctypes.c_uint64),
        ("ri_proc_exit_abstime", ctypes.c_uint64),
        ("ri_child_user_time", ctypes.c_uint64),
        ("ri_child_system_time", ctypes.c_uint64),
        ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_child_interrupt_wkups", ctypes.c_uint64),
        ("ri_child_pageins", ctypes.c_uint64),
        ("ri_child_elapsed_abstime", ctypes.c_uint64),
        ("ri_diskio_bytesread", ctypes.c_uint64),
        ("ri_diskio_byteswritten", ctypes.c_uint64),
        ("ri_cpu_time_qos_default", ctypes.c_uint64),
        ("ri_cpu_time_qos_maintenance", ctypes.c_uint64),
        ("ri_cpu_time_qos_background", ctypes.c_uint64),
        ("ri_cpu_time_qos_utility", ctypes.c_uint64),
        ("ri_cpu_time_qos_legacy", ctypes.c_uint64),
        ("ri_cpu_time_qos_user_initiated", ctypes.c_uint64),
        ("ri_cpu_time_qos_user_interactive", ctypes.c_uint64),
        ("ri_billed_system_time", ctypes.c_uint64),
        ("ri_serviced_system_time", ctypes.c_uint64),
        ("ri_logical_writes", ctypes.c_uint64),
        ("ri_lifetime_max_phys_footprint", ctypes.c_uint64),
        ("ri_instructions", ctypes.c_uint64),
        ("ri_cycles", ctypes.c_uint64),
        ("ri_billed_energy", ctypes.c_uint64),
        ("ri_serviced_energy", ctypes.c_uint64),
        ("ri_interval_max_phys_footprint", ctypes.c_uint64),
        ("ri_runnable_time", ctypes.c_uint64),
        ("ri_flags", ctypes.c_uint64),
        ("ri_user_ptime", ctypes.c_uint64),
        ("ri_system_ptime", ctypes.c_uint64),
        ("ri_pinstructions", ctypes.c_uint64),
        ("ri_pcycles", ctypes.c_uint64),
        ("ri_energy_nj", ctypes.c_uint64),
        ("ri_penergy_nj", ctypes.c_uint64),
        ("ri_secure_time_in_system", ctypes.c_uint64),
        ("ri_secure_ptime_in_system", ctypes.c_uint64),
        ("ri_neural_footprint", ctypes.c_uint64),
        ("ri_lifetime_max_neural_footprint", ctypes.c_uint64),
        ("ri_interval_max_neural_footprint", ctypes.c_uint64),
        ("ri_conclave_footprint", ctypes.c_uint64),
        ("ri_page_wait_time_mach", ctypes.c_uint64),
        ("ri_page_cache_hits", ctypes.c_uint64),
        ("ri_reserved", ctypes.c_uint64 * 6),
    ]


_LIBPROC = None
_LIBPROC_LOADED = False


def _libproc():
    global _LIBPROC, _LIBPROC_LOADED
    if not _LIBPROC_LOADED:
        _LIBPROC_LOADED = True
        if IS_MACOS:
            try:
                lib = ctypes.CDLL("/usr/lib/libproc.dylib")
                lib.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
                lib.proc_pid_rusage.restype = ctypes.c_int
                _LIBPROC = lib
            except OSError:
                _LIBPROC = None
    return _LIBPROC


def _proc_rusage(pid: int) -> dict:
    lib = _libproc()
    if lib is None:
        return {}
    info = _RusageInfoV6()
    rc = lib.proc_pid_rusage(pid, 6, ctypes.byref(info))
    if rc != 0:
        return {}
    return {
        "instructions": int(info.ri_instructions),
        "cycles": int(info.ri_cycles),
        "energy_nj": int(info.ri_energy_nj) if info.ri_energy_nj else None,
        "peak_footprint_bytes": int(info.ri_lifetime_max_phys_footprint),
        "phys_footprint_bytes": int(info.ri_phys_footprint),
        "energy_source": "xnu.proc_pid_rusage.ri_energy_nj" if info.ri_energy_nj else None,
    }


# --------------------------------------------------------------------------
# Linux RAPL (host-wide; only used when readable and run alone)
# --------------------------------------------------------------------------

def _rapl_paths():
    if not IS_LINUX:
        return []
    root = Path("/sys/class/powercap")
    if not root.is_dir():
        return []
    return sorted(p for p in root.glob("intel-rapl:*/energy_uj") if p.is_file())


def _rapl_snapshot():
    out = {}
    for p in _rapl_paths():
        try:
            out[str(p)] = int(p.read_text().strip())
        except (OSError, ValueError):
            pass
    return out


def _rapl_delta(before: dict, after: dict):
    if not before:
        return None, None
    total = 0
    for path, start in before.items():
        end = after.get(path)
        if end is not None and end >= start:
            total += end - start
    return total * 1000, "linux.rapl.intel-rapl.energy_uj(host-wide)"


# --------------------------------------------------------------------------
# Runtime measurements
# --------------------------------------------------------------------------

def _path_string(value) -> bytes:
    return os.fsencode(value)


def run_process(
    argv,
    *,
    cwd=None,
    env=None,
    timeout: float | None = 30.0,
    input_bytes: bytes | None = None,
):
    """Run one process and return timing, memory, counters and captured output.

    The child receives an empty stdin (or `input_bytes` through a pipe), and
    stdout/stderr are captured through unlinked temporary files so large
    compiler diagnostics cannot deadlock a pipe.
    """
    argv = [str(a) for a in argv]
    if not argv:
        raise ValueError("empty argv")
    spawn_env = dict(os.environ if env is None else env)
    devnull_r = os.open(os.devnull, os.O_RDONLY)
    out_file = tempfile.TemporaryFile()
    err_file = tempfile.TemporaryFile()
    in_file = None
    try:
        if input_bytes is not None:
            in_file = tempfile.TemporaryFile()
            in_file.write(input_bytes)
            in_file.flush()
            in_file.seek(0)
            stdin_fd = in_file.fileno()
        else:
            stdin_fd = devnull_r
        file_actions = [
            (os.POSIX_SPAWN_DUP2, stdin_fd, 0),
            (os.POSIX_SPAWN_DUP2, out_file.fileno(), 1),
            (os.POSIX_SPAWN_DUP2, err_file.fileno(), 2),
        ]
        before_rapl = _rapl_snapshot() if (IS_LINUX and _rapl_paths()) else {}
        previous_cwd = os.getcwd() if cwd is not None else None
        t0 = time.perf_counter_ns()
        try:
            if cwd is not None:
                os.chdir(cwd)
            pid = os.posix_spawn(
                os.fsdecode(argv[0]) if not isinstance(argv[0], str) else argv[0],
                argv,
                spawn_env,
                file_actions=file_actions,
            )
        finally:
            if previous_cwd is not None:
                os.chdir(previous_cwd)
        timed_out = [False]

        def on_alarm(_signum, _frame):
            timed_out[0] = True
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

        previous_handler = None
        if timeout is not None and timeout > 0:
            previous_handler = signal.signal(signal.SIGALRM, on_alarm)
            signal.setitimer(signal.ITIMER_REAL, float(timeout))
        try:
            # Block until exit without reaping, so proc_pid_rusage can still
            # read the exited child's final counters.
            siginfo = os.waitid(os.P_PID, pid, os.WEXITED | os.WNOWAIT)
            t1 = time.perf_counter_ns()
        finally:
            if timeout is not None and timeout > 0:
                signal.setitimer(signal.ITIMER_REAL, 0.0)
                if previous_handler is not None:
                    signal.signal(signal.SIGALRM, previous_handler)
        counters = _proc_rusage(pid)
        _, status, ru = os.wait4(pid, 0)
        wall_ns = t1 - t0
        if timed_out[0]:
            exit_code = None
        elif os.WIFEXITED(status):
            exit_code = os.WEXITSTATUS(status)
        elif os.WIFSIGNALED(status):
            exit_code = -os.WTERMSIG(status)
        else:
            exit_code = None
        user_ns = int(ru.ru_utime * 1_000_000_000)
        sys_ns = int(ru.ru_stime * 1_000_000_000)
        maxrss_raw = int(ru.ru_maxrss)
        if IS_MACOS:
            maxrss_bytes = maxrss_raw  # macOS reports bytes
        else:
            maxrss_bytes = maxrss_raw * 1024  # Linux reports KiB
        out_file.seek(0)
        err_file.seek(0)
        stdout = out_file.read().decode("utf-8", "replace")
        stderr = err_file.read().decode("utf-8", "replace")
        energy_nj = counters.get("energy_nj")
        energy_source = counters.get("energy_source")
        if energy_nj is None and before_rapl:
            energy_nj, energy_source = _rapl_delta(before_rapl, _rapl_snapshot())
        peak_bytes = counters.get("peak_footprint_bytes") or maxrss_bytes
        return {
            "wall_ns": wall_ns,
            "user_ns": user_ns,
            "sys_ns": sys_ns,
            "cpu_ns": user_ns + sys_ns,
            "maxrss_bytes": maxrss_bytes,
            "peak_bytes": peak_bytes,
            "instructions": counters.get("instructions"),
            "cycles": counters.get("cycles"),
            "energy_nj": energy_nj,
            "energy_source": energy_source,
            "exit_code": exit_code,
            "timed_out": timed_out[0],
            "stdout": stdout,
            "stderr": stderr,
        }
    finally:
        try:
            os.close(devnull_r)
        except OSError:
            pass
        for fh in (out_file, err_file, in_file):
            if fh is not None:
                try:
                    fh.close()
                except OSError:
                    pass


# --------------------------------------------------------------------------
# Host and tool identity
# --------------------------------------------------------------------------

def _cmd_output(argv) -> str | None:
    try:
        res = subprocess.run(argv, capture_output=True, text=True, timeout=10, check=False)
    except (OSError, subprocess.SubprocessError):
        return None
    if res.returncode != 0:
        return None
    return res.stdout.strip()


def _cpu_brand() -> str:
    if IS_MACOS:
        out = _cmd_output(["sysctl", "-n", "machdep.cpu.brand_string"])
        if out:
            return out
    if IS_LINUX:
        try:
            for line in Path("/proc/cpuinfo").read_text().splitlines():
                if line.lower().startswith("model name"):
                    return line.split(":", 1)[1].strip()
        except OSError:
            pass
    return platform.processor() or "unknown"


def host_info() -> dict:
    return {
        "platform": sys.platform,
        "system": platform.system(),
        "release": platform.release(),
        "machine": platform.machine(),
        "cpu_brand": _cpu_brand(),
        "logical_cpus": os.cpu_count(),
        "python": platform.python_version(),
        "counter_sources": {
            "time": "perf_counter_ns + wait4 rusage",
            "memory": "proc_pid_rusage.ri_lifetime_max_phys_footprint"
            if IS_MACOS
            else "wait4.ru_maxrss",
            "instructions": "proc_pid_rusage.ri_instructions" if IS_MACOS else None,
            "cycles": "proc_pid_rusage.ri_cycles" if IS_MACOS else None,
            "energy": "proc_pid_rusage.ri_energy_nj"
            if IS_MACOS
            else ("linux.rapl.intel-rapl.energy_uj(host-wide)" if _rapl_paths() else None),
        },
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
    }


_SHA_CACHE: dict = {}


def cached_sha256_file(path: Path) -> str:
    path = Path(path).resolve()
    st = path.stat()
    key = (str(path), st.st_mtime_ns, st.st_size)
    value = _SHA_CACHE.get(key)
    if value is None:
        value = sha256_file(path)
        _SHA_CACHE[key] = value
    return value


def tool_identity(path: Path) -> dict:
    """Hash a tool executable and record its version string."""
    version = _cmd_output([str(path), "--version"]) or ""
    return {
        "sha256": cached_sha256_file(path),
        "bytes": Path(path).stat().st_size,
        "version": version,
        "rustc_version": _cmd_output(["rustc", "--version"]) or "",
        "clang_version": (_cmd_output(["clang", "--version"]) or "").splitlines()[0]
        if shutil.which("clang")
        else "",
    }


def sha256_file(path: Path) -> str:
    import hashlib

    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def which_or_raise(name: str) -> Path:
    found = shutil.which(name)
    if not found:
        raise RuntimeError(f"required tool not found on PATH: {name}")
    return Path(found)
