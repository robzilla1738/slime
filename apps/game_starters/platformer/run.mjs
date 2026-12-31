// Prototype 1: Side-scrolling Platformer built solely on public packages/game_sdk.
import {GameWorld, MODE, EF, EK, IN, SFX} from '../../../packages/game_sdk/host.mjs';

export async function runPlatformer(wasmBytes) {
  const world = await GameWorld.create(wasmBytes, {cap: 16, mode: MODE.PLATFORMER, seed: 101});
  const pGen = world.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 1200, 0, 300, 500, 300, 1);
  world.spawn(1, EK.WALL, EF.SOLID, 0, 0, 0, 12000, 400, 2000, 0);        // Ground
  const p2Gen = world.spawn(2, EK.WALL, EF.SOLID, 2200, 900, 0, 800, 200, 800, 2); // Platform
  world.spawn(3, EK.COIN, EF.COLLECTIBLE, 1400, 1100, 0, 300, 300, 300, 3); // Coin
  world.spawn(4, EK.COIN, EF.COLLECTIBLE, 2400, 1450, 0, 300, 300, 300, 3); // High coin

  if (!world.attachPlugin(77, 1, 0)) throw new Error('Valid sandboxed plugin refused');
  const sfxLog = [];
  let edited = false;

  // Fixed 120-tick trace: settle, run right, jump, hot-edit platform while running, collect coins.
  const trace = [];
  for (let t = 0; t < 120; t++) {
    let inp = 0;
    if (t >= 10 && t < 95) inp |= IN.RIGHT;
    if (t === 24 || t === 55) inp |= IN.JUMP | IN.ACTION;
    trace.push(inp);
    world.step(inp, 0, 0, 0);
    if (world.sfx) sfxLog.push({tick: world.tick, mask: world.sfx});
    if (t === 40 && !edited) {
      // Live scene edit: move elevated platform lower while running
      if (!world.hotEdit(2, p2Gen, 2600, 800, 0, 900, 200, 800, 4)) throw new Error('hotEdit failed');
      edited = true;
    }
  }
  const midSave = world.save();
  for (let t = 0; t < 30; t++) world.step(IN.LEFT, 0, 0, 0);
  const afterHash = world.checksumHex;

  // Restore snapshot and replay identical continuation.
  if (!world.restore(midSave)) throw new Error('restore failed');
  for (let t = 0; t < 30; t++) world.step(IN.LEFT, 0, 0, 0);
  if (world.checksumHex !== afterHash) throw new Error('Platformer replay diverged');

  return {
    game: 'platformer',
    tick: world.tick,
    playerGen: pGen,
    score: world.score,
    contacts: world.contacts,
    assetGen: world.assetGen,
    sfxEvents: sfxLog.length,
    hadJumpAndLand: sfxLog.some(e => e.mask & SFX.JUMP) && sfxLog.some(e => e.mask & SFX.LAND),
    checksum: world.checksumHex,
    inspector: world.inspect({input: 0.01, physics: 0.04, collision: 0.03, anim: 0.01, audio: 0.01}),
    trace,
  };
}
