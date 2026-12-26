// Internal W2 layout probe. Vary every possible first survivor, including a
// second retain with an existing FIFO. Production consumers use opaque handles.
#include "w2_stable_filter.h"
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

typedef struct { uint32_t generation, dense, flags; } Slot;
typedef struct {
    void **columns;
    uint32_t length, capacity, id, slot_count, slot_capacity;
    Slot *slots;
    uint32_t *dense, *free_ids;
    uint32_t head, tail, free_count;
} Table;

static Table inspect(const FilterWorld *world) {
    Table t;
    _Static_assert(2 * sizeof t == sizeof *world, "unexpected table layout");
    memcpy(&t, world, sizeof t);
    return t;
}

enum { PREFIX_LIMIT = 99, LIMIT = 8195 };

static int survives(uint32_t i, uint32_t first, uint32_t pattern) {
    if (i <= first) return i == first;
    if (!pattern) return i % 3 != 0;
    if (pattern == 10) return i > 1;
    if (pattern == 11) return 0;
    // First row survives, second opens a hole. Repeat all four-bit masks
    // to cover every combination of two consecutive pairs.
    if (pattern >= 16) return i >= 2 && ((pattern >> ((i - 2) % 4)) & 1);
    // Alternate unpredictable blocks and runs, including switches in the
    // middle of a batch. Phase 3 deliberately misleads the sample.
    uint32_t offset = i - first - 1;
    uint32_t lane = offset % 2048;
    switch ((pattern + offset / 2048) % 4) {
        case 0: return (lane / 128) % 2;
        case 1: return (0x5c759e31u >> (lane % 32)) & 1;
        case 2: return lane % 2;
        default: return lane < 32 ? (0x5c759e31u >> lane) & 1 : lane >= 1024;
    }
}

static void check(FilterWorld *world, uint32_t first, int exhaust, int boundary, uint32_t pattern) {
    Table t = inspect(world);
    if (!t.length) return;
    static uint32_t before[5 * LIMIT], after[5 * LIMIT], fifo[LIMIT], survivors[LIMIT];
    static uint32_t generation[LIMIT], flags[LIMIT];
    assert(t.slot_count <= LIMIT);
    uint32_t live = 0, free_count = t.free_count;
    for (uint32_t i = 0; i < t.free_count; i++)
        fifo[i] = t.free_ids[(t.head + i) % t.slot_capacity];
    for (uint32_t i = 0; i < t.slot_count; i++) {
        generation[i] = t.slots[i].generation;
        flags[i] = t.slots[i].flags;
    }
    float *life = t.columns[2];
    const float rejected[] = {NAN, -INFINITY, -0.f, 0.f, 0.25f, nextafterf(0.25f, 0.f)};
    for (uint32_t i = 0; i < t.length; i++) {
        uint32_t id = t.dense[i];
        if (exhaust && i % 5 == 0) generation[id] = t.slots[id].generation = UINT32_MAX;
        if (survives(i, first, pattern)) {
            life[i] = i == first ? nextafterf(0.25f, 1.f) : (i % 2 ? 2.f : INFINITY);
            survivors[live++] = id;
        } else {
            // A negative value can mask an inverted comparison by forcing
            // scalar replay. Also exercise groups of exact threshold values.
            life[i] = boundary ? 0.25f : rejected[i % (sizeof rejected / sizeof *rejected)];
            if (generation[id] == UINT32_MAX) {
                flags[id] = 2;
            } else {
                flags[id] = 0;
                generation[id]++;
                fifo[free_count++] = id;
            }
        }
    }
    assert(w2_field_bits(world, (SlimeMutSlice_U32){before, 5 * LIMIT}) == 5 * t.length);
    // Compute the reference before compaction overwrites the old dense map.
    static float want[5 * LIMIT];
    for (uint32_t i = 0; i < live; i++) {
        float *row = want + 5 * i;
        memcpy(row, before + 5 * t.slots[survivors[i]].dense, 5 * sizeof(float));
        row[0] += row[2] * 0.25f;
        row[1] += row[3] * 0.25f;
        row[4] -= 0.25f;
    }
    w2_filter_only(world);
    Table out = inspect(world);
    assert(out.length == live && out.free_count == free_count);
    assert(out.head == t.head && out.head < out.slot_capacity && out.tail < out.slot_capacity);
    assert(out.tail == (out.head + free_count) % out.slot_capacity);
    assert(w2_field_bits(world, (SlimeMutSlice_U32){after, 5 * LIMIT}) == 5 * live);
    assert(!memcmp(want, after, live * 5 * sizeof(float)));
    for (uint32_t i = 0; i < live; i++) {
        assert(out.dense[i] == survivors[i]);
        assert(out.slots[survivors[i]].dense == i);
    }
    for (uint32_t i = 0; i < free_count; i++)
        assert(out.free_ids[(out.head + i) % out.slot_capacity] == fifo[i]);
    for (uint32_t i = 0; i < t.slot_count; i++) {
        assert(out.slots[i].generation == generation[i]);
        assert(out.slots[i].flags == flags[i]);
    }
}

int main(void) {
    unsigned cases = 0;
    for (uint32_t n = 1; n <= PREFIX_LIMIT; n++) {
        for (uint32_t first = 0; first <= n; first++) {
            for (int mode = 0; mode < 4; mode++) {
                int exhaust = mode & 1, boundary = mode >> 1;
                FilterWorld world = {0};
                w2_init_plain_into(&world, n, 100, 0, n * 100 + first);
                check(&world, first, exhaust, boundary, 0);
                check(&world, inspect(&world).length, exhaust, boundary, 0);
                slime_filterworld_destroy(&world);
                cases++;
            }
        }
    }
    printf("%u W2 prefix cases passed\n", cases);
    cases = 0;
    const uint32_t sizes[] = {255, 256, 257, 258, 259, 2047, 2048, 2049, 2050,
                              2051, 2305, 2306, 4097, 4098, 6147, LIMIT};
    for (size_t k = 0; k < sizeof sizes / sizeof *sizes; k++) {
        for (uint32_t first = 0; first < 32; first++) {
            for (uint32_t pattern = 1; pattern <= 4; pattern++) {
                FilterWorld world = {0};
                w2_init_plain_into(&world, sizes[k], 100, 0, first + 1);
                Table t = inspect(&world);
                assert(!t.free_count && t.length == sizes[k]);
                // Start an empty ring close to wrap with a nonidentity slot map.
                t.head = t.tail = t.slot_capacity - 2;
                for (uint32_t i = 0; i < t.length; i++) {
                    t.dense[i] = t.length - 1 - i;
                    t.slots[t.dense[i]].dense = i;
                }
                memcpy(&world, &t, sizeof t);
                check(&world, first, 1, 0, pattern);
                check(&world, 1, 1, 1, pattern + 1);
                check(&world, inspect(&world).length, 0, 0, 0);
                slime_filterworld_destroy(&world);
                cases++;
            }
        }
    }
    printf("%u W2 mixed cases passed\n", cases);

    // Row zero survives and row one opens a hole. Start one cell before
    // the requested space so this first retirement consumes exactly one.
    cases = 0;
    const uint32_t space[] = {1, 2, 30, 31, 32, 33, 63, 255, 256, 2047, 2048, 2049};
    for (size_t k = 0; k < sizeof space / sizeof *space; k++) {
        for (uint32_t pattern = 10; pattern <= 11; pattern++) {
            for (int exhaust = 0; exhaust <= 1; exhaust++) {
                FilterWorld world = {0};
                w2_init_plain_into(&world, LIMIT, 100, 0, space[k]);
                Table t = inspect(&world);
                assert(t.free_count == 0 && t.slot_capacity > space[k]);
                t.head = t.tail = t.slot_capacity - space[k] - 1;
                memcpy(&world, &t, sizeof t);
                check(&world, 0, exhaust, 1, pattern);
                check(&world, 0, 0, 0, 11);
                slime_filterworld_destroy(&world);
                cases++;
            }
        }
    }
    // Finish precisely on the physical boundary. The committed tail
    // must already be normalized when there is no next batch.
    for (size_t k = 0; k < sizeof space / sizeof *space; k++) {
        FilterWorld world = {0};
        w2_init_plain_into(&world, space[k] + 2, 100, 0, space[k]);
        Table t = inspect(&world);
        t.head = t.tail = t.slot_capacity - space[k] - 1;
        memcpy(&world, &t, sizeof t);
        check(&world, 0, 0, 1, 11);
        assert(inspect(&world).tail == 0);
        slime_filterworld_destroy(&world);
        cases++;
    }
    printf("%u W2 queue edge cases passed\n", cases);

    cases = 0;
    const uint32_t lengths[] = {3, 4, 5, 6, 7, 33, 34, 35, 36, 37, 65, 66, 67,
                                2049, 2050, 2051, 2052, 2053};
    const uint32_t room[] = {0, 31, 32, 33};
    for (size_t i = 0; i < sizeof lengths / sizeof *lengths; i++) {
        for (size_t j = 0; j < sizeof room / sizeof *room; j++) {
            if (room[j] && room[j] + 1 > lengths[i]) continue;
            for (uint32_t mask = 0; mask < 16; mask++) {
                for (int exhaust = 0; exhaust <= 1; exhaust++) {
                    FilterWorld world = {0};
                    w2_init_plain_into(&world, lengths[i], 100, 0, 1 + mask);
                    Table t = inspect(&world);
                    assert(!t.free_count && t.length == lengths[i]);
                    if (room[j]) t.head = t.tail = t.slot_capacity - room[j] - 1;
                    else t.head = t.tail = 0;
                    memcpy(&world, &t, sizeof t);
                    check(&world, 0, exhaust, 1, 16 + mask);
                    check(&world, 0, 0, 0, 11);
                    slime_filterworld_destroy(&world);
                    cases++;
                }
            }
        }
    }
    printf("%u W2 paired row cases passed\n", cases);
}
