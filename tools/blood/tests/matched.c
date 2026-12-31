/* Compile one executable per module against generated headers, with no
   duplicate Blood runtime or hand-declared foreign signatures. */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "original.h"
#include PORT_HEADER

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "fixture %u: %s\n", cases, #expr); return 1; \
} } while (0)
#define LENGTH(a) (sizeof(a) / sizeof((a)[0]))
#define BLOOD_EQ(call, result) do { \
    CHECK((call) == (result)); CHECK(!blood_last_trap_code()); \
} while (0)

#if PAIR == 4
#define ABI(f) _Static_assert(offsetof(W4Parsed, f) == offsetof(bench_w4_W4Parsed, f), #f)
_Static_assert(sizeof(W4Parsed) == sizeof(bench_w4_W4Parsed), "order result");
_Static_assert(_Alignof(W4Parsed) == _Alignof(bench_w4_W4Parsed), "order alignment");
ABI(inserted); ABI(unchanged); ABI(rejected); ABI(conflicts); ABI(parse_errors);
ABI(overflow_flags); ABI(total_cents); ABI(legacy_delta_cents); ABI(record_num);
ABI(byte_start); ABI(byte_end); ABI(field); ABI(kind);
#endif

static int compare(void) {
    const uint32_t sizes[] = {0, 1, 7, 32, 129, 4096};
    const uint32_t seeds[] = {0, 1, 187773, UINT32_MAX};
    unsigned cases = 0;
    for (size_t i = 0; i < LENGTH(sizes); ++i) {
        for (size_t j = 0; j < LENGTH(seeds); ++j) {
            const uint32_t n = sizes[i], seed = seeds[j];
#if PAIR == 2
            for (uint32_t pct = 0; pct <= 100; pct += 25) {
                for (uint32_t pattern = 0; pattern < 3; ++pattern) {
                    int32_t want = w2_combined(n, pct, pattern, seed);
                    BLOOD_EQ(blood_w2_aos_combined(n, pct, pattern, seed), want);
                    BLOOD_EQ(blood_w2_scalar_soa_combined(n, pct, pattern, seed), want);
                    BLOOD_EQ(blood_w2_handle_soa_combined(n, pct, pattern, seed), want);
                    ++cases;
                }
            }
#elif PAIR == 3
            const uint32_t ticks[] = {0, 1, 7, 40};
            for (size_t t = 0; t < LENGTH(ticks); ++t) {
                int32_t want = w3_combined(n, ticks[t], seed);
                BLOOD_EQ(blood_w3_aos_combined(n, ticks[t], seed), want);
                BLOOD_EQ(blood_w3_soa_combined(n, ticks[t], seed), want);
                BLOOD_EQ(blood_w3_id_soa_combined(n, ticks[t], seed), want);
                ++cases;
            }
#elif PAIR == 4
            BLOOD_EQ(blood_w4_combined_legacy(n, seed), w4_combined_legacy(n, seed));
            ++cases;
#else
#error Unknown module
#endif
        }
    }
#if PAIR == 4
    const int64_t prior[] = {-1, 17, 29, -1, INT64_MAX};
    const char *records[] = {
        "", "\n", "1,17\n2,0\n3,-8\n", "0,12\r\n1,17\r\n2,29\r\n",
        "1,12\n2,0\nbad\n,1\n", "1,x\n2,-\n3,0", "2,3,4\n", "1,",
        "0,9223372036854775807\n9,1\n", "2,-9223372036854775808\n",
        "1,9223372036854775808\n", "18446744073709551616,0\n",
        "0,12345678901234567890123456789012345678901234567890123456789012345\n"
    };
    for (size_t i = 0; i < LENGTH(records); ++i) {
        const uint8_t *bytes = (const uint8_t *)records[i];
        const size_t len = strlen(records[i]);
        for (size_t used = 0; used <= LENGTH(prior); ++used) {
            bench_w4_W4Parsed a = blood_w4_parse_and_decide(bytes, len, prior, used);
            CHECK(!blood_last_trap_code());
            W4Parsed b = w4_parse_and_decide((SlimeSlice_U8){bytes, len},
                                            (SlimeSlice_I64){prior, used});
            CHECK(memcmp(&a, &b, sizeof(a)) == 0);
            ++cases;
        }
    }
#endif
    printf("W%d %u matched fixtures\n", PAIR, cases);
    return 0;
}

int main(void) {
    if (blood_thread_enter()) return 2;
    int rc = compare();
    if (blood_last_trap_code()) fprintf(stderr, "%s\n", blood_last_trap_msg());
    blood_thread_leave();
    return rc;
}
