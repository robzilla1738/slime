import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const out = process.argv[2];
const { loadMain } = await import(pathToFileURL(path.join(out, "main.mjs")));
const m = await loadMain(fs.readFileSync(path.join(out, "main.wasm")));
const ones = new Uint32Array(60000).fill(1);
const b = m.fresh();
m.fill(b, 20000);
const held = [b];
for (let i = 0; i < 3; i++) {
  assert.equal(m.total(ones),60000);
  const c = m.fresh();
  m.fill(c,20000);
  held.push(c);
}
const sizes = [1000, 0, 31, 997, 2, 512, 777, 16];
for (const n of sizes) assert.equal(m.churn(n),n);
const highWater = m.memory.buffer.byteLength;
for (let i = 0; i < 1000; i++) {
  const n = sizes[i % sizes.length];
  assert.equal(m.churn(n),n);
  if (i % 50 === 0) assert.equal(m.total(ones),60000);
}
assert.equal(m.memory.buffer.byteLength, highWater, "successive drops must recycle storage");
for (const box of held) assert.equal(m.live(box),20000);
console.log("Host slabs and live rows survived 1,000 allocation cycles at",highWater,"bytes");
for (const box of held) {
  box.dispose();
  box.dispose();
  assert.throws(() => m.live(box), /disposed/);
}
for (let i = 0; i < 100; i++) {
  const box = m.fresh();
  m.fill(box, i);
  if (i % 2) assert.equal(m.consume(box), i);
  else box.dispose();
  assert.equal(box.disposed, true);
  assert.throws(() => m.consume(box), /disposed/);
}
assert.equal(m.memory.buffer.byteLength, highWater, "dispose and take must release backing tables");
const first = m.fresh(), second = m.fresh();
m.fill(first, 42);
assert.throws(() => m.transfer(first, first), /aliased/);
assert.throws(() => m.transfer(first, held[0]), /disposed/);
assert.equal(m.live(first), 42);
const moved = m.transfer(first, second);
assert.equal(first.disposed, true);
assert.equal(m.live(moved), 42);
moved.dispose();
second.dispose();
