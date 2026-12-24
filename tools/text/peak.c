#include "probe.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    const unsigned mib = (unsigned)strtoul(argv[1], NULL, 10);
    if (mib == 0 || mib > 1024) return 2;
    static const uint8_t row[] = "\"\xc3\xa9\xf0\x9f\x98\x80,x\",abc\r\n";
    uint8_t input[512];
    _Static_assert(sizeof(row) == 17, "expected 16-byte record");
    for (size_t i = 0; i < sizeof input; i += 16) memcpy(input + i, row, 16);
    const uint32_t blocks = mib * 2048;
    const uint64_t result = stream_blocks((SlimeSlice_U8){input, sizeof input}, blocks);
    if (result != 416ULL * blocks) {
        fprintf(stderr, "wrong scalar + record count at %u MiB: %" PRIu64 "\n", mib, result);
        return 1;
    }
    struct rusage usage;
    if (getrusage(RUSAGE_SELF, &usage) != 0) return 1;
    uint64_t peak = (uint64_t)usage.ru_maxrss;
#ifndef __APPLE__
    peak *= 1024;
#endif
    printf("%u MiB per parser, %u records, %u scalars, peak RSS %" PRIu64 " bytes\n",
           mib, blocks * 32, blocks * 384, peak);
    return peak == 0 || peak > 64ULL * 1024 * 1024;
}
