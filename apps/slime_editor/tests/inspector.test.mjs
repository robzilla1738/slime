import test from 'node:test';
import assert from 'node:assert/strict';
import {validateInspectorSnapshot, renderGameInspector} from '../inspector.mjs';

test('game inspector validates telemetry, flags solid overlaps, and rejects malformed snapshots', () => {
  assert.throws(() => validateInspectorSnapshot({schema: 'wrong'}));
  assert.throws(() => validateInspectorSnapshot({schema: 'slime.game_inspector.v1', tick: NaN, entities: []}));
  assert.throws(() => validateInspectorSnapshot({schema: 'slime.game_inspector.v1', tick: Infinity, entities: []}));
  assert.throws(() => validateInspectorSnapshot({schema: 'slime.game_inspector.v1', tick: 1, entities: [null]}));
  assert.throws(() => validateInspectorSnapshot({schema: 'slime.game_inspector.v1', tick: 1, entities: [{slot: 0}]}));
  assert.throws(() => validateInspectorSnapshot({schema: 'slime.game_inspector.v1', tick: 1, entities: [], stagesMs: {physics: NaN}}));
  const okSnap = {
    schema: 'slime.game_inspector.v1',
    tick: 150,
    score: 24,
    contacts: 12,
    assetGen: 2,
    pluginId: 77,
    pluginCaps: 0,
    checksum: '0123456789abcdef',
    bufferBytes: 4200,
    memoryBytes: 65536,
    entityCap: 16,
    liveEntities: 2,
    stagesMs: {'<script>x': 0.01, physics: 0.04, collision: 0.03},
    entities: [
      {slot: 0, gen: 1, kind: 1, flags: 5, x: 100, y: 500, z: 0, vx: 0, vy: 0, vz: 0, hw: 300, hh: 400, hd: 300, mat: 1},
      {slot: 1, gen: 1, kind: 2, flags: 1, x: 100, y: 500, z: 0, vx: 0, vy: 0, vz: 0, hw: 300, hh: 400, hd: 300, mat: 0},
    ],
  };
  const r = validateInspectorSnapshot(okSnap);
  assert.equal(r.overlaps.length, 1);
  assert.equal(r.stageTotalMs, 0.08);
  const fakeEl = {innerHTML: ''};
  renderGameInspector(fakeEl, okSnap);
  assert.match(fakeEl.innerHTML, /Tick 150/);
  assert.match(fakeEl.innerHTML, /Overlaps: 1/);
  assert.match(fakeEl.innerHTML, /0123456789abcdef/);
  assert.match(fakeEl.innerHTML, /&lt;script&gt;x/);
  assert.doesNotMatch(fakeEl.innerHTML, /<script>/);
});
