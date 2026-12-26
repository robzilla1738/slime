// Exercise the generated W2 column filter directly, including short masks,
// bit 63, overlapping moves and the transition from an intact prefix.
#include "w2_columns_filter.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#ifdef NDEBUG
#error "Field checks require assertions"
#endif

enum { MAX_ROWS = 193 };
typedef struct { void **fields; uint32_t len, capacity; } Layout;
_Static_assert(sizeof(Layout) == sizeof(ColumnsWorld), "unexpected columns layout");

static Layout inspect(const ColumnsWorld *world) {
    Layout layout;
    memcpy(&layout, world, sizeof layout);
    return layout;
}

static void check(ColumnsWorld *world, uint32_t n, uint64_t mask, unsigned phase) {
    w2_columns_init_into(world, n, 100, 0, 193);
    Layout layout = inspect(world);
    assert(layout.len == n && n <= MAX_ROWS);
    float *pos = layout.fields[0], *vel = layout.fields[1], *life = layout.fields[2];
    float expected[MAX_ROWS][5];
    uint32_t count = 0;
    for (uint32_t i = 0; i < n; i++) {
        uint32_t lane = i % 64;
        int live = (mask >> lane) & 1;
        if (phase == 1 && i < 64) live = 1;
        if (phase == 2 && i < 64) live = i != 63;
        if (phase == 3 && i < 64) live = 0;
        if (phase == 4 && i >= 64) live = 1;
        life[i] = live ? (lane % 2 ? 2.f : nextafterf(0.25f, 1.f))
                       : (lane % 2 ? 0.25f : NAN);
        if (live) {
            float *row = expected[count++];
            for (unsigned j = 0; j < 2; j++) {
                row[j] = pos[2*i+j] + vel[2*i+j] * 0.25f;
                row[j+2] = vel[2*i+j];
            }
            row[4] = life[i] - 0.25f;
        }
    }
    w2_columns_filter_only(world);
    Layout after = inspect(world);
    assert(after.fields == layout.fields && after.capacity == layout.capacity && after.len == count);
    for (uint32_t i = 0; i < count; i++) {
        assert(!memcmp(expected[i], pos + 2*i, 2*sizeof(float)));
        assert(!memcmp(expected[i]+2, vel + 2*i, 2*sizeof(float)));
        assert(!memcmp(expected[i]+4, life+i, sizeof(float)));
    }
}

int main(void) {
    ColumnsWorld world = {0};
    unsigned cases = 0;
    for (uint32_t bits = 0; bits < 65536; bits++) {
        uint64_t repeated = UINT64_C(0x0001000100010001) * bits;
        check(&world, 16, bits, 0);
        check(&world, 129, repeated, 2);
        cases += 2;
    }
    const uint64_t masks[] = {0, UINT64_MAX, 1, UINT64_C(1)<<63, UINT64_MAX-1,
        UINT64_C(0x8000000000000001), UINT64_C(0x7fffffffffffffff),
        UINT64_C(0x0001000100010001), UINT64_C(0x0001000100010005),
        UINT64_C(0x5555555555555555), UINT64_C(0x0ff00ff00ff00ff0),
        UINT64_C(0xAAAAAAAAAAAAAAAA), UINT64_C(0x76916a8be2457c3d)};
    for (unsigned n = 1; n <= MAX_ROWS; n++)
        for (unsigned phase = 0; phase < 5; phase++)
            for (unsigned i = 0; i < sizeof masks/sizeof *masks; i++) {
                check(&world, n, masks[i], phase);
                cases++;
            }
    slime_columnsworld_destroy(&world);
    printf("%u W2 column masks passed\n", cases);
}
