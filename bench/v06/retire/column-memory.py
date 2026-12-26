"""Compare fresh-process peaks for W2 column libraries built for macOS."""
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile

DRIVER = r'''
#include "w2_columns_filter.h"
#include <inttypes.h>
#include <stdio.h>
#include <sys/resource.h>

int main(void) {
    const uint32_t rates[] = {0, 1, 10, 50, 90, 99, 100};
    for (unsigned i = 0; i < sizeof rates / sizeof *rates; ++i) {
        unsigned patterns = rates[i] == 0 || rates[i] == 100 ? 1 : 3;
        for (unsigned j = 0; j < patterns; ++j)
            printf("%" PRId32 " ", w2_columns_combined(50000, rates[i], j, 424242));
    }
    struct rusage usage;
    if (getrusage(RUSAGE_SELF, &usage)) return 1;
    printf("%ld\n", usage.ru_maxrss);
}
'''


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def compare(dirs, scratch):
    objects = [d / "libw2_columns_filter.o" for d in dirs]
    headers = [digest(d / "w2_columns_filter.h") for d in dirs]
    if len(set(headers)) != 1:
        raise ValueError("column headers differ")
    challenge = Path(__file__).parent.parent / "m5-max/retire/packed/challenge.txt"
    oracle = [int(line.split(",")[-1]) for line in challenge.read_text().splitlines() if "%_" in line]
    if len(oracle) != 17:
        raise ValueError("wrong input count")
    peaks = [[] for _ in objects]
    # Balance linker and execution order. Reusing the same binary for every
    # launch would hide page variation between equivalent links.
    for link in range(6):
        binaries = [scratch / f"run{link}_{i ^ (link % 2)}" for i in range(2)]
        for j in range(2):
            i = j ^ (link % 2)
            subprocess.run(["/usr/bin/clang", "-std=c11", "-O2", "-I", dirs[i], "-x", "c", "-",
                            "-x", "none", objects[i], "-o", binaries[i]],
                           input=DRIVER, text=True, check=True)
        for repeat in range(6):
            for j in range(2):
                i = j ^ (repeat % 2) ^ (link % 2)
                values = list(map(int, subprocess.check_output([binaries[i]]).split()))
                if values[:-1] != oracle or values[-1] <= 0:
                    raise ValueError((i, link, repeat, values))
                peaks[i].append(values[-1])
    return dict(driver=digest(Path(__file__)), challenge=digest(challenge), header=headers[0],
                objects=list(map(digest, objects)), peak_rss_bytes=peaks,
                median_bytes=list(map(statistics.median, peaks)), maximum_bytes=list(map(max, peaks)))


if __name__ == "__main__":
    if sys.platform != "darwin" or len(sys.argv) != 3:
        raise SystemExit("On macOS pass the two build directories containing the W2 object and header")
    with tempfile.TemporaryDirectory() as directory:
        print(json.dumps(compare(list(map(Path, sys.argv[1:])), Path(directory)), indent=2))
