// The page must reserve its shared buffers through the module allocator and
// rebuild every JS view when either side grows WebAssembly memory.
import assert from "node:assert/strict";
import { open } from "./page.mjs";

const page = await open({ audio: false });
page.seed = 7;
try {
  await page.settle(() => {
    assert(page.els.note.hidden, page.els.note.textContent);
    assert(!page.els.wait.textContent.includes("can't go on"), page.els.wait.textContent);
    return page.state && page.x.probe(page.state, 0) >= 100;
  });
  assert.equal(page.x.probe(page.state, 1), 1);
  assert(page.els.wait.hidden, page.els.wait.textContent);
  assert.equal(page.reservations.length, 19);
  const ranges = page.reservations
    .map(({ at, size }) => ({ start: at, end: at + size }))
    .sort((a, b) => a.start - b.start);
  for (let i = 0; i < ranges.length; i++) {
    assert(ranges[i].end <= page.x.memory.buffer.byteLength);
    if (i) assert(ranges[i - 1].end <= ranges[i].start, "host reservations overlap");
  }
  const next = page.x.__slime_bump_alloc(64, 16);
  assert(next >= ranges.at(-1).end, "module allocation reused a live host reservation");

  const old = page.x.memory.buffer;
  page.x.memory.grow(64);
  assert.notEqual(page.x.memory.buffer, old, "growth must detach the old JS views");
  await page.frame(3);
  assert.equal(page.x.probe(page.state, 1), 1);
  assert.deepEqual(page.errors, []);
  assert(page.els.note.hidden, page.els.note.textContent);
  assert(page.els.wait.hidden, page.els.wait.textContent);
  console.log("Apex shared allocator and memory growth: pass");
} finally {
  page.dev?.destroy();
}
