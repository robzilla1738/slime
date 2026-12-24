// Compile the same public expectations into each isolated native project.
import { records, offset, selections, expectedRecord } from "./task/cases.mjs";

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
        ${Object.entries(expectedRecord(r, i)).map(([field, expected]) =>
          `if (r.${field} != ${expected}ull) { fputs("row ${i} ${field}\\n", stderr); return 1; }`
        ).join("\n        ")}
    }`;
  });
  for (const { mask, component, start, end, indices } of selections) {
    const n = indices.length;
    const args = `rows, ${records.length}, ${mask}, ${component}u, ${start}ull, ${end}ull`;
    checks.push(`{
        size_t out[] = {${Array(n + 1).fill(99)}};
        ${n ? `assert(select_rows(${args}, out, ${n - 1}) == ${n});
        for (size_t i = 0; i < ${n + 1}; ++i) assert(out[i] == 99);` : ""}
        for (size_t cap = ${n}; cap <= ${n + 1}; ++cap) {
            for (size_t i = 0; i < ${n + 1}; ++i) out[i] = 99;
            assert(select_rows(${args}, out, cap) == ${n});
            ${[...indices, 99].map((value, i) => `assert(out[${i}] == ${value});`).join("\n            ")}
        }
    }`);
  }
  return `#include "client.h"
#include <assert.h>
#include <stdio.h>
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
