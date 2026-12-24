#include "client.h"
#include <algorithm>
#include <array>

ParseRecordResult parse_line(const uint8_t *input, size_t available, uint32_t declared,
                             uint64_t line, uint64_t offset) {
    std::array<uint32_t, 16385> words{};
    const bool fits = declared <= available && declared <= 65537;
    if (fits) {
        for (size_t i = 0; i < declared; ++i)
            words[i / 4] |= uint32_t(input[i]) << (8 * (i % 4));
    }
    return lens_parse_record_packed({words.data(), fits ? (declared + 3) / 4 : 0},
                                    declared, line, offset);
}

size_t select_rows(const ParseRecordResult *rows, size_t count, uint32_t mask, uint32_t component,
                   uint64_t start, uint64_t end, size_t *out, size_t capacity) {
    if (!count) return 0;
    const auto matches = [=](const ParseRecordResult &r) {
        return !r.status && lens_matches_filter(r.ts_ms, r.level, r.component_id,
                                                mask, component, start, end);
    };
    const size_t total = std::count_if(rows, rows + count, matches);
    if (total <= capacity)
        for (size_t i = 0; i < count; ++i)
            if (matches(rows[i])) *out++ = i;
    return total;
}
