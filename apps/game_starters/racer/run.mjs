// Prototype 2: 3D Lane Racer built solely on public packages/game_sdk.
import {GameWorld, MODE, EF, EK, IN, SFX} from '../../../packages/game_sdk/host.mjs';

export async function runRacer(wasmBytes) {
  const world = await GameWorld.create(wasmBytes, {cap: 16, mode: MODE.RACER, seed: 202});
  world.spawn(0, EK.PLAYER, EF.DYNAMIC | EF.SOLID, 0, 400, 0, 500, 350, 900, 1);
  world.spawn(1, EK.RIVAL, EF.DYNAMIC | EF.SOLID, 1800, 400, 0, 500, 350, 900, 2);
  const padGen = world.spawn(2, EK.WALL, EF.BOOST, 0, 300, 2800, 900, 400, 900, 3);
  world.spawn(3, EK.WALL, EF.SOLID, -2600, 500, 0, 400, 800, 120000, 0); // Left rail
  world.spawn(4, EK.WALL, EF.SOLID, 2600, 500, 0, 400, 800, 120000, 0);  // Right rail
  world.spawn(5, EK.WALL, EF.HAZARD, 1800, 400, 6000, 400, 400, 400, 4);  // Rival hazard cone

  let boosted = false;
  for (let t = 0; t < 150; t++) {
    const p0 = IN.UP | (t >= 30 && t < 50 ? IN.ACTION : 0) | (t >= 70 && t < 82 ? IN.RIGHT : 0);
    const p1 = IN.UP | (t >= 10 && t < 35 ? IN.LEFT : 0); // AI rival controller
    world.step(p0, p1, 0, 0);
    if (world.sfx & SFX.BOOST) boosted = true;
    if (t === 60) {
      if (!world.hotEdit(2, padGen, 300, 300, 12000, 1000, 400, 900, 5)) throw new Error('Racer hotEdit failed');
    }
  }
  const p0 = world.entity(0);
  const p1 = world.entity(1);
  if (p0.z <= 5000 || p1.z <= 5000) throw new Error('Racer vehicles did not advance');
  return {
    game: 'racer',
    tick: world.tick,
    playerZ: p0.z,
    rivalZ: p1.z,
    boosted,
    contacts: world.contacts,
    assetGen: world.assetGen,
    checksum: world.checksumHex,
  };
}
