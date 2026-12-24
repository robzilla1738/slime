import type { LibModule, ParseRecordResult } from "./lib.mjs";

export function parseLine(lens: LibModule, input: Uint8Array, declared: number, line: bigint, offset: bigint) {
  const fits = declared <= input.byteLength && declared <= 65537;
  const words = new Uint32Array(fits ? Math.ceil(declared / 4) : 0);
  if (fits) {
    for (let i = 0; i < declared; i++) words[i >> 2] |= input[i] << (8 * (i & 3));
  }
  return lens.parse_record_packed(words, declared, line, offset);
}

export function selectRows(lens: LibModule, rows: readonly ParseRecordResult[], mask: number,
                           component: number, start: bigint, end: bigint, out: Uint32Array) {
  const matches = (r: ParseRecordResult) => !r.status &&
    lens.matches_filter(r.ts_ms, r.level, r.component_id, mask, component, start, end);
  const count = rows.reduce((n, r) => n + Number(matches(r)), 0);
  if (count <= out.length) {
    let pos = 0;
    rows.forEach((r, i) => { if (matches(r)) out[pos++] = i; });
  }
  return count;
}
