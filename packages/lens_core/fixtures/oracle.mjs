// Independent expected results for the valid, safely representable fixture corpus.
// Malformed input and 64-bit boundaries have separate explicit expectations.
import assert from "node:assert/strict";
export function select(input, {levels, component, origin, width=1000, bins=16, spike} = {}) {
  const histogram = Array(bins).fill(0);
  const lines = [], chunks = [];
  let line=0, start=0;
  while (start<input.length) {
    const nl=input.indexOf(10,start);
    const end=nl<0 ? input.length : nl;
    const bytes=input.subarray(start,input[end-1]===13 ? end-1 : end);
    const r=JSON.parse(new TextDecoder("utf8",{fatal:true}).decode(bytes));
    assert(Number.isSafeInteger(r.ts_ms) && r.ts_ms>=0);
    start=end+1;
    line++;
    origin ??= r.ts_ms;
    if (levels && !levels.includes(r.level)) continue;
    if (component!==undefined && r.component!==component) continue;
    const bin=Math.floor((r.ts_ms-origin)/width);
    if (bin>=0 && bin<bins) histogram[bin]++;
    if (spike!==undefined && bin!==spike) continue;
    lines.push(line);
    chunks.push(bytes,Buffer.from("\n"));
  }
  return {lines,histogram,bytes:Buffer.concat(chunks)};
}
