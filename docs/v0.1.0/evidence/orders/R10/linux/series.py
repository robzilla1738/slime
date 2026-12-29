from pathlib import Path
from statistics import median
import json
import os

from load import server, latency, p99


binary = Path("target/r10/server")
cpus = sorted(os.sched_getaffinity(0))[:4]
all_samples = {False: [], True: []}
all_ratios = []
for series in range(5):
    samples = {False: [], True: []}
    ratios = []
    with server(binary, 4, cpus) as port:
        for pair in range(10):
            values = {}
            for blocked in ((False, True) if pair % 2 == 0 else (True, False)):
                times = latency(port, blocked)
                values[blocked] = p99(times)
                samples[blocked].extend(times)
                all_samples[blocked].extend(times)
                print(json.dumps(dict(series=series, pair=pair, blocked=blocked,
                                      times=times)), flush=True)
            ratio = values[True] / values[False]
            ratios.append(ratio)
            all_ratios.append(ratio)
    normal, blocked = p99(samples[False]), p99(samples[True])
    print(json.dumps(dict(series=series, paired_ratios=ratios, pooled_p99=[normal, blocked],
                          ratio=blocked / normal, median_ratio=median(ratios),
                          passed=blocked <= 1.10 * normal and median(ratios) <= 1.10)), flush=True)
normal, blocked = p99(all_samples[False]), p99(all_samples[True])
print(json.dumps(dict(series='all', pooled_p99=[normal, blocked], ratio=blocked / normal,
                      median_ratio=median(all_ratios),
                      passed=blocked <= 1.10 * normal and median(all_ratios) <= 1.10)), flush=True)
