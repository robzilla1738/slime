#include "client.h"

ParseRecordResult parse_line(const uint8_t *input, size_t available, uint32_t declared,
                             uint64_t line, uint64_t offset) {
    uint32_t words[16385] = {0};
    SlimeSlice_U32 slice = {words, 0};
    if (declared <= available && declared <= 65537) {
        for (uint32_t i = 0; i < declared; ++i)
            words[i / 4] |= (uint32_t)input[i] << (8 * (i % 4));
        slice.len = (declared + 3) / 4;
    }
    return lens_parse_record_packed(slice, declared, line, offset);
}

size_t select_rows(const ParseRecordResult *rows, size_t count, uint32_t mask, uint32_t component,
                   uint64_t start, uint64_t end, size_t *out, size_t capacity) {
    size_t matches = 0;
    for (unsigned pass = 0; pass < 2; ++pass) {
        matches = 0;
        for (size_t i = 0; i < count; ++i) {
            const ParseRecordResult *r = rows + i;
            if (!r->status && lens_matches_filter(r->ts_ms, r->level, r->component_id,
                                                  mask, component, start, end)) {
                if (pass) out[matches] = i;
                ++matches;
            }
        }
        if (matches > capacity) break;
    }
    return matches;
}
