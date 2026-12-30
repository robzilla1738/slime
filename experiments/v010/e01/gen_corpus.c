// Write the deterministic E01 corpus and oracle expectations.
// Usage: gen_corpus <output-dir>
#include "corpus.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: %s <output-dir>\n", argv[0]);
        return 2;
    }
    E01Corpus *corpus = calloc(1, sizeof(E01Corpus));
    uint32_t *expected = calloc((size_t)E01_OPS * E01_PAIRS, sizeof(uint32_t));
    if (!corpus || !expected) return 3;
    e01_generate(corpus);
    e01_expected(corpus, expected);

    char path[4096];
    snprintf(path, sizeof(path), "%s/corpus.bin", argv[1]);
    FILE *f = fopen(path, "wb");
    if (!f) { perror(path); return 4; }
    if (fwrite(corpus->a, sizeof(uint32_t), E01_PAIRS, f) != E01_PAIRS ||
        fwrite(corpus->b, sizeof(uint32_t), E01_PAIRS, f) != E01_PAIRS ||
        fwrite(corpus->c, sizeof(uint32_t), E01_PAIRS, f) != E01_PAIRS) {
        perror("write corpus.bin");
        return 5;
    }
    fclose(f);

    snprintf(path, sizeof(path), "%s/expected.bin", argv[1]);
    f = fopen(path, "wb");
    if (!f) { perror(path); return 6; }
    if (fwrite(expected, sizeof(uint32_t), (size_t)E01_OPS * E01_PAIRS, f) !=
        (size_t)E01_OPS * E01_PAIRS) {
        perror("write expected.bin");
        return 7;
    }
    fclose(f);

    snprintf(path, sizeof(path), "%s/meta.json", argv[1]);
    f = fopen(path, "wb");
    if (!f) { perror(path); return 8; }
    fprintf(f, "{\"pairs\":%u,\"seed\":\"0xE01E01C0FFEE\",\"ops\":[", E01_PAIRS);
    for (unsigned op = 0; op < E01_OPS; op++) {
        fprintf(f, "%s\"%s\"", op ? "," : "", e01_op_name(op));
    }
    fprintf(f, "],\"strata\":[");
    for (int s = 0; s < E01_STRATUM_COUNT; s++) {
        fprintf(f, "%s{\"name\":\"%s\",\"start\":%u,\"end\":%u}",
                s ? "," : "", E01_STRATA[s].name, E01_STRATA[s].start, E01_STRATA[s].end);
    }
    fprintf(f, "]}\n");
    fclose(f);
    free(corpus);
    free(expected);
    return 0;
}
