"""Read-only Linux host observations for W5. No service instrumentation or privileges."""
import datetime
import json
import os
from pathlib import Path
import sys
import time


def snapshot():
    # Guest ticks are already included in user and nice on Linux.
    cpu = list(map(int, Path("/proc/stat").read_text().splitlines()[0].split()[1:9]))
    disk = next(line.split() for line in Path("/proc/diskstats").read_text().splitlines()
                if line.split()[2] == "vda")
    lazy_ticks = 0
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            name, fields = path.read_text().rsplit(")", 1)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if name.endswith("(ascii-lazyfs"):
            # stat fields 14 and 15 are CPU ticks in user and kernel mode.
            lazy_ticks += sum(map(int, fields.split()[11:13]))
    return time.monotonic(), cpu, int(disk[9]), lazy_ticks


def interval(before, after):
    begin, cpu0, writes0, ticks0 = before
    end, cpu1, writes1, ticks1 = after
    delta = [b - a for a, b in zip(cpu0, cpu1)]
    seconds = end - begin
    percent = 100 / sum(delta)
    fs = os.statvfs("/tmp")
    return {
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "seconds": round(seconds, 3),
        "load1": round(os.getloadavg()[0], 2),
        "idlePct": round(percent * delta[3], 2),
        "ioWaitPct": round(percent * delta[4], 2),
        "stealPct": round(percent * delta[7], 2),
        "vdaMiBWritten": round((writes1 - writes0) / 2048, 2),
        "freeMiB": fs.f_bavail * fs.f_frsize // 2**20,
        # Percent of one core, so parallel work can exceed 100%.
        "lazyCpuPct": None if ticks1 < ticks0 else round(
            (ticks1 - ticks0) * 100 / os.sysconf("SC_CLK_TCK") / seconds, 2),
    }


if __name__ == "__main__":
    stop = Path(sys.argv[1])
    previous = snapshot()
    for _ in range(180):
        time.sleep(30)
        current = snapshot()
        print(json.dumps(interval(previous, current)), flush=True)
        previous = current
        if stop.exists():
            break
