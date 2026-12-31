// Blind adversarial tests for Y07 (packages/game_sdk + apps/slime_editor/inspector.mjs).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {test} from 'node:test';
import {EF, EK, GameWorld, IN, MODE, buildV1Save} from '../host.mjs';
import {renderGameInspector, validateInspectorSnapshot} from '../../../apps/slime_editor/inspector.mjs';

const WASM_PATH = process.env.GAME_SDK_WASM;
if (!WASM_PATH) throw new Error('Set GAME_SDK_WASM to built game_sdk.wasm path');
const wasmBytes = fs.readFileSync(WASM_PATH);

test('generation handles prevent ABA, stale despawn, stale edit, and zero-gen despawn', async () => {
  const w = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER, seed: 7});
  const g1 = w.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 200, 400, 200);
  assert.ok(g1 > 0);
  assert.equal(w.despawn(0, 0), false);
  assert.equal(w.despawn(0, g1 + 99), false);
  assert.equal(w.despawn(0, g1), true);
  assert.equal(w.despawn(0, g1), false);
  const g2 = w.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 10, 20, 30, 200, 400, 200);
  assert.ok(g2 > 0 && g2 !== g1);
  assert.equal(w.despawn(0, g1), false);
  assert.equal(w.hotEdit(0, g1, 1, 2, 3, 100, 100, 100), false);
  assert.equal(w.entity(0, g1).alive, false);
  assert.equal(w.entity(0, g2).alive, true);
  assert.equal(w.entity(0, g2).x, 10);
});

test('fixed simulation clock clamps spiral of death and resets backlog', async () => {
  const w = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER});
  assert.equal(w.accumulate(0), 0);
  assert.equal(w.accumulate(16666), 0);
  assert.equal(w.accumulate(1), 1);
  assert.equal(w.accumulate(0xffffffff), 4);
  assert.equal(w.accumulate(1), 0);
});

test('plugin sandbox enforces API version 1 and zero host capabilities', async () => {
  const w = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER});
  assert.equal(w.attachPlugin(42, 2, 0), false);
  assert.equal(w.attachPlugin(42, 1, 1), false);
  assert.equal(w.attachPlugin(42, 1, 0x80000000), false);
  assert.equal(w.header(7), 0);
  assert.equal(w.attachPlugin(42, 1, 0), true);
  assert.equal(w.header(7), 42);
  assert.equal(w.header(8), 0);
  // Failed re-attach must preserve existing pluginId and zero caps.
  assert.equal(w.attachPlugin(99, 1, 4), false);
  assert.equal(w.header(7), 42);
  assert.equal(w.header(8), 0);
});

test('extreme spawn and hotEdit extents or positions must not trap step()', async () => {
  const w1 = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER});
  const g1 = w1.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 0x80000000, 100, 100);
  const g2 = w1.spawn(1, EK.WALL, EF.SOLID, 0, 0, 0, 100, 100, 100);
  assert.ok(g2 > 0);
  if (g1 > 0) {
    assert.doesNotThrow(() => w1.step(IN.RIGHT), 'spawn with hw=0x80000000 trapped step()');
  }

  const w2 = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER});
  const p = w2.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 100, 100, 100);
  assert.ok(w2.spawn(1, EK.WALL, EF.SOLID, 0, 0, 0, 100, 100, 100) > 0);
  const edited = w2.hotEdit(0, p, 0, 0, 0, 0x80000000, 100, 100);
  if (edited) {
    assert.doesNotThrow(() => w2.step(0), 'hotEdit with hw=0x80000000 trapped step()');
  }

  const w3 = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER});
  const a = w3.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 2000000000, 0, 0, 100, 100, 100);
  const b = w3.spawn(1, EK.WALL, EF.SOLID, -2000000000, 0, 0, 100, 100, 100);
  if (a > 0 && b > 0) {
    assert.doesNotThrow(() => w3.step(0), 'extreme x delta trapped step()');
  }

  const w4 = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.PLATFORMER});
  const c = w4.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 1500000000, 100, 100);
  const d = w4.spawn(1, EK.WALL, EF.SOLID, 0, 0, 0, 1500000000, 100, 100);
  if (c > 0 && d > 0) {
    assert.doesNotThrow(() => w4.step(0), 'sum of half-widths trapped step()');
  }
});

test('rejected rollbackResim must leave live world tick and checksum untouched', async () => {
  const w = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.ARENA, rollbackDepth: 8});
  w.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 200, 200, 200);
  for (let i = 0; i < 10; i++) w.step(IN.RIGHT, 0, 0, 0);
  const beforeTick = w.tick;
  const beforeCsum = w.checksumHex;
  assert.equal(beforeTick, 10);
  // Slot (0 % 8) == 0 holds tick 8, NOT tick 0; rollback_resim rejects (returns 0).
  const steps = w.rollbackResim(0, 8, 0, new Uint32Array(8 * 4));
  assert.equal(steps, 0);
  assert.equal(w.tick, beforeTick, 'rejected rollbackResim mutated live tick');
  assert.equal(w.checksumHex, beforeCsum, 'rejected rollbackResim mutated live world state');
});

test('save validation and v1->v2 upgrade reject malformed inputs without corrupting live world', async () => {
  const w = await GameWorld.create(wasmBytes, {cap: 16, mode: MODE.PLATFORMER, seed: 11});
  w.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 100, 200, 0, 300, 300, 300);
  w.step(IN.RIGHT);
  const liveSnap = w.save();
  const liveCsum = w.checksumHex;

  // Truncated / malformed v1 buffers must fail cleanly.
  assert.equal(w.upgradeV1(new Uint32Array(0), MODE.PLATFORMER), false);
  assert.equal(w.upgradeV1(new Uint32Array(7), MODE.PLATFORMER), false);
  const goodV1 = buildV1Save(w.api, {cap: 16, tick: 5, score: 77, seed: 11, entities: [{slot: 0, x: 50, y: 60}]});
  assert.equal(w.upgradeV1(goodV1.subarray(0, goodV1.length - 1), MODE.PLATFORMER), false);
  assert.equal(w.upgradeV1(goodV1, 99), false);
  assert.equal(w.checksumHex, liveCsum);

  const badMagic = goodV1.slice();
  badMagic[0] = 0xdeadbeef;
  assert.equal(w.upgradeV1(badMagic, MODE.PLATFORMER), false);

  const badVer = goodV1.slice();
  badVer[1] = 2;
  assert.equal(w.upgradeV1(badVer, MODE.PLATFORMER), false);

  const badCsum = goodV1.slice();
  badCsum[8] ^= 1;
  assert.equal(w.upgradeV1(badCsum, MODE.PLATFORMER), false);
  assert.equal(w.checksumHex, liveCsum);

  // Tampered / wrong-length / future-version v2 snapshots must fail cleanly.
  assert.equal(w.restore(liveSnap.subarray(0, liveSnap.length - 1)), false);
  assert.equal(w.restore([1, 2, 3]), false);
  const badV2 = liveSnap.slice();
  badV2[1] = 99;
  assert.equal(w.validateSave(badV2), false);
  assert.equal(w.restore(badV2), false);
  const tamperV2 = liveSnap.slice();
  tamperV2[6] = 9999;
  assert.equal(w.restore(tamperV2), false);
  assert.equal(w.checksumHex, liveCsum);
});

test('editor inspector escapes XSS payloads and rejects malformed numeric/entity fields', () => {
  const container = {innerHTML: ''};
  const xssSnap = {
    schema: 'slime.game_inspector.v1',
    tick: 1,
    score: '<img src=x onerror=alert(1)>',
    contacts: 0,
    assetGen: 1,
    pluginId: '<script>evil()</script>',
    pluginCaps: 0,
    checksum: '"><svg onload=alert(2)>',
    liveEntities: 1,
    entityCap: 8,
    bufferBytes: 128,
    memoryBytes: 65536,
    stagesMs: {'<script>stage</script>': 1.25},
    entities: [{slot: 0, gen: 1, kind: 1, flags: 5, x: 0, y: 0, z: 0, vx: 0, vy: 0, vz: 0, hw: 10, hh: 10, hd: 10, mat: '0" onclick="x'}],
  };
  renderGameInspector(container, xssSnap);
  assert.ok(!container.innerHTML.includes('<script>'));
  assert.ok(!container.innerHTML.includes('<img '));
  assert.ok(!container.innerHTML.includes('<svg '));
  assert.ok(!container.innerHTML.includes('onclick="x'));

  // Malformed snapshots with NaN tick or null entities must be rejected cleanly.
  assert.throws(() => validateInspectorSnapshot({...xssSnap, tick: Number.NaN}));
  assert.throws(() => validateInspectorSnapshot({...xssSnap, entities: [null]}));
});
