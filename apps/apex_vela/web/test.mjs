// Plays the finished page, dist/index.html, by touch and by key, and checks what happens.
//   WEBGPU=/some/folder/node_modules/webgpu/index.js node web/test.mjs [touch|turn|race|keys|quali|trouble]
// Real shaders on a real WebGPU implementation; the browser itself is a stand-in (see page.mjs).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { open } from "./page.mjs";

const which = process.argv[2], ok = m => console.log("ok  " + m);
const PAGE = 1, PHASE = 2, SPEED = 3, S = 4, LAP = 5, RANK = 6, CLOCK = 8, BEST = 9, LAPS = 22, STEER = 25, BRAKE = 26;
const TITLE = 1, SETUP = 2, CHOICES = 3, DRIVE = 4, PAUSE = 5, RESULT = 6;
async function start(o) {
  const p = await open({ w: 844, h: 390, dpr: 1, pad: [0, 0, 0, 0], ...o });
  p.seed = 7;
  p.probe = k => p.x.probe(p.state, k);
  p.poke = (k, v) => p.x.poke(p.state, k, v);
  await p.settle(() => p.state && p.probe(0) >= 100);
  p.poke(1, 0.35);
  p.tap = async (x, y) => { p.touch("pointerdown", 1, x, y); await p.skip(3); p.touch("pointerup", 1, x, y); await p.skip(3); };
  p.press = async c => { p.key(c); await p.skip(3); p.key(c, false); await p.skip(3); };
  p.until = async (f, most, what) => { for (let i = 0; i < most * 60; i += 6) { if (f()) return; await p.skip(6); } assert.fail("never: " + what + " (page " + p.probe(PAGE) + ")"); };
  p.fine = async () => { await p.frame(2); assert.deepEqual(p.errors, []); assert(p.els.note.hidden && p.els.wait.hidden, p.els.wait.textContent + p.els.note.textContent); };
  return p;
}
const go = async (p, y = 166) => { await p.tap(150, y); assert.equal(p.probe(PAGE), SETUP); await p.skip(20); await p.tap(240, 245); assert.equal(p.probe(PAGE), DRIVE); };
const lights = async p => { await p.skip(60); if (p.probe(PHASE) === 0) await p.tap(420, 200); await p.until(() => p.probe(PHASE) === 2, 12, "lights out"); };

const runs = {
  async touch() {
    const p = await start(); await p.fine(); assert.equal(p.probe(PAGE), TITLE); ok("the title comes up, no graphics errors");
    await p.tap(110, 253); assert.equal(p.probe(PAGE), CHOICES); await p.fine(); await p.tap(600, 218); assert.equal(p.probe(PAGE), TITLE); ok("options open and close");
    await go(p); assert.equal(p.probe(SPEED), 0); await lights(p); assert.equal(p.probe(PHASE), 2); await p.fine(); ok("race, team page, grid and lights by touch");
    await p.skip(150); const v = p.probe(SPEED); assert(v > 25, "speed " + v); ok("the throttle holds itself: " + (v * 3.6).toFixed(0) + " km/h after two and a half seconds");
    p.touch("pointerdown", 5, 100, 340); await p.skip(2); p.touch("pointermove", 5, 60, 340); await p.skip(20); const left = p.probe(STEER);
    p.touch("pointermove", 5, 150, 340); await p.skip(20); const right = p.probe(STEER); assert(left < -0.05 && right > 0.05, left + " " + right); ok("sliding a thumb steers both ways");
    const fast = p.probe(SPEED); p.touch("pointerdown", 6, 780, 330); await p.skip(30);
    assert(p.probe(BRAKE) > 0.5 && p.probe(SPEED) < fast - 5); assert(p.probe(STEER) > 0.02, "steer " + p.probe(STEER)); ok("the other thumb brakes while the first still steers");
    p.touch("pointerup", 6, 780, 330); p.touch("pointercancel", 5, 150, 340); await p.skip(40); assert(p.probe(BRAKE) < 0.2 && Math.abs(p.probe(STEER)) < 0.1); ok("letting go lets go, a cancelled touch too");
    await p.tap(812, 28); assert.equal(p.probe(PAGE), PAUSE); const c = p.probe(CLOCK); await p.skip(60); assert.equal(p.probe(CLOCK), c); await p.fine(); ok("pause stops the clock");
    await p.press("Escape"); assert.equal(p.probe(PAGE), DRIVE); await p.skip(30); assert(p.probe(CLOCK) > c); ok("and goes on");
    p.hidden = true; p.fire("visibilitychange"); await p.skip(3); p.hidden = false; p.fire("visibilitychange"); await p.skip(3); assert.equal(p.probe(PAGE), PAUSE); ok("leaving the page pauses");
    await p.press("ArrowDown"); await p.press("Enter"); assert.equal(p.probe(PAGE), DRIVE); assert.equal(p.probe(PHASE), 0); assert(p.probe(CLOCK) < 1); await p.fine(); ok("restart goes back to the grid");
  },
  async turn() {
    const p = await start(); await go(p); await lights(p); p.poke(0, 1); await p.skip(120);
    const cv = p.els.view, was = [cv.width, cv.height]; p.touch("pointerdown", 5, 100, 340); await p.skip(5);
    [p.w, p.h] = [390, 844]; await p.frame(4); await p.fine(); assert(cv.height > cv.width && was[0] > was[1]); assert.equal(p.probe(PAGE), DRIVE); ok("turned upright in the middle of a race");
    [p.w, p.h] = [844, 390]; await p.frame(4); await p.fine(); assert.deepEqual([cv.width, cv.height], was); ok("and back");
    const at = p.probe(S); await p.skip(120); assert(p.probe(S) !== at); ok("the race went on");
    for (let i = 0; i < 5; i++) { await p.tap(767, 28); await p.fine(); } ok("all five cameras draw");
    const heard = p.sounds.slice(-60).flatMap(b => [...b[0]]); const peak = Math.max(...heard.map(Math.abs)); assert(peak > 0.05 && peak < 1.2, "peak " + peak); ok("sound flows, loudest " + peak.toFixed(2));
  },
  async race() {
    const p = await start(); await go(p); await lights(p); p.poke(0, 1); const from = p.probe(RANK) + 1;
    await p.until(() => p.probe(PAGE) === RESULT, 260, "the flag"); assert.equal(p.probe(LAPS), 3); await p.fine();
    const best = p.probe(BEST), rank = p.probe(RANK) + 1; assert(best > 50 && best < 90, "best " + best); ok("three laps from P" + from + " to P" + rank + ", best lap " + best.toFixed(3));
    await p.skip(5); const kept = Object.values(p.storage); assert.equal(kept.length, 1); ok("result and best lap saved");
    const q = await start({ storage: { ...p.storage } }); assert(Math.abs(q.probe(23) - best) < 0.002, q.probe(23) + " " + best); ok("and still there after a reload");
  },
  async keys() {
    const p = await start({ touch: false }); await p.press("ArrowDown"); await p.press("Enter"); assert.equal(p.probe(PAGE), SETUP);
    for (let i = 0; i < 9 && p.probe(PAGE) === SETUP; i++) { await p.press("ArrowDown"); if (i > 1) await p.press("Enter"); } assert.equal(p.probe(PAGE), DRIVE); ok("time trial reached by keys alone");
    p.key("ArrowUp"); await p.until(() => p.probe(SPEED) > 40, 20, "speed on the up key"); p.key("ArrowLeft"); await p.skip(15); assert(p.probe(STEER) < -0.1); p.key("ArrowLeft", false); p.key("ArrowUp", false);
    p.key("ArrowDown"); await p.skip(30); assert(p.probe(BRAKE) > 0.5); p.key("ArrowDown", false); ok("arrows drive");
    p.poke(0, 1); await p.until(() => p.probe(BEST) > 1 && p.probe(BEST) < 200, 180, "a timed lap"); await p.fine(); ok("a timed lap: " + p.probe(BEST).toFixed(3));
    await p.press("KeyP"); assert.equal(p.probe(PAGE), PAUSE); ok("P pauses");
  },
  async quali() {
    const p = await start(); await p.tap(150, 166); await p.skip(20); await p.tap(155, 200); await p.tap(155, 200); await p.tap(240, 245); p.poke(0, 1);
    await p.until(() => p.probe(PAGE) === RESULT, 200, "the end of qualifying"); await p.fine(); const slot = p.probe(24); ok("qualifying done, starting P" + (slot + 1));
    await p.skip(60); await p.tap(740, 360); assert.equal(p.probe(PAGE), DRIVE); assert.equal(p.probe(RANK), slot); await lights(p); await p.skip(120); await p.fine(); ok("and the race starts from there");
  },
  async trouble() {
    const a = await open({ gpu: false }); for (let i = 0; i < 20; i++) await new Promise(r => setTimeout(r, 5));
    assert(!a.els.wait.hidden && /no WebGPU/.test(a.els.wait.textContent)); ok("without WebGPU: " + a.els.wait.textContent);
    const b = await start({ storage: { "apex-vela.save.1": "not a save %%%" } }); await b.fine(); ok("a broken save is ignored");
    const c = await start({ storage: { "apex-vela.save.1": btoa(String.fromCharCode(...[0x41, 0x4c, 0x45, 0x56], ...Array.from({ length: 72 }, (_, i) => (i * 97 + 13) & 255))) } }); await c.fine(); ok("so is one full of nonsense");
    b.dev.destroy(); for (let i = 0; i < 40; i++) await new Promise(r => setTimeout(r, 5));
    assert(!b.els.wait.hidden && /taken away/.test(b.els.wait.textContent)); ok("losing the graphics chip says so: " + b.els.wait.textContent);
  },
};
if (which) { await runs[which](); process.exit(0); }
// Each run is independent; three at a time.
const left = Object.keys(runs); let bad = 0;
const one = () => { const n = left.shift(); if (!n) return; return new Promise(r => { let out = ""; const c = spawn(process.execPath, [fileURLToPath(import.meta.url), n]); c.stdout.on("data", d => out += d); c.stderr.on("data", d => { d = String(d); if (!/^Warning: max/.test(d)) out += d; }); c.on("exit", e => { console.log("-- " + n + (e ? " FAILED" : "") + "\n" + out.split("\n").filter(l => !/Warning: max/.test(l)).join("\n")); bad ||= e; r(); }); }).then(one); };
await Promise.all([one(), one(), one()]); process.exit(bad ? 1 : 0);
