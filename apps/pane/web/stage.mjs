// Runs the finished page, dist/index.html, without a browser: its own script and shaders on Dawn, the
// WebGPU inside Chrome, and a stand-in for the few page features it touches, drawn with Skia.
//   NODE_MODULES=/some/folder/node_modules  (webgpu, @napi-rs/canvas)
import fs from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
const from = p => process.env.NODE_MODULES ? pathToFileURL(process.env.NODE_MODULES + "/" + p).href : p.split("/index.js")[0];
const gpuKit = await import(from("webgpu/index.js"));
const { createCanvas, GlobalFonts, Path2D, ImageData } = (await import(from("@napi-rs/canvas/index.js"))).default;
Object.assign(globalThis, gpuKit.globals);
const here = p => fileURLToPath(new URL(p, import.meta.url));
let fontIn = false;

// Skia wants a variable font's weight said twice.
const inked = k => { if (!k.inked) { k.inked = true; const f = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(k), "font"); Object.defineProperty(k, "font", { get() { return f.get.call(k); }, set(v) { f.set.call(k, v); k.fontVariationSettings = `"wght" ${parseFloat(v)}`; } }); } return k; };

export async function open({ w = 390, h = 700, dpr = 2, dark = false, calm = false, gpu = true, touch = true, file = here("dist/index.html") } = {}) {
  const html = fs.readFileSync(file, "utf8");
  const shaders = html.match(/<script id="shaders"[^>]*>([\s\S]*?)<\/script>/)[1];
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  if (!fontIn) { GlobalFonts.register(Buffer.from(html.match(/base64,([^)]*)\)/)[1], "base64"), "Face"); fontIn = true; }
  const P = { errors: [], clock: 1000, queue: [], heard: {}, w, h, dpr, scroll: 0, sounds: [], dark, calm, theme: undefined };
  const g = gpu ? gpuKit.create([]) : null; P.keep = g;
  let dev, pending = 0;
  const px = v => parseFloat(v) || 0;
  const setStyle = { setProperty(k, v) { this[k] = v; } };
  class El {
    constructor(tag) { this.tag = tag; this.kids = []; this.attrs = {}; this.style = Object.create(setStyle); this.words = ""; this.width = 300; this.height = 150; }
    append(k) { k.parentNode = this; this.kids.push(k); }
    set textContent(s) { this.words = s; this.kids = []; } get textContent() { return this.kids.length ? this.kids.map(k => k.textContent).join("") : this.words; }
    setAttribute(k, v) { this.attrs[k] = v; }
    closest(s) { const k = s.slice(1, -1); for (let n = this; n; n = n.parentNode) if (k in (n.attrs || {})) return n; return null; }
    cloneNode() { const e = new El(this.tag); e.attrs = this.attrs; e.style = this.style; return e; }
    replaceWith(o) { const k = this.parentNode.kids; k[k.indexOf(this)] = o; o.parentNode = this.parentNode; }
    getContext(kind) {
      if (kind === "2d") { this.flat ??= createCanvas(this.width, this.height); if (this.flat.width !== this.width || this.flat.height !== this.height) this.flat = createCanvas(this.width, this.height); return inked(this.flat.getContext("2d")); }
      const el = this;
      return this.ctx ??= { configure(o) { this.o = o; }, getCurrentTexture() {
        const t = el.shown;
        if (!t || t.wide !== el.width || t.high !== el.height) { t?.destroy(); el.shown = this.o.device.createTexture({ size: [el.width, el.height], format: this.o.format, usage: 17 }); el.shown.wide = el.width; el.shown.high = el.height; }
        return el.shown;
      } };
    }
  }
  const page = P.page = new El("main"), edge = { get offsetHeight() { return P.h; } };
  const navigator = g ? { gpu: { requestAdapter: async o => { const a = await g.requestAdapter(o); return a && { requestDevice: async () => { dev = P.dev = await a.requestDevice(); dev.destroy = () => {}; /* here it locks up */ const slow = dev.createRenderPipelineAsync.bind(dev); dev.createRenderPipelineAsync = async o => { pending++; try { return await slow(o); } finally { pending--; } }; dev.queue.copyExternalImageToTexture = ({ source: c }, to, [w, h]) => dev.queue.writeTexture(to, c.getContext("2d").getImageData(0, 0, w, h).data, { bytesPerRow: w * 4 }, [w, h]); Object.defineProperty(dev, "lost", { value: new Promise(done => { P.lose = done; }) }); dev.addEventListener("uncapturederror", e => { P.errors.push(e.error.message); P.failed ??= e.error; if (P.errors.length < 3) process.stderr.write(e.error.message.slice(0, 600) + '\n'); }); return dev; } }; }, getPreferredCanvasFormat: () => "bgra8unorm" } } : {};
  const listen = (t, f) => (P.heard[t] ??= []).push(f);
  class Sound { constructor() { this.state = "running"; this.sampleRate = 48000; } get currentTime() { return P.clock / 1000; } resume() { this.state = "running"; } suspend() { this.state = "suspended"; }
    createBuffer(c, n) { const d = [new Float32Array(n), new Float32Array(n)]; return { getChannelData: i => d[i], d }; } createBufferSource() { return { connect() {}, start() { P.sounds.push(this.buffer.d); } }; } }
  const env = {
    navigator, window: { AudioContext: Sound }, addEventListener: listen, ImageData, console: { error: e => P.errors.push(String(e?.stack || e)) },
    document: { documentElement: { dataset: { get theme() { return P.theme; } }, get clientWidth() { return P.w; }, addEventListener: listen }, getElementById: i => ({ page, edge, shaders: { textContent: shaders } })[i], fonts: { load: async () => {} }, hidden: false,
      createElement: t => t === "canvas" && !P.pen ? (P.pen = createCanvas(8, 8)) : new El(t), createElementNS: (_, t) => new El(t) },
    matchMedia: q => ({ get matches() { return q.includes("dark") ? P.dark : q.includes("reduced") ? P.calm : touch; } }),
    requestAnimationFrame: f => P.queue.push(f), getComputedStyle: () => ({ paddingTop: "0px", paddingRight: "0px", paddingBottom: "0px", paddingLeft: "0px" }), performance: { now: () => P.clock },
    WebAssembly: { instantiate: async (...a) => { const r = await WebAssembly.instantiate(...a), e2 = r.instance.exports, e = P.x = { ...e2 }, step = e.frame; e.frame = (...a) => { const t = process.hrtime.bigint(); let v; try { v = step(...a); } catch (e) { e.message += ' (Slime trap ' + new Uint32Array(e2.memory.buffer)[(e2.__slime_trap_code.value ?? e2.__slime_trap_code) >> 2] + ')'; throw e; } P.cpu = Number(process.hrtime.bigint() - t) / 1e6; return v; }; return { instance: { exports: e } }; } },
  };
  for (const [k, f] of [["innerHeight", () => P.h], ["scrollY", () => P.scroll], ["devicePixelRatio", () => P.dpr]]) Object.defineProperty(globalThis, k, { get: f, configurable: true });
  P.failed = null;
  new Function(...Object.keys(env), script.replace(/^run\(/m, "globalThis.__ran = run("))(...Object.values(env));
  globalThis.__ran.catch(e => { P.failed = e; });
  const rest = () => new Promise(r => setTimeout(r, 0));
  P.frame = async (n = 1, dt = 1 / 60) => { for (; n > 0; n--) { if (P.failed) throw P.failed; P.clock += dt * 1000; const q = P.queue; P.queue = []; for (const f of q) f(P.clock); await dev?.queue.onSubmittedWorkDone(); await rest(); } };
  // The same, but only the last two are drawn: for getting somewhere quickly.
  P.pass = async n => { const q = dev?.queue, go = q?.submit; if (q) q.submit = () => go.call(q, []); await P.frame(n - 2); if (q) q.submit = go; await P.frame(2); };
  P.fire = (type, e = {}) => { for (const f of P.heard[type] || []) f({ pointerType: "mouse", target: page, ...e }); };
  P.find = words => { const seek = n => { for (const k of n.kids) { const r = seek(k); if (r) return r; } return (n.attrs["aria-label"] || n.textContent) === words ? n : null; }; return seek(page); };
  P.sections = () => page.kids.map(k => parseFloat(k.style.top));
  for (let i = 0; i < 400 && !(P.queue.length && (!gpu || dev)); i++) { await new Promise(r => setTimeout(r, 5)); if (P.failed) throw P.failed; }
  await P.frame(6);
  while (pending) { await new Promise(r => setTimeout(r, 20)); if (P.failed) throw P.failed; }
  await P.frame(16);

  // ---- the picture a browser would show
  async function pixels(t) {
    const row = Math.ceil(t.wide * 4 / 256) * 256, b = dev.createBuffer({ size: row * t.high, usage: 9 }), e = dev.createCommandEncoder();
    e.copyTextureToBuffer({ texture: t }, { buffer: b, bytesPerRow: row }, [t.wide, t.high]);
    dev.queue.submit([e.finish()]); await b.mapAsync(1);
    const raw = new Uint8Array(b.getMappedRange()), c = createCanvas(t.wide, t.high), im = c.getContext("2d").createImageData(t.wide, t.high);
    for (let y = 0; y < t.high; y++) for (let x = 0; x < t.wide; x++) { const i = y * row + x * 4, o = (y * t.wide + x) * 4; im.data[o] = raw[i + 2]; im.data[o + 1] = raw[i + 1]; im.data[o + 2] = raw[i]; im.data[o + 3] = 255; }
    b.unmap(); b.destroy(); c.getContext("2d").putImageData(im, 0, 0); return c;
  }
  P.shot = async (path, { full = false } = {}) => {
    const high = full ? px(page.style.height) : P.h, c = createCanvas(P.w * P.dpr, Math.round(high * P.dpr)), k = c.getContext("2d");
    const isDark = P.theme ? P.theme === "dark" : P.dark;
    k.fillStyle = page.style["background-color"] || (isDark ? "#0b0b0d" : "#e7e9eb"); k.fillRect(0, 0, c.width, c.height); k.scale(P.dpr, P.dpr); if (!full) k.translate(0, -P.scroll);
    await draw(k, page, { size: 16, weight: 400, color: "#000", lead: "1.2", track: "0", align: "left", w: P.w, h: px(page.style.height) }, 0);
    fs.writeFileSync(path, c.toBuffer("image/png"));
  };
  async function draw(k, el, up, top) {
    const s = el.style, o = { ...up };
    if (s.display === "none" || s.visibility === "hidden") return;
    if (s["font-size"]) o.size = px(s["font-size"]); if (s["font-weight"]) o.weight = px(s["font-weight"]);
    if (s.color) o.color = s.color; if (s["line-height"]) o.lead = s["line-height"]; if (s["letter-spacing"]) o.track = s["letter-spacing"]; if (s["text-align"]) o.align = s["text-align"];
    o.w = s.width ? px(s.width) : up.w; o.h = s.height ? px(s.height) : 0;
    let x = px(s.left), y = px(s.top); const op = s.opacity === undefined ? 1 : +s.opacity;
    if (s.position === "sticky") y = Math.min(Math.max(y, P.scroll - top + y), Math.max(y, up.h - o.h));
    if (op <= 0) return;
    k.save(); k.translate(x, y); k.globalAlpha *= op;
    const t = s.transform || "", m = t.match(/translate3d\(([-\d.]+)px,\s*([-\d.]+)px/), r = t.match(/rotate\(([-\d.]+)deg/), z = t.match(/scale\(([-\d.]+)(?:,\s*([-\d.]+))?\)/);
    if (m) k.translate(+m[1], +m[2]);
    if (r || z) { const [ox, oy] = (s["transform-origin"] || "50% 50%").split(" ").map((v, i) => v.endsWith("%") ? px(v) / 100 * (i ? o.h : o.w) : px(v)); k.translate(ox, oy); if (r) k.rotate(+r[1] * Math.PI / 180); if (z) k.scale(+z[1], +(z[2] ?? z[1])); k.translate(-ox, -oy); }
    const rad = px(s["border-radius"]) || (el.attrs["data-grab"] !== undefined ? o.w / 2 : 0);
    if (s.overflow === "hidden") { k.beginPath(); k.roundRect(0, 0, o.w, o.h, rad); k.clip(); }
    if (s["background-color"] && el !== page) { k.fillStyle = s["background-color"]; k.beginPath(); k.roundRect(0, 0, o.w, o.h, rad); k.fill(); }
    if (s.border) { const b = s.border.match(/([\d.]+)px solid (.*)/); k.strokeStyle = b[2] === "currentColor" ? o.color : b[2]; k.lineWidth = +b[1]; k.beginPath(); k.roundRect(+b[1] / 2, +b[1] / 2, o.w - +b[1], o.h - +b[1], rad); k.stroke(); }
    if (el.tag === "canvas" && (el.shown || el.flat)) k.drawImage(el.shown ? await pixels(el.shown) : el.flat, 0, 0, o.w, o.h);
    if (el.tag === "svg") { const v = (el.attrs.viewBox || `0 0 ${o.w} ${o.h}`).split(" ").map(Number); k.scale(o.w / v[2], o.h / v[3]); }
    if (el.tag === "path" && el.attrs.d) { const q = new Path2D(el.attrs.d); const pick = (a, d) => { const v = s[a] ?? el.attrs[a] ?? d; return v === "currentColor" ? o.color : v; }; const f = pick("fill", "none"), l = pick("stroke", "none"); if (f !== "none") { k.save(); k.globalAlpha *= +pick("fill-opacity", 1); k.fillStyle = f; k.fill(q); k.restore(); } if (l !== "none") { k.strokeStyle = l; k.lineWidth = +pick("stroke-width", 1); k.lineCap = "round"; k.lineJoin = "round"; k.stroke(q); } }
    const lead = /px|em/.test(o.lead) ? px(o.lead) * (o.lead.endsWith("em") ? o.size : 1) : px(o.lead) * o.size, track = o.track.endsWith("em") ? px(o.track) * o.size : px(o.track);
    const font = (c, q) => { k.font = `${Math.round(q)} ${o.size}px Face`; k.fontVariationSettings = `"wght" ${q}`; k.letterSpacing = track + "px"; k.fillStyle = c; k.textBaseline = "alphabetic"; };
    const base = lead / 2 + o.size * 0.343;
    if (el.kids.length && el.kids.every(c => c.tag === "b")) { let cx = 0; for (const c of el.kids) { font(c.style.color || o.color, px(c.style["font-weight"]) || o.weight); k.fillText(c.words, cx, base + px(c.style.top) * (/em/.test(c.style.top) ? o.size : 1)); cx += k.measureText(c.words).width; } }
    else { if (el.words) { font(o.color, o.weight); el.words.split("\n").forEach((l, i) => { const q = l.replace(/ $/, ""); const wide = k.measureText(q).width; k.fillText(q, o.align === "right" ? o.w - wide : o.align === "center" ? (o.w - wide) / 2 : 0, base + i * lead); }); }
      for (const c of el.kids) await draw(k, c, o, top + px(s.top)); }
    k.restore();
  }
  return P;
}
