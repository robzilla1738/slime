// Comprehensive Y07 verification suite:
// - Fixed clock catch-up cap, generation handles, stale handle rejection
// - Unauthorized plugin capability & bad API version rejection
// - Live scene hot-edit rollback on extreme/invalid bounds
// - Save v1 -> v2 upgrade, tampered/corrupt/future-version rejection, replay determinism
// - Three independent starter prototypes (Platformer, Racer, 4-player Arena Rollback)
// - 1,000,000-tick scalar determinism
// - Optional native C binary checksum cross-check (Wasm == ARM64 native)
import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import {GameWorld, MODE, EF, EK, IN, buildV1Save} from '../../packages/game_sdk/host.mjs';
import {runPlatformer} from '../../apps/game_starters/platformer/run.mjs';
import {runRacer} from '../../apps/game_starters/racer/run.mjs';
import {runArenaRollback, runMillionTickLockstep} from '../../apps/game_starters/arena_mp/run.mjs';

const wasmPath = process.argv[2];
const nativeBin = process.argv[3] || null;
const outJson = process.argv[4] || null;
if (!wasmPath) throw new Error('Usage: node verify_all.mjs <game_sdk.wasm> [native_parity_bin] [out.json]');
const wasmBytes = await readFile(wasmPath);

// 1. Negative & safety controls
const w = await GameWorld.create(wasmBytes, {cap: 16, mode: MODE.PLATFORMER, seed: 7});
assert.equal(w.accumulate(500_000), 4); // capped at MAX_CATCHUP_TICKS=4 (prevents spiral of death)
const g1 = w.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 1000, 0, 300, 400, 300, 1);
assert.equal(w.attachPlugin(9, 2, 0), false);  // wrong API version
assert.equal(w.attachPlugin(9, 1, 1), false);  // requested host capability denied
assert.equal(w.attachPlugin(9, 1, 0), true);   // zero-cap v1 plugin allowed
assert.equal(w.hotEdit(0, g1, 90_000_000, 0, 0, 300, 300, 300, 1), false); // extreme coord rejected
assert.equal(w.hotEdit(0, g1, 0, 1000, 0, 0, 300, 300, 1), false);        // zero extent rejected
assert.equal(w.entity(0).y, 1000); // state preserved!
assert.equal(w.despawn(0, g1 + 99), false);    // wrong generation rejected
assert.equal(w.despawn(0, g1), true);
const g2 = w.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 1000, 0, 300, 400, 300, 1);
assert.notEqual(g1, g2);
assert.equal(w.hotEdit(0, g1, 100, 100, 0, 300, 300, 300, 1), false); // stale handle rejected!

// Review regression controls (PR #500): unbounded extents & rejected rollback must not trap or mutate world.
assert.equal(w.spawn(5, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 0x80000000, 100, 100, 1), 0);
assert.equal(w.spawn(5, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 0, 0, 1500000000, 100, 100, 1), 0);
assert.equal(w.hotEdit(0, g2, 0, 0, 0, 0x80000000, 100, 100, 1), false);
assert.equal(w.hotEdit(0, g2, 0, 0, 0, 1500000000, 100, 100, 1), false);
w.step(0, 0, 0, 0); // must not trap
const wRb = await GameWorld.create(wasmBytes, {cap: 8, mode: MODE.ARENA, seed: 9, rollbackDepth: 8});
for (let t = 0; t < 10; t++) wRb.step(IN.RIGHT, 0, 0, 0);
const tickBefore = wRb.tick;
const csumBefore = wRb.checksumHex;
assert.equal(wRb.rollbackResim(0, 8, 0, new Uint32Array(32)), 0);
assert.equal(wRb.tick, tickBefore);
assert.equal(wRb.checksumHex, csumBefore);
assert.equal(wRb.rollbackResim(2, 10, 0, new Uint32Array(40)), 0); // 10 - 2 == depth (overwritten slot)
assert.equal(wRb.tick, tickBefore);

// 2. Save v1 -> upgrade -> v2 -> restore -> deterministic trace replay
const v1 = buildV1Save(w.api, {
  cap: 16, tick: 10, score: 50, seed: 55,
  entities: [
    {slot: 0, gen: 3, kind: EK.PLAYER, flags: EF.DYNAMIC | EF.SOLID, x: 100, y: 1200, vx: 10, vy: 0},
    {slot: 1, gen: 1, kind: EK.WALL, flags: EF.SOLID, x: 0, y: 0, vx: 0, vy: 0},
  ],
});
const badV1 = v1.slice(); badV1[0] = 0xdeadbeef;
assert.equal(w.upgradeV1(badV1, MODE.PLATFORMER), false);
const tamperV1 = v1.slice(); tamperV1[9] ^= 1;
assert.equal(w.upgradeV1(tamperV1, MODE.PLATFORMER), false);
assert.equal(w.upgradeV1(v1, MODE.PLATFORMER), true);
assert.equal(w.tick, 10);
assert.equal(w.score, 50);
assert.equal(w.entity(0).gen, 3);
const snapV2 = w.save();
assert.equal(w.validateSave(snapV2), true);
const badV2 = snapV2.slice(); badV2[28] ^= 1;
assert.equal(w.validateSave(badV2), false);
assert.equal(w.restore(badV2), false); // preserves live state
assert.equal(w.tick, 10);
const futureV2 = snapV2.slice(); futureV2[1] = 99;
assert.equal(w.validateSave(futureV2), false);

// Replay same trace on two worlds upgraded from v1
const wClone = await GameWorld.create(wasmBytes, {cap: 16, mode: MODE.PLATFORMER, seed: 1});
assert.equal(wClone.upgradeV1(v1, MODE.PLATFORMER), true);
for (let t = 0; t < 40; t++) {
  const inp = IN.RIGHT | (t === 15 ? IN.JUMP : 0);
  w.step(inp, 0, 0, 0);
  wClone.step(inp, 0, 0, 0);
}
assert.equal(w.checksumHex, wClone.checksumHex);

// 3. All three independent starter prototypes
const platformer = await runPlatformer(wasmBytes);
const racer = await runRacer(wasmBytes);
const arena = await runArenaRollback(wasmBytes);
const million = await runMillionTickLockstep(wasmBytes, 1_000_000);

assert.equal(platformer.hadJumpAndLand, true);
assert.equal(racer.boosted, true);
assert.equal(arena.allConverged, true);

// 4. Optional native ARM64 C parity cross-check
let nativeParity = null;
if (nativeBin) {
  const out = execFileSync(nativeBin, [], {encoding: 'utf8'});
  const map = Object.fromEntries(out.trim().split('\n').map(l => l.split('=')));
  assert.equal(map.platformer, platformer.checksum, 'Platformer Wasm != Native');
  assert.equal(map.racer, racer.checksum, 'Racer Wasm != Native');
  assert.equal(map.arena200, arena.checksum, 'Arena200 Wasm != Native');
  assert.equal(map.arena1m, million.checksum, 'Arena1M Wasm != Native');
  nativeParity = map;
}

const summary = {
  negativeControls: 'pass',
  v1ToV2Migration: 'pass',
  platformer: {...platformer, trace: undefined, inspector: undefined},
  racer,
  arena,
  million,
  nativeParity: nativeParity ? {matched: true, ...nativeParity} : 'skipped',
  sampleInspector: platformer.inspector,
};
if (outJson) await writeFile(outJson, JSON.stringify(summary, null, 2) + '\n');
console.log(JSON.stringify({...summary, sampleInspector: {schema: summary.sampleInspector.schema, liveEntities: summary.sampleInspector.liveEntities}}, null, 2));
