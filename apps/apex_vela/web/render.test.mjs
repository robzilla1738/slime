// Drive the compiled page on a real WebGPU device with the existing page harness.
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { open, png } from "./page.mjs";

const page = await open({ w: 844, h: 390, dpr: 1, pad: [0,0,0,0], audio: false });
page.seed = 7;
const state = k => page.x.probe(page.state, k);
function healthy() {
  assert.deepEqual(page.errors, []);
  assert(page.els.note.hidden, page.els.note.textContent);
  assert(!page.els.wait.textContent.includes("can't go on"), page.els.wait.textContent);
}
async function readback(name) {
  await page.frame(3);
  healthy();
  assert(page.els.wait.hidden, page.els.wait.textContent);
  const { px, w, h } = await page.pixels();
  const colors = new Set();
  for (let i = 0; i < px.length; i += 4)
    colors.add(((px[i] >> 3) << 10) | ((px[i+1] >> 3) << 5) | (px[i+2] >> 3));
  assert(colors.size > 128, name + " rendered too few colors");
  const file = new URL("dist/" + name + ".png", import.meta.url);
  writeFileSync(file, png(px, w, h));
  console.log(name, w, h, colors.size, "colors");
  return px;
}
async function tap(x, y) {
  page.touch("pointerdown", 1, x, y);
  await page.frame(2);
  page.touch("pointerup", 1, x, y);
  await page.frame(3);
}
try {
  await page.settle(() => {
    healthy();
    return page.state && state(0) >= 100;
  }, 50000);
  assert.equal(state(1), 1);
  const title = await readback("title");
  await tap(150, 166);
  assert.equal(state(1), 2);
  await page.frame(20);
  await tap(240, 245);
  assert.equal(state(1), 4);
  const grid = await readback("grid");
  assert(!grid.equals(title), "race grid did not replace title");
  await page.skip(60);
  if (state(2) === 0) await tap(420, 200);
  for (let n = 0; n < 120 && state(2) !== 2; n++) await page.skip(6);
  assert.equal(state(2), 2, "start lights never cleared");
  await page.skip(150);
  assert(state(3) > 25, "car did not accelerate");
  const moving = await readback("race");
  assert(!moving.equals(grid), "race did not advance");
  healthy();
} finally {
  page.dev?.destroy();
}
