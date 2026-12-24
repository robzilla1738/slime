// Runs the finished page (dist/index.html) against a stand-in for the browser:
// every line of host.js, the real wasm, no real screen. node test.mjs [shots]
import fs from "fs"; import vm from "vm"; import assert from "assert";
const html = fs.readFileSync(new URL("./dist/index.html", import.meta.url), "utf8");
const code = html.slice(html.lastIndexOf("<script>") + 8, html.lastIndexOf("</script>"));
export async function open({ w = 844, h = 390, dpr = 3, touch = true, store = {}, slow = 0, clock = null } = {}) {
  const on = {}, next = []; let now = 1000, spin = 0;
  const P = { store, on, sound: [], pictures: {}, text: "", hidden: true };
  const canvas = id => ({ id, width: 0, height: 0, getContext: () => ({ putImageData: im => { P.pictures[id] = im; } }) });
  const els = { scene: canvas("scene"), glass: canvas("glass"), edge: {}, wait: { hidden: false } };
  const listen = (n, f) => (on[n] ??= []).push(f);
  class AudioContext {
    state = "suspended"; sampleRate = 48000; destination = {};
    get currentTime() { return now / 1000; }
    resume() { this.state = "running"; } suspend() { this.state = "suspended"; }
    createBuffer(c, n) { const d = [new Float32Array(n), new Float32Array(n)]; return { getChannelData: i => d[i] }; }
    createBufferSource() { return { connect() {}, start(t) { P.sound.push([t, this.buffer.getChannelData(0), this.buffer.getChannelData(1)]); } }; }
  }
  const document = { body: { clientWidth: w, clientHeight: h }, hidden: false, getElementById: i => els[i], addEventListener: listen };
  const real = performance.now.bind(performance);
  const g = { document, addEventListener: listen, focus() {}, matchMedia: () => ({ matches: touch }), devicePixelRatio: dpr,
    localStorage: { getItem: k => store[k] ?? null, setItem: (k, v) => { store[k] = v; } },
    getComputedStyle: () => ({ paddingLeft: "0px", paddingTop: "0px", paddingRight: "0px", paddingBottom: "0px" }),
    ImageData: class { constructor(d, w, h) { Object.assign(this, { data: d, width: w, height: h }); } },
    performance: { now: () => clock ? (spin += clock / 2) : real() },
    requestAnimationFrame: f => next.push(f), WebAssembly: { instantiate: async (...a) => { const r = await WebAssembly.instantiate(...a); P.x = r.instance.exports; const s = P.x.start; P.x = { ...P.x, start: (g, n) => { P.g = g; s(g, 7); } }; for (const k of ["paint", "develop", "glass"]) { const f = P.x[k]; P.x[k] = (...a) => { if (!P.blind || k == "glass" && P.probe(0) != 3) f(...a); }; } return { instance: { exports: P.x } }; } },
    AudioContext, atob, btoa, console, Uint8Array, Uint8ClampedArray, Uint32Array, Float32Array, Map, Math, Date, parseFloat, String, Array };
  g.window = g; vm.createContext(g); vm.runInContext(code, g);
  await new Promise(r => setTimeout(r, 300));
  P.fire = (n, e = {}) => { for (const f of on[n] || []) f({ preventDefault() {}, button: 0, buttons: 0, pointerId: 1, pointerType: touch ? "touch" : "mouse", ...e }); };
  P.frame = (k = 1) => { for (let i = 0; i < k; i++) { now += 1000 / 60; const q = next.splice(0); assert(q.length, "stopped: " + els.wait.textContent); for (const f of q) f(now); } };
  P.tap = (x, y) => { P.frame(12); P.fire("pointerdown", { clientX: x, clientY: y }); P.frame(2); P.fire("pointerup", { clientX: x, clientY: y }); P.frame(2); };
  P.probe = k => P.x.probe(P.g, k); P.document = document; P.els = els;
  return P;
}
if (process.argv[1].endsWith("test.mjs")) {
  const ok = m => console.log("ok  " + m);
  // Three independent runs, side by side: node test.mjs touch | save | speed
  const which = process.argv[2];
  if (!which) {
    const { spawn } = await import("child_process");
    for (const c of ["touch", "save", "speed"]) spawn(process.execPath, [process.argv[1], c], { stdio: "inherit" }).on("exit", e => { process.exitCode ||= e; });
  }
  if (which == "touch") {
  const p = await open({ w: 390, h: 760 });
  p.frame(60); assert.equal(p.probe(0), 0); assert(p.els.wait.hidden); ok("title comes up");
  p.fire("pointerdown", { clientX: 195, clientY: 690 }); p.fire("pointerup", { clientX: 195, clientY: 690 }); p.frame(2); assert.equal(p.probe(0), 6); ok("a tap inside one frame counts");
  p.tap(45, 36); assert.equal(p.probe(0), 0); ok("Back works");
  p.sound.length = 0; p.tap(195, 490); assert.equal(p.probe(0), 1 * 0 + 2); ok("a tap opens Outbreak and unlocks sound");
  p.frame(60); const peak = Math.max(...p.sound.map(s => Math.max(...s[1].map(Math.abs)))); assert(peak > 0.005 && peak < 1, "peak " + peak); ok("sound flows, peak " + peak.toFixed(3));
  for (let i = 1; i < p.sound.length; i++) assert(p.sound[i][0] - p.sound[i - 1][0] > 1023 / 48000, "sound overlaps");
  while (p.probe(18) < 3328) p.frame(); p.tap(195, 714); while (p.probe(0) != 3) p.frame(); p.frame(240); ok("Launch starts the mission");
  p.fire("pointerdown", { clientX: 100, clientY: 500 }); p.frame(1); p.fire("pointermove", { clientX: 150, clientY: 500 }); p.frame(40); p.fire("pointerup", {}); p.frame(1);
  assert(p.probe(26) > 0); ok("dragging works");
  p.document.hidden = true; p.fire("visibilitychange"); p.document.hidden = false; p.fire("visibilitychange"); p.frame(3); const c0 = p.probe(2); p.frame(20); assert.equal(p.probe(2), c0); ok("leaving the page pauses");
  p.fire("keydown", { code: "KeyP" }); p.fire("keyup", { code: "KeyP" }); p.frame(20); assert(p.probe(2) > c0); ok("P resumes");
  }
  if (which == "save") {
  const m = await open({ touch: false }); m.blind = true; m.frame(5); m.x.autoplay(m.g, 0, 16); while (m.probe(0) == 0) m.frame();
  while (m.probe(0) != 4) m.frame(); assert.equal(m.probe(14), 1); m.frame(5); assert(Object.keys(m.store).length == 1); const kept = m.probe(24); ok("a won mission is saved, crystals " + kept);
  const r = await open({ store: m.store }); r.frame(5); assert.equal(r.probe(24), kept); ok("and is there after a reload");
  }
  if (which == "speed") {
  const area = q => q.pictures.scene.width * q.pictures.scene.height;
  const s = await open({ clock: 30 }), f = await open({ clock: 5 }); s.blind = f.blind = true; s.frame(900); f.frame(900); s.blind = f.blind = false; s.frame(2); f.frame(2); assert(area(s) < area(f)); ok(`a slow device gets ${s.pictures.scene.width}x${s.pictures.scene.height}, a fast one ${f.pictures.scene.width}x${f.pictures.scene.height}`);
}
}
