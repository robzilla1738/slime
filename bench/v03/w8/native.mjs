// Compile the same public expectations into each isolated native project.
import { records, offset, selections } from "./task/cases.mjs";

export function nativeChecks() {
  const checks = records.map((r, i) => {
    const bytes = r.bytes.length ? r.bytes.join(",") : "0";
    return `{
        static const uint8_t source[] = {${bytes}};
        uint8_t *copy = NULL;
        if (${r.bytes.length}) {
            copy = (uint8_t *)malloc(sizeof source);
            assert(copy);
            memcpy(copy, source, sizeof source);
        }
        rows[${i}] = parse_line(copy, ${r.bytes.length}, ${r.declared}u, ${i + 1}, ${offset}ull);
        if (copy) assert(!memcmp(copy, source, sizeof source));
        free(copy);
        ParseRecordResult r = rows[${i}];
        assert(r.line_num == ${i + 1} && r.byte_offset == ${offset}ull);
        assert(r.status == ${r.status} && r.byte_len == ${r.length ?? r.declared}u);
        assert(r.error_field == ${r.field} && r.error_byte_offset == ${r.status ? offset + BigInt(r.error) : 0n}ull);
        ${r.status ? "" : `assert(r.ts_ms == ${r.timestamp}ull && r.level == ${r.level} && r.component_id == ${r.component}u);`}
    }`;
  });
  for (const { mask, component, start, end, indices } of selections) {
    const n = indices.length;
    const args = `rows, ${records.length}, ${mask}, ${component}u, ${start}ull, ${end}ull`;
    checks.push(`{
        size_t out[] = {${Array(n + 1).fill(99)}};
        ${n ? `assert(select_rows(${args}, out, ${n - 1}) == ${n});
        for (size_t i = 0; i < ${n + 1}; ++i) assert(out[i] == 99);` : ""}
        assert(select_rows(${args}, out, ${n}) == ${n});
        ${[...indices, 99].map((value, i) => `assert(out[${i}] == ${value});`).join("\n        ")}
    }`);
  }
  return `#include "client.h"
#include <assert.h>
#include <stdlib.h>
#include <string.h>
int main(void) {
    assert(lens_contract_version() == 1);
    ParseRecordResult rows[${records.length}];
    ${checks.join("\n    ")}
    assert(select_rows(NULL, 0, 15, 0, 0, 0, NULL, 0) == 0);
    return 0;
}\n`;
}
