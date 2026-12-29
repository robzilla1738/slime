#ifndef E01_CORPUS_H
#define E01_CORPUS_H

#include <stdint.h>

#define E01_PAIRS 1000000u
#define E01_OPS 6u

enum {
    E01_OP_ADD = 0,
    E01_OP_MUL = 1,
    E01_OP_DIV = 2,
    E01_OP_SQRT = 3,
    E01_OP_FMA = 4,
    E01_OP_LT = 5
};

typedef struct {
    uint32_t a[E01_PAIRS];
    uint32_t b[E01_PAIRS];
    uint32_t c[E01_PAIRS];
} E01Corpus;

typedef struct {
    const char *name;
    uint32_t start;
    uint32_t end;
} E01Stratum;

extern const E01Stratum E01_STRATA[];
extern const int E01_STRATUM_COUNT;

void e01_generate(E01Corpus *corpus);
void e01_expected(const E01Corpus *corpus, uint32_t *expected /* [E01_OPS][E01_PAIRS] */);
const char *e01_op_name(unsigned op);

#endif
