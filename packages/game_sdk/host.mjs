// Public host SDK wrapping packages/game_sdk compiled Wasm module.
// Prototypes import only this public package interface; zero internal forks.

const PAGE = 65536;

export const MODE = Object.freeze({PLATFORMER: 0, RACER: 1, ARENA: 2});
export const EF = Object.freeze({SOLID: 1, GROUNDED: 2, DYNAMIC: 4, COLLECTIBLE: 8, HAZARD: 16, BOOST: 32});
export const EK = Object.freeze({PLAYER: 1, WALL: 2, COIN: 3, RIVAL: 4, PROJECTILE: 5});
export const IN = Object.freeze({LEFT: 1, RIGHT: 2, UP: 4, DOWN: 8, JUMP: 16, ACTION: 32});
export const SFX = Object.freeze({JUMP: 1, LAND: 2, COIN: 4, HIT: 8, BOOST: 16});

function hexPair(hi, lo) {
  return (hi >>> 0).toString(16).padStart(8, '0') + (lo >>> 0).toString(16).padStart(8, '0');
}

export class GameWorld {
  #api;
  #desc;
  #ptr;
  #words;
  #cap;
  #ringDesc;
  #ringPtr;
  #ringWords;
  #ringDepth;
  #scratchPtr;
  #scratchWords;

  static async create(wasmBytes, {cap = 32, mode = MODE.PLATFORMER, seed = 42, rollbackDepth = 16} = {}) {
    const {instance} = await WebAssembly.instantiate(wasmBytes);
    return new GameWorld(instance.exports, {cap, mode, seed, rollbackDepth});
  }

  constructor(api, {cap = 32, mode = MODE.PLATFORMER, seed = 42, rollbackDepth = 16} = {}) {
    const words = api.game_world_words(cap) >>> 0;
    const ringWords = api.game_rollback_ring_words(words, rollbackDepth) >>> 0;
    const scratchWords = Math.max(256, api.game_save_v1_words(cap) >>> 0, rollbackDepth * 4 + 16);
    const totalBytes = (words + ringWords + scratchWords) * 4 + 64;
    const base = api.memory.grow(Math.ceil(totalBytes / PAGE)) * PAGE;
    let cur = base;
    const allocDesc = (len) => {
      const desc = cur; cur += 8;
      const ptr = cur; cur += len * 4;
      new Uint32Array(api.memory.buffer, desc, 2).set([ptr, len]);
      return {desc, ptr, len};
    };
    const w = allocDesc(words);
    const r = allocDesc(ringWords);
    const sPtr = cur; cur += scratchWords * 4;
    this.#api = api;
    this.#desc = w.desc; this.#ptr = w.ptr; this.#words = words; this.#cap = cap;
    this.#ringDesc = r.desc; this.#ringPtr = r.ptr; this.#ringWords = ringWords; this.#ringDepth = rollbackDepth;
    this.#scratchPtr = sPtr; this.#scratchWords = scratchWords;
    if (!api.game_world_init(w.desc, cap, mode, seed >>> 0)) throw new Error('game_world_init failed');
    api.game_rollback_save(w.ptr, words, r.desc, rollbackDepth, 0);
  }

  get api() { return this.#api; }
  get words() { return this.#words; }
  get cap() { return this.#cap; }
  get tick() { return this.header(3); }
  get score() { return this.header(6); }
  get contacts() { return this.header(12); }
  get sfx() { return this.header(13); }
  get assetGen() { return this.header(14); }
  get camera() { return {x: this.header(9) | 0, y: this.header(10) | 0, z: this.header(11) | 0}; }
  get checksumHex() { return hexPair(this.header(23), this.header(22)); }

  header(field) { return this.#api.game_header_get(this.#ptr, this.#words, field) >>> 0; }
  entity(idx, gen = 0) {
    const f = k => this.#api.game_ent_get(this.#ptr, this.#words, idx, gen, k);
    return {
      alive: (f(0) >>> 0) === 1,
      gen: f(1) >>> 0,
      kind: f(2) >>> 0,
      flags: f(3) >>> 0,
      x: f(4) | 0, y: f(5) | 0, z: f(6) | 0,
      vx: f(7) | 0, vy: f(8) | 0, vz: f(9) | 0,
      hw: f(10) >>> 0, hh: f(11) >>> 0, hd: f(12) >>> 0,
      yaw: f(13) | 0, anim: f(14) >>> 0, mat: f(15) >>> 0,
    };
  }

  spawn(idx, kind, flags, x, y, z, hw, hh, hd, mat = 0) {
    const gen = this.#api.game_spawn(this.#desc, idx, kind, flags, x | 0, y | 0, z | 0, hw >>> 0, hh >>> 0, hd >>> 0, mat >>> 0) >>> 0;
    if (gen) this.#api.game_rollback_save(this.#ptr, this.#words, this.#ringDesc, this.#ringDepth, this.tick);
    return gen;
  }
  despawn(idx, gen) {
    const ok = this.#api.game_despawn(this.#desc, idx, gen) === 1;
    if (ok) this.#api.game_rollback_save(this.#ptr, this.#words, this.#ringDesc, this.#ringDepth, this.tick);
    return ok;
  }
  hotEdit(idx, gen, x, y, z, hw, hh, hd, mat = 0) {
    const ok = this.#api.game_hot_edit(this.#desc, idx, gen, x | 0, y | 0, z | 0, hw >>> 0, hh >>> 0, hd >>> 0, mat >>> 0) === 1;
    if (ok) this.#api.game_rollback_save(this.#ptr, this.#words, this.#ringDesc, this.#ringDepth, this.tick);
    return ok;
  }
  attachPlugin(pluginId, apiVersion = 1, caps = 0) {
    return this.#api.game_attach_plugin(this.#desc, pluginId >>> 0, apiVersion >>> 0, caps >>> 0) === 1;
  }
  accumulate(dtUs) { return this.#api.game_clock_accumulate(this.#desc, dtUs >>> 0) >>> 0; }
  step(p0 = 0, p1 = 0, p2 = 0, p3 = 0) {
    if (!this.#api.game_step(this.#desc, p0 >>> 0, p1 >>> 0, p2 >>> 0, p3 >>> 0)) throw new Error('game_step failed');
    this.#api.game_rollback_save(this.#ptr, this.#words, this.#ringDesc, this.#ringDepth, this.tick);
  }
  stepFast(p0 = 0, p1 = 0, p2 = 0, p3 = 0) {
    return this.#api.game_step(this.#desc, p0 >>> 0, p1 >>> 0, p2 >>> 0, p3 >>> 0) === 1;
  }

  save() { return new Uint32Array(this.#api.memory.buffer, this.#ptr, this.#words).slice(); }
  restore(snapshot) {
    if (!(snapshot instanceof Uint32Array) || snapshot.length !== this.#words) return false;
    new Uint32Array(this.#api.memory.buffer, this.#scratchPtr, this.#words).set(snapshot);
    return this.#api.game_save_restore_v2(this.#desc, this.#scratchPtr, this.#words) === 1;
  }
  validateSave(snapshot) {
    if (!(snapshot instanceof Uint32Array) || snapshot.length !== this.#words) return false;
    new Uint32Array(this.#api.memory.buffer, this.#scratchPtr, this.#words).set(snapshot);
    return this.#api.game_save_validate_v2(this.#scratchPtr, this.#words) === 1;
  }

  upgradeV1(v1Buffer, mode) {
    if (v1Buffer.length > this.#scratchWords) return false;
    new Uint32Array(this.#api.memory.buffer, this.#scratchPtr, v1Buffer.length).set(v1Buffer);
    const ok = this.#api.game_save_upgrade_v1_to_v2(this.#scratchPtr, v1Buffer.length, this.#desc, mode) === 1;
    if (ok) this.#api.game_rollback_save(this.#ptr, this.#words, this.#ringDesc, this.#ringDepth, this.tick);
    return ok;
  }

  rollbackResim(rewindTick, targetTick, baseTick, flatInputs) {
    if (flatInputs.length > this.#scratchWords) throw new RangeError('input slice too large');
    new Uint32Array(this.#api.memory.buffer, this.#scratchPtr, flatInputs.length).set(flatInputs);
    return this.#api.game_rollback_resim(
      this.#desc, this.#ringDesc, this.#ringDepth,
      rewindTick >>> 0, targetTick >>> 0, baseTick >>> 0,
      this.#scratchPtr, flatInputs.length
    ) >>> 0;
  }

  materialEval(r, g, b, emit, light) {
    return [0, 1, 2].map(c => this.#api.game_material_eval(r, g, b, emit, light, c));
  }

  // Produce a structured telemetry snapshot consumable by apps/slime_editor/inspector.mjs.
  inspect(stageMs = {}) {
    const entities = [];
    for (let i = 0; i < this.#cap; i++) {
      const e = this.entity(i);
      if (e.alive) entities.push({slot: i, ...e});
    }
    return {
      schema: 'slime.game_inspector.v1',
      tick: this.tick,
      mode: this.header(21),
      score: this.score,
      contacts: this.contacts,
      sfxMask: this.sfx,
      assetGen: this.assetGen,
      pluginId: this.header(7),
      pluginCaps: this.header(8),
      camera: this.camera,
      checksum: this.checksumHex,
      bufferBytes: (this.#words + this.#ringWords) * 4,
      entityCap: this.#cap,
      liveEntities: entities.length,
      entities,
      stagesMs: stageMs,
      memoryBytes: this.#api.memory.buffer.byteLength,
    };
  }
}

export function buildV1Save(api, {cap = 16, tick = 0, score = 0, seed = 42, entities = []} = {}) {
  const words = api.game_save_v1_words(cap) >>> 0;
  const buf = new Uint32Array(words);
  buf[0] = 0x47535631; // 'GSV1'
  buf[1] = 1;
  buf[2] = cap;
  buf[3] = tick;
  buf[4] = score;
  buf[5] = seed;
  buf[6] = seed || 0x9e3779b9;
  for (const e of entities) {
    const b = 8 + e.slot * 8;
    buf[b] = 1;
    buf[b + 1] = e.gen ?? 1;
    buf[b + 2] = e.kind ?? EK.PLAYER;
    buf[b + 3] = e.flags ?? (EF.DYNAMIC | EF.SOLID);
    buf[b + 4] = (e.x ?? 0) >>> 0;
    buf[b + 5] = (e.y ?? 0) >>> 0;
    buf[b + 6] = (e.vx ?? 0) >>> 0;
    buf[b + 7] = (e.vy ?? 0) >>> 0;
  }
  const tmp = api.memory.grow(Math.ceil((words * 4 + 16) / PAGE)) * PAGE;
  new Uint32Array(api.memory.buffer, tmp, words).set(buf);
  buf[7] = api.game_save_v1_hash(tmp, words, cap) >>> 0;
  return buf;
}
