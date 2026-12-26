// Scalar reference keyed by insertion order. Refill every hole between passes
// so a stale Id can be checked both before and after its slot is reused.
#include "mixed_retain.h"
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { CAP = 4099, PASSES = 3, WORDS = 4, ALTERNATING = 72 };
static const float scales[PASSES] = {0.25f, 0.5f, -0.25f};
static const uint64_t base = UINT64_C(0xabcdefff00000001);

typedef struct { float score, step, limit; int live; } Sample;
static Sample rows[PASSES * CAP];
static uint64_t observed[WORDS * (PASSES + 2) * CAP];
static unsigned length, pattern, pass, inserted, live;
static uint64_t handles, survivors;
static unsigned even_chunks, odd_chunks, short_even;

static int keep(unsigned i) {
    if (pattern >= ALTERNATING) {
        unsigned phase = pattern % 2;
        // Test both phases at the start, behind one hole, and with a
        // phase switch every chunk. The output and input can overlap.
        unsigned mode = (pattern - ALTERNATING) / 2;
        if (mode == 1 && i < 64) return i != 63;
        if (mode == 2) phase ^= (i / 64) % 2;
        return i % 2 == phase;
    }
    switch (pattern) {
    case 0: return 0;
    case 1: return 1;
    case 2: return i % 64 == 63;
    case 3: return i % 64 != 0;
    case 4: return i % 2;
    case 5: return i % 129 >= 64;
    case 6: return i < 32 ? 0 : (i * 2654435761u) >> 31;
    case 7: return i % 2048 < 32 ? i % 2 : i % 2048 >= 1024;
    default: return ((i + pass) * 2654435761u >> 26) < pattern - 8;
    }
}

static void refill(History *h) {
    static float input[3 * CAP];
    unsigned count = length - live;
    for (unsigned i = 0; i < count; i++) {
        float score = 8.f * (1 + inserted % 31);
        float step = ((int)(inserted % 7) - 3) * 0.5f;
        float next = score + step;
        float limit = next - score * scales[pass];
        if (keep(i)) {
            // Some rows survive exactly one round. NaNs must survive !=.
            if (pattern < ALTERNATING && pass + 1 < PASSES && i % 3 == 0)
                limit = next + score * scales[pass] - next * scales[pass + 1];
            else
                limit = i % 5 ? limit + 1.f : NAN;
        }
        input[3*i] = score;
        input[3*i+1] = step;
        input[3*i+2] = limit;
        rows[inserted++] = (Sample){score, step, limit, 1};
    }
    append(h, base + inserted - count, count, (SlimeSlice_F32){input, 3 * count});
    live += count;
}

static uint32_t bits(float value) {
    uint32_t word;
    memcpy(&word, &value, sizeof word);
    return word;
}

static void expect(unsigned offset, uint64_t want, const char *kind) {
    if (observed[offset] == want) return;
    fprintf(stderr, "n=%u pattern=%u pass=%u %s word %u expected %" PRIx64 " got %" PRIx64 "\n",
            length, pattern, pass, kind, offset, want, observed[offset]);
    exit(1);
}

static void check_row(unsigned i, unsigned offset, const char *kind) {
    Sample row = rows[i];
    expect(offset, base+i, kind);
    expect(offset+1, bits(row.score), kind);
    expect(offset+2, bits(row.step), kind);
    expect(offset+3, bits(row.limit), kind);
}

static void check(History *h) {
    memset(observed, 0xff, WORDS * (2 * live + inserted) * sizeof *observed);
    unsigned words = snapshot(h, (SlimeMutSlice_U64){observed, WORDS * (PASSES + 2) * CAP});
    if (words != WORDS * (2 * live + inserted)) {
        fprintf(stderr, "n=%u pattern=%u pass=%u expected %u words got %u\n",
                length, pattern, pass, WORDS * (2 * live + inserted), words);
        exit(1);
    }
    unsigned dense = 0;
    for (unsigned i = 0; i < inserted; i++) {
        unsigned handle = WORDS * (2 * live + i);
        if (rows[i].live) {
            check_row(i, WORDS * dense, "columns");
            check_row(i, WORDS * (live + dense), "table");
            check_row(i, handle, "handle");
            dense++;
        } else {
            expect(handle, 0, "stale handle");
        }
    }
    handles += inserted;
    survivors += live;
}

static void run(void) {
    History h = {0};
    reset(&h, length);
    live = inserted = 0;
    for (pass = 0; pass < PASSES; pass++) {
        refill(&h);
        check(&h);
        uint64_t mask = 0;
        unsigned lane = 0;
        for (unsigned i = 0; i < inserted; i++) {
            Sample *row = &rows[i];
            if (!row->live) continue;
            float old = row->score;
            row->score += row->step;
            row->step = old * scales[pass];
            if (row->score == row->step + row->limit) {
                row->live = 0;
                live--;
            } else {
                mask |= UINT64_C(1) << lane;
            }
            if (++lane == 64) {
                even_chunks += mask == UINT64_C(0x5555555555555555);
                odd_chunks += mask == UINT64_C(0xaaaaaaaaaaaaaaaa);
                lane = 0;
                mask = 0;
            }
        }
        // A 63-row tail can have the same bits as a full even chunk.
        short_even += lane == 63 && mask == UINT64_C(0x5555555555555555);
        compact(&h, scales[pass]);
        check(&h);
    }
    slime_history_destroy(&h);
}

int main(void) {
    unsigned cases = 0;
    for (length = 0; length <= CAP; length++) {
        if (length > 131 && (length + 3) % 2048 > 6) continue;
        for (pattern = 0; pattern < ALTERNATING + 6; pattern++) {
            run();
            cases++;
        }
    }
    printf("{\"cases\":%u,\"passes\":%u,\"handleChecks\":%" PRIu64 ",\"densePairs\":%" PRIu64
           ",\"evenChunks\":%u,\"oddChunks\":%u,\"shortEven\":%u}\n",
           cases, cases * PASSES, handles, survivors, even_chunks, odd_chunks, short_even);
}
