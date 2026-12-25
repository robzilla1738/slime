// Runs the finished page, dist/index.html, without a browser: its own script and shaders, on a real
// WebGPU implementation (Dawn, the one inside Chrome) and a stand-in for the few page features it touches.
//   WEBGPU=/some/folder/node_modules/webgpu/index.js
import fs from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import zlib from "node:zlib";

const m = await import(process.env.WEBGPU ? pathToFileURL(process.env.WEBGPU).href : "webgpu");
Object.assign(globalThis, m.globals);

export function png(px, w, h) {
  const chunk = (t, d) => { const c = Buffer.concat([Buffer.from(t), d]), n = Buffer.alloc(8); n.writeUInt32BE(d.length); n.writeUInt32BE(zlib.crc32(c), 4); return Buffer.concat([n.subarray(0, 4), c, n.subarray(4)]); };
  const head = Buffer.alloc(13); head.writeUInt32BE(w); head.writeUInt32BE(h, 4); head.set([8, 2], 8);
  const rows = Buffer.alloc(h * (w * 3 + 1));
  for (let y = 0, o = 0; y < h; y++) { o++; for (let x = 0; x < w; x++) { const i = (y * w + x) * 4; rows[o++] = px[i]; rows[o++] = px[i + 1]; rows[o++] = px[i + 2]; } }
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", head), chunk("IDAT", zlib.deflateSync(rows, { level: 6 })), chunk("IEND", Buffer.alloc(0))]);
}

export async function open({ w = 393, h = 852, dpr = 2, pad = [0, 59, 0, 34], file = fileURLToPath(new URL("dist/index.html", import.meta.url)), gpu = true, touch = true, audio = true, storage = {}, lose } = {}) {
  const html = fs.readFileSync(file, "utf8");
  const shaders = html.match(/<script id="shaders"[^>]*>([\s\S]*?)<\/script>/)[1];
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  const P = { errors: [], clock: 1000, queue: [], heard: {}, w, h, dpr, pad, storage, sounds: [], frames: 0, reservations: [] };
  const el = id => ({ id, hidden: id !== "wait", textContent: id === "wait" ? "Lighting the candles" : "", style: {} });
  const els = { view: el("view"), edge: el("edge"), wait: el("wait"), note: el("note") };
  els.view.hidden = false;
  els.shaders = { textContent: shaders };
  let shown, dev;
  els.view.getContext = () => ({
    configure(o) { this.o = o; },
    getCurrentTexture() {
      P.shown = () => shown;
      if (!shown || shown.width !== els.view.width || shown.height !== els.view.height) {
        shown?.destroy();
        shown = this.o.device.createTexture({ size: [els.view.width, els.view.height], format: this.o.format, usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC });
        shown.wide = els.view.width; shown.high = els.view.height;
      }
      return shown;
    },
  });
  const g = gpu ? m.create([]) : null;
  P.keep = g;
  const navigator = g ? { gpu: { requestAdapter: async o => {
    const a = await g.requestAdapter(o); if (!a) return a;
    return { requestDevice: async () => { dev = P.dev = await a.requestDevice(); dev.addEventListener("uncapturederror", e => P.errors.push(e.error.message)); return dev; } };
  }, getPreferredCanvasFormat: () => "bgra8unorm" } } : {};
  const listen = (t, f) => (P.heard[t] ??= []).push(f);
  class Sound {
    constructor() { this.state = "running"; this.sampleRate = 48000; }
    get currentTime() { return P.clock / 1000; }
    resume() { this.state = "running"; } suspend() { this.state = "suspended"; }
    createBuffer(c, n) { const d = [new Float32Array(n), new Float32Array(n)]; return { getChannelData: i => d[i], d }; }
    createBufferSource() { return { connect() {}, start() { P.sounds.push(this.buffer.d); } }; }
  }
  const document = { getElementById: i => els[i], addEventListener: listen, get hidden() { return P.hidden; }, body: { get clientWidth() { return P.w; }, get clientHeight() { return P.h; } } };
  const window = audio ? { AudioContext: Sound } : {};
  const env = {
    navigator, document, window, addEventListener: listen, focus() {}, matchMedia: () => ({ matches: touch }),
    requestAnimationFrame: f => P.queue.push(f), getComputedStyle: () => ({ paddingLeft: P.pad[0] + "px", paddingTop: P.pad[1] + "px", paddingRight: P.pad[2] + "px", paddingBottom: P.pad[3] + "px" }),
    localStorage: { getItem: k => P.storage[k] ?? null, setItem: (k, v) => { P.storage[k] = v; } },
    performance: { now: () => P.clock }, devicePixelRatio: dpr,
    WebAssembly: { instantiate: async (...a) => {
      const r = await WebAssembly.instantiate(...a);
      P.x = r.instance.exports;
      const start = P.x.start, step = P.x.frame, alloc = P.x.__slime_bump_alloc;
      P.x = {
        ...P.x,
        __slime_bump_alloc: alloc && ((size, align) => {
          const at = alloc(size, align);
          P.reservations.push({ at, size });
          return at;
        }),
        start: (s, seed) => { P.state = s; return start(s, P.seed ?? seed); },
        frame: (...args) => {
          const t = process.hrtime.bigint();
          step(...args);
          P.args = args;
          P.cpu = Number(process.hrtime.bigint() - t) / 1e6;
          if (P.blind) new Uint32Array(P.x.memory.buffer)[new Uint32Array(P.x.memory.buffer)[args[6] >> 2] >> 2] = 0;
        },
      };
      return { instance: { exports: P.x } };
    } },
  };
  P.els = els;
  new Function(...Object.keys(env), script)(...Object.values(env));
  const rest = () => new Promise(r => setTimeout(r, 0));
  P.fire = (type, e = {}) => { for (const f of P.heard[type] || []) f({ preventDefault() {}, pointerType: "touch", button: 0, ...e }); };
  P.touch = (type, id, x, y) => P.fire(type, { pointerId: id, clientX: x, clientY: y });
  P.key = (code, down = true) => P.fire(down ? "keydown" : "keyup", { code });
  P.frame = async (n = 1, dt = 1 / 60) => {
    for (; n > 0; n--) {
      P.clock += dt * 1000; P.frames++;
      const q = P.queue; P.queue = [];
      for (const f of q) f(P.clock);
      await dev?.queue.onSubmittedWorkDone(); await rest();
    }
  };
  // Run ahead without drawing: the game steps as usual, only its drawing lists are dropped.
  P.skip = async (n, dt = 1 / 60) => { P.blind = true; for (; n > 0; n--) { P.clock += dt * 1000; P.frames++; const q = P.queue; P.queue = []; for (const f of q) f(P.clock); } P.blind = false; };
  P.settle = async (until, most = 4000) => { for (let i = 0; i < most; i++) { if (P.queue.length) await P.frame(); else await rest(); if (until()) return; } throw new Error("never settled: " + els.wait.textContent + " " + els.note.textContent); };
  P.pixels = async () => {
    const w = shown.wide, h = shown.high, row = Math.ceil(w * 4 / 256) * 256;
    const b = dev.createBuffer({ size: row * h, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST }), e = dev.createCommandEncoder();
    e.copyTextureToBuffer({ texture: shown }, { buffer: b, bytesPerRow: row }, [w, h]);
    dev.queue.submit([e.finish()]);
    await b.mapAsync(GPUMapMode.READ);
    const raw = new Uint8Array(b.getMappedRange()), px = Buffer.alloc(w * h * 4);
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) { const i = y * row + x * 4, o = (y * w + x) * 4; px[o] = raw[i + 2]; px[o + 1] = raw[i + 1]; px[o + 2] = raw[i]; px[o + 3] = 255; }
    b.unmap(); b.destroy();
    return { px, w, h };
  };
  P.shot = async path => { const { px, w, h } = await P.pixels(); fs.writeFileSync(path, png(px, w, h)); };
  return P;
}
