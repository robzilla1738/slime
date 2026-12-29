"""Run both R08 servers with kernel-enforced Linux CPU affinity."""

import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def trial(driver: str, binary: str, cpus: list[int], workers: str, *args: str) -> dict:
    mask = ",".join(map(str, cpus))
    env = dict(os.environ, R08_SERVER=binary, R08_CPUS=mask, SLIME_TASK_WORKERS=workers)
    result = subprocess.run(
        ["node", HERE / driver, HERE / "pinned-server.sh", *args],
        check=True, stdout=subprocess.PIPE, text=True, env=env, timeout=120,
    )
    row = json.loads(result.stdout)
    print(json.dumps(dict(row, cpus=cpus)), flush=True)
    return row


def run(order: str, http: str) -> None:
    available = sorted(os.sched_getaffinity(0))
    if len(available) < 4:
        raise RuntimeError(f"need four allowed CPUs, got {available}")
    for n in (1, 2, 4):
        trial("w5_r08_driver.mjs", order, available[:n], str(n))
    trial("w5_r08_driver.mjs", order, available, "default")

    ratios = []
    for pair in range(10):
        p99 = {}
        for idle in ((0, 1000) if pair % 2 == 0 else (1000, 0)):
            row = trial("idle_p99.mjs", http, available[:1], "1", str(idle))
            if row["exit"] != 0 or row["stderr"] or row["n"] != 5000:
                raise RuntimeError(f"invalid latency trial: {row}")
            p99[idle] = row["p99"]
        ratios.append(p99[1000] / p99[0])
    print(json.dumps({"paired_p99_ratios": ratios, "median": median(ratios)}))
    for n in (1, 2, 4):
        trial("mixed.mjs", http, available[:n], str(n))
    trial("mixed.mjs", http, available, "default")
    if median(ratios) > 1.10:
        raise RuntimeError("1,000 idle clients cost over 10% at p99")


if __name__ == "__main__":
    os.environ["R08_REQUESTS"] = "5000"
    run(*sys.argv[1:])
