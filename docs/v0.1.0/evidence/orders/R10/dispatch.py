import json
from pathlib import Path
import random
from statistics import median

from ci_perf_guard import measure_check_ms


source = Path("apps/dispatch/server/dispatch.slime").resolve()
compilers = [Path("target/r10/pre-r10-reference/target/release/slime").resolve(),
             Path("target/release/slime").resolve()]
order = [0, 1] * 5
random.Random(10).shuffle(order)
times = [[], []]
for pair, first in enumerate(order):
    for side in [first, 1 - first]:
        times[side].append(measure_check_ms(compilers[side], source))
    print(json.dumps({"pair": pair, "first": first, "base_ms": times[0][-1],
                      "r10_ms": times[1][-1]}))
base, candidate = map(median, times)
print(json.dumps(dict(base_ms=base, r10_ms=candidate, ratio=candidate / base,
                      passed=candidate <= base * 1.02)))
raise SystemExit(int(candidate > base * 1.02))
