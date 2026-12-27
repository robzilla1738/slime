// The fingers of a stage page. Run with: node runtime/slime-rt-web/test_stage.mjs
import assert from "node:assert/strict";
import { createFingers } from "./slime_stage.mjs";

const read = f => {
  const out = new Float32Array(256), list = [];
  f.take(out, 48, 6);
  for (let k = 48; k < 72; k += 4) if (out[k] !== 0) list.push([...out.slice(k, k + 4)]);
  return list;
};

// Whatever number the browser gives a finger, the program sees one above zero.
for (const id of [0, 1, 77, 99999, 1556870433, -1, -77, -1435567634, 2 ** 31 - 1, -(2 ** 31)]) {
  const f = createFingers();
  f.press(id, 10, 20);
  let [[n, x, y, phase]] = read(f);
  assert.ok(n >= 1 && n <= 9999 && Number.isInteger(n), `finger ${id} became ${n}`);
  assert.deepEqual([x, y, phase], [10, 20, 1]);
  f.move(id, 30, 40);
  assert.deepEqual(read(f), [[n, 30, 40, 0]]);
  f.lift(id);
  assert.deepEqual(read(f), [[n, 30, 40, 2]]);
  assert.deepEqual(read(f), []);
}
// A tap that begins and ends between two pictures is seen once.
{
  const f = createFingers();
  f.press(-5, 1, 2); f.lift(-5);
  assert.deepEqual(read(f), [[1, 1, 2, 3]]);
  assert.deepEqual(read(f), []);
}
// Two quick taps with the same number, as a mouse makes them, are two taps.
{
  const f = createFingers();
  f.press(1, 1, 1); f.lift(1); f.press(1, 2, 2);
  assert.deepEqual(read(f), [[1, 1, 1, 3], [2, 2, 2, 1]]);
  f.move(1, 3, 3);
  assert.deepEqual(read(f), [[2, 3, 3, 0]]);
}
// Two thumbs keep their numbers whichever goes first.
{
  const f = createFingers();
  f.press(-9, 1, 1); f.press(-8, 2, 2); read(f);
  f.lift(-9);
  assert.deepEqual(read(f), [[1, 1, 1, 2], [2, 2, 2, 0]]);
  f.press(-7, 3, 3); f.keep(2);
  assert.deepEqual(read(f), [[2, 2, 2, 0], [3, 3, 3, 1]]);
}
// A finger whose end was never told does not stay down.
{
  const f = createFingers();
  f.press(-3, 1, 1); read(f);
  f.press(-2, 2, 2); f.keep(1);
  assert.deepEqual(read(f), [[1, 1, 1, 2], [2, 2, 2, 1]]);
  f.keep(0);
  assert.deepEqual(read(f), [[2, 2, 2, 2]]);
  assert.deepEqual(read(f), []);
}
console.log("stage fingers: ok");
