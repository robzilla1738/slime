/* A standalone downstream consumer. Compile as C11 or C++17 against only
 * lens_core.h and liblens_core.a, with no toolkit or application headers. */
#include "lens_core.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    static const char *const rows[] = {
        "{\"ts_ms\":1030,\"level\":\"INFO\",\"component\":\"api\",\"msg\":\"ok\"}",
        "{\"ts_ms\":2042,\"level\":\"ERROR\",\"component\":\"api\",\"msg\":\"retry\"}",
        "{\"ts_ms\":2043,\"level\":\"ERROR\",\"component\":\"db\",\"msg\":\"timeout\"}"
    };
    uint64_t ts[3], line[3], off[3], offset = 0;
    uint32_t level[3], component[3], length[3];
    assert(lens_contract_version() == 1);
    for (unsigned i = 0; i < 3; ++i) {
        uint32_t words[32] = {0};
        const size_t bytes = strlen(rows[i]);
        assert(bytes < sizeof words);
        for (size_t j = 0; j < bytes; ++j)
            words[j / 4] |= ((uint32_t)(unsigned char)rows[i][j]) << ((j % 4) * 8);
        const SlimeSlice_U32 input = {words, (bytes + 3) / 4};
        const ParseRecordResult r = lens_parse_record_packed(input, (uint32_t)bytes, i + 1, offset);
        assert(!r.status && r.byte_offset == offset && r.byte_len == bytes);
        ts[i] = r.ts_ms;
        line[i] = r.line_num;
        off[i] = r.byte_offset;
        length[i] = r.byte_len;
        level[i] = r.level;
        component[i] = r.component_id;
        offset += bytes + 1;
    }
    const SlimeSlice_U64 times = {ts, 3}, lines = {line, 3}, positions = {off, 3};
    const SlimeSlice_U32 levels = {level, 3}, components = {component, 3}, lengths = {length, 3};
    const SelectionPage16 page = lens_select_page16(times, levels, components, 8, component[0], 0, 3000, 0);
    assert(page.page_count == 1 && page.total_matched == 1 && page.i0 == 1);
    const HistogramBlock16 histogram = lens_histogram_block16(times, levels, components, 15, 0, 0,
                                                              3000, 1000, 1000, 2, 0);
    assert(histogram.b0 == 1 && histogram.b1 == 2 && histogram.total_matched == 3);
    const QuerySummary result = lens_soa_query_summary(times, levels, components, positions, lengths,
                                                       lines, 8, component[0], 0, 3000);
    assert(result.matched_rows == 1 && result.matched_export_bytes == length[1] + 1);
    assert(result.selection_digest ==
           lens_digest_row(lens_digest_init(), 2, 2042, 3, component[0], off[1], length[1]));
    puts(rows[page.i0]);
    return 0;
}
