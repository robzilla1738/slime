import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { loadLib } from "./lib.mjs";
import { parse, select } from "./client-api.mjs";
import { records, offset, selections } from "./cases.mjs";

const lens = await loadLib(readFileSync(new URL("./lib.wasm", import.meta.url)));
assert.equal(lens.contract_version(), 1);
const rows = records.map((r, index) => {
  const input = new Uint8Array(r.bytes);
  const row = parse(lens, input, r.declared, BigInt(index + 1), offset);
  assert.deepEqual(input, new Uint8Array(r.bytes));
  input.fill(0);
  assert.equal(row.line_num, BigInt(index + 1));
  assert.equal(row.byte_offset, offset);
  assert.equal(row.byte_len, r.length ?? r.declared);
  assert.equal(row.status, r.status);
  assert.equal(row.error_byte_offset, r.status ? offset + BigInt(r.error) : 0n);
  assert.equal(row.error_field, r.field);
  if (!r.status) {
    assert.equal(row.ts_ms, r.timestamp);
    assert.equal(row.level, r.level);
    assert.equal(row.component_id, r.component);
  }
  return row;
});
const old = lens.exports.memory.buffer;
lens.exports.memory.grow(1);
assert.notEqual(old, lens.exports.memory.buffer);
assert.deepEqual(parse(lens, new Uint8Array(records[0].bytes), records[0].declared, 1n, offset), rows[0]);
for (const { mask, component, start, end, indices } of selections) {
  const output = new Uint32Array(indices.length + 1).fill(99);
  if (indices.length) {
    assert.equal(select(lens, rows, mask, component, start, end, output.subarray(0, indices.length - 1)), indices.length);
    assert(output.every(value => value === 99));
  }
  assert.equal(select(lens, rows, mask, component, start, end, output.subarray(0, indices.length)), indices.length);
  assert.deepEqual([...output], [...indices, 99]);
}
assert.equal(select(lens, [], 15, 0, 0n, 0n, new Uint32Array()), 0);
