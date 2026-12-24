// The page around the game, and all of its JavaScript. It lends Slime some
// memory, hands it touches and keys, plays the drawing list Slime writes on
// WebGPU, and queues the sound Slime makes. It knows nothing about racing.
const KEYS = {
  ArrowLeft: 1, KeyA: 1, ArrowRight: 2, KeyD: 2, ArrowUp: 4, KeyW: 4, ArrowDown: 8, KeyS: 8,
  Space: 16, KeyC: 32, KeyE: 64, KeyQ: 128, ShiftLeft: 256, ShiftRight: 256, Enter: 512, Escape: 1024, KeyP: 1024, KeyR: 2048,
};
const AWAY = 4096;
const SAVE = "apex-vela.save.1";

async function run(bytes, shaders) {
  if (!navigator.gpu) throw new Error("this browser has no WebGPU. On iPhone it needs iOS 26 or newer; on a computer, use a current Chrome, Edge or Safari");
  const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw new Error("WebGPU is here, but it found no graphics chip it can use");
  const dev = await adapter.requestDevice();
  const canvas = document.getElementById("view"), ctx = canvas.getContext("webgpu");
  const format = navigator.gpu.getPreferredCanvasFormat();
  ctx.configure({ device: dev, format, alphaMode: "opaque" });
  let over = false;
  dev.addEventListener("uncapturederror", e => note(e.error.message));
  dev.lost.then(i => { over = true; halt(new Error("the graphics chip was taken away (" + (i.message || i.reason) + ")")); });
  const module = dev.createShaderModule({ code: "diagnostic(off, derivative_uniformity);\n" + shaders });
  module.getCompilationInfo?.().then(r => { for (const m of r.messages) if (m.type === "error") note(`line ${m.lineNum}: ${m.message}`); });
  // Slime names its shaders v01_, f01_ and so on; it asks for them by number.
  const entry = {};
  for (const m of shaders.matchAll(/fn (\w*?([vf]\d\d)_\w*)\(/g)) entry[m[2]] = m[1];

  // ---- memory: Slime's allocator owns the first pages and grows upward
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const x = instance.exports;
  const sizes = Array.from({ length: 6 }, (_, i) => x.need(i));
  let top = x.memory.buffer.byteLength + (1 << 20);
  x.memory.grow(Math.ceil((sizes.reduce((a, n) => a + n * 4 + 64, 1 << 18) + (2 << 20)) / 65536));
  const ram = x.memory.buffer;
  const take = n => { const p = top; top += (n + 15) & ~15; return p; };
  const lend = n => {
    const at = take(n * 4), ref = take(8);
    new Uint32Array(ram, ref, 2).set([at, n]);
    return { at, ref, n };
  };
  const [vert, index, dyn, cmd, land, echo] = sizes.map(lend);
  const src = [vert, index, dyn];
  const inp = lend(48), wave = lend(4096), save = lend(256);
  const input = new Float32Array(ram, inp.at, 48), list = new Uint32Array(ram, cmd.at, cmd.n), saved = new Uint8Array(ram, save.at, 1024);
  const g = take(262144);
  x.start(g, (Date.now() ^ (Math.random() * 1e9)) >>> 0);
  try { saved.set(Uint8Array.from(atob(localStorage.getItem(SAVE) || ""), c => c.charCodeAt(0)).subarray(0, 1024)); } catch {}
  x.resume(g, save.at, 256);

  // ---- the drawing list
  const FORMATS = [undefined, "rgba8unorm", "rgba16float", "depth32float", format, "r8unorm", "rgba8unorm-srgb"];
  const buf = {}, tex = {}, samp = {}, layout = {}, pipe = {};
  let waiting = 0, serial = 0, begun = false, groups = new Map();
  const viewOf = (t, o, key) => t.views[key] ??= t.t.createView(o);
  const face = (id, layer, mip) => id === 0 ? ctx.getCurrentTexture().createView() :
    viewOf(tex[id], { dimension: "2d", baseArrayLayer: layer, arrayLayerCount: 1, baseMipLevel: mip, mipLevelCount: 1 }, layer * 32 + mip);
  const NONE = 9999;
  function play() {
    let i = 1, pass, enc, p, shown;
    const end = list[0] + 1, next = () => list[i++];
    while (i < end) {
      const op = next();
      if (op === 1) { const id = next(), size = next(), usage = next(); buf[id]?.b.destroy(); buf[id] = { b: dev.createBuffer({ size, usage }), n: ++serial }; }
      else if (op === 2) {
        const id = next(), w = next(), h = next(), mipLevelCount = next(), f = FORMATS[next()], sampleCount = next(), cube = next();
        tex[id]?.t.destroy();
        const t = dev.createTexture({ size: [w, h, cube ? 6 : 1], mipLevelCount, format: f, sampleCount, usage: sampleCount > 1 ? 16 | (GPUTextureUsage.TRANSIENT_ATTACHMENT ?? 0) : 20 });
        tex[id] = { t, cube, n: ++serial, views: {} };
        if (groups.size > 400) groups.clear();
      }
      else if (op === 3) {
        const id = next(), k = next(), a = k & 1 ? "linear" : "nearest", w = k & 2 ? "repeat" : "clamp-to-edge";
        samp[id] = dev.createSampler({ magFilter: a, minFilter: a, mipmapFilter: a, addressModeU: w, addressModeV: k & 8 ? "clamp-to-edge" : w, maxAnisotropy: k >> 8 || 1, ...(k & 4 ? { compare: "greater-equal" } : {}) });
      }
      else if (op === 4) {
        const id = next(), n = next();
        layout[id] = Array.from({ length: n }, () => {
          const arrayStride = next(), stepMode = next() ? "instance" : "vertex", m = next();
          return { arrayStride, stepMode, attributes: Array.from({ length: m }, () => ({ shaderLocation: next(), format: ["", "float32", "float32x2", "float32x3", "float32x4"][next()], offset: next() })) };
        });
      }
      else if (op === 5) {
        const id = next(), vs = next(), fs = next(), lay = next(), color = FORMATS[next()], depth = next(), count = next(), blend = next(), cull = next(), a2c = next();
        const name = (k, n) => entry[k + String(n).padStart(2, "0")];
        const f = (s, d) => ({ srcFactor: s, dstFactor: d });
        const mode = [undefined, { color: f("src-alpha", "one-minus-src-alpha"), alpha: f("zero", "one") }, { color: f("one", "one"), alpha: f("zero", "one") },
          { color: f("one", "zero"), alpha: f("zero", "one") }, { color: f("zero", "src"), alpha: f("zero", "one") }, { color: f("one", "one-minus-src-alpha"), alpha: f("one", "one-minus-src-alpha") }][blend];
        waiting++;
        dev.createRenderPipelineAsync({
          layout: "auto", vertex: { module, entryPoint: name("v", vs), buffers: layout[lay] || [] },
          ...(fs ? { fragment: { module, entryPoint: name("f", fs), targets: color ? [{ format: color, blend: mode }] : [] } } : {}),
          primitive: { topology: "triangle-list", frontFace: "cw", cullMode: ["none", "back", "front"][cull] },
          ...(depth ? { depthStencil: { format: "depth32float", depthWriteEnabled: !!(depth & 1), depthCompare: depth & 2 ? "greater-equal" : "always", ...(depth & 4 ? { depthBias: -2, depthBiasSlopeScale: -2.5 } : {}) } } : {}),
          multisample: { count, alphaToCoverageEnabled: !!a2c },
        }).then(p => { pipe[id] = { p, id }; waiting--; }, e => note(`pipeline ${id}: ${e.message}`));
      }
      else if (op === 6) { const id = next(), at = next(), s = src[next()], first = next(), n = next(); dev.queue.writeBuffer(buf[id].b, at, ram, s.at + first * 4, n * 4); }
      else if (op === 7) {
        const color = next(), layer = next(), mip = next(), res = next(), dep = next(), load = next(), loadD = next(), keepD = next(), vx = next(), vy = next(), vw = next(), vh = next();
        enc ??= dev.createCommandEncoder(); shown ||= color === 0;
        pass = enc.beginRenderPass({
          colorAttachments: color === NONE ? [] : [{ view: face(color, layer, mip), resolveTarget: res === NONE ? undefined : face(res, 0, 0), loadOp: load ? "load" : "clear", storeOp: res === NONE ? "store" : "discard", clearValue: [0, 0, 0, 0] }],
          ...(dep === NONE ? {} : { depthStencilAttachment: { view: face(dep, 0, 0), depthClearValue: 0, depthLoadOp: loadD ? "load" : "clear", depthStoreOp: keepD ? "store" : "discard" } }),
        });
        if (vw) { pass.setViewport(vx, vy, vw, vh, 0, 1); pass.setScissorRect(vx, vy, vw, vh); }
      }
      else if (op === 8) { p = pipe[next()]; pass.setPipeline(p.p); }
      else if (op === 9) {
        // uniform buffer, byte offset, size; textures as (slot, id, kind); samplers as (slot, id)
        const from = i, ub = next(), at = next(), size = next(), nt = next(), ts = i; i += nt * 3;
        const ns = next(), ss = i; i += ns * 2;
        let key = p.id + ":" + buf[ub]?.n;
        for (let k = from; k < i; k++) key += "," + list[k];
        for (let k = 0; k < nt; k++) key += "," + tex[list[ts + k * 3 + 1]].n;
        let set = groups.get(key);
        if (!set) {
          const make = (n, entries) => dev.createBindGroup({ layout: p.p.getBindGroupLayout(n), entries });
          set = [];
          if (size) set[0] = make(0, [{ binding: 0, resource: { buffer: buf[ub].b, offset: at, size } }]);
          if (nt) set[1] = make(1, Array.from({ length: nt }, (_, k) => {
            const [slot, id, kind] = list.subarray(ts + k * 3, ts + k * 3 + 3), t = tex[id];
            // kind 0: the whole texture, 1: as a cube, 2 + m: mip m alone, 64 + f * 16 + m: one side of a cube
            return { binding: slot, resource: kind === 0 ? viewOf(t, {}, "all") : kind === 1 ? viewOf(t, { dimension: "cube" }, "cube") : kind < 64 ? face(id, 0, kind - 2) : face(id, (kind - 64) >> 4, (kind - 64) & 15) };
          }));
          if (ns) set[2] = make(2, Array.from({ length: ns }, (_, k) => ({ binding: list[ss + k * 2], resource: samp[list[ss + k * 2 + 1]] })));
          groups.set(key, set);
        }
        set.forEach((s, n) => pass.setBindGroup(n, s));
      }
      else if (op === 10) { const slot = next(), id = next(); pass.setVertexBuffer(slot, buf[id].b, next()); }
      else if (op === 11) pass.setIndexBuffer(buf[next()].b, "uint32");
      else if (op === 12) { const n = next(), m = next(), f = next(); pass.drawIndexed(n, m, f, 0, next()); }
      else if (op === 13) { const n = next(), m = next(), f = next(); pass.draw(n, m, f, next()); }
      else if (op === 14) { pass.end(); pass = null; }
      else if (op === 15) { canvas.width = next(); canvas.height = next(); }
      else throw new Error("unknown drawing step " + op + " at " + i);
    }
    if (enc) dev.queue.submit([enc.finish()]);
    if (shown && !begun) { begun = true; document.getElementById("wait").hidden = true; }
    return !!enc;
  }

  // ---- touches, mouse, keys
  const pointers = new Map();
  let touch = matchMedia("(pointer: coarse)").matches ? 1 : 0, keys = 0, tapped = 0;
  const id = e => e.pointerId % 100000;
  addEventListener("pointerdown", e => {
    e.preventDefault(); focus(); wake();
    touch = e.pointerType === "mouse" ? 0 : 1;
    if (e.button === 0) pointers.set(id(e), { x: e.clientX, y: e.clientY, phase: 1 });
  });
  addEventListener("pointermove", e => { const p = pointers.get(id(e)); if (p) { p.x = e.clientX; p.y = e.clientY; } });
  for (const end of ["pointerup", "pointercancel"]) addEventListener(end, e => { wake(); const p = pointers.get(id(e)); if (p) p.phase |= 2; });
  for (const no of ["contextmenu", "selectstart", "dragstart", "gesturestart"]) addEventListener(no, e => e.preventDefault());
  for (const no of ["touchstart", "touchmove", "touchend"]) document.addEventListener(no, e => e.preventDefault(), { passive: false });
  addEventListener("keydown", e => {
    const k = KEYS[e.code];
    if (!k || e.metaKey || e.ctrlKey) return;
    e.preventDefault(); wake();
    touch = 0; keys |= k; if (!e.repeat) tapped |= k;
  });
  addEventListener("keyup", e => { keys &= ~(KEYS[e.code] || 0); });
  const leave = () => { keys = 0; pointers.clear(); tapped |= AWAY; };
  addEventListener("blur", leave);
  document.addEventListener("visibilitychange", () => { if (document.hidden) { leave(); audio?.suspend(); } else audio?.resume(); });

  // ---- sound: the game renders it, this keeps a tenth of a second queued
  let audio, due = 0;
  function wake() {
    try {
      audio ??= new (window.AudioContext || window.webkitAudioContext)({ latencyHint: "interactive" });
      if (audio.state !== "running") audio.resume();
    } catch {}
  }
  function pump() {
    if (!audio || audio.state !== "running") return;
    const rate = audio.sampleRate, n = 1024;
    if (due < audio.currentTime) due = audio.currentTime + 0.03;
    while (due < audio.currentTime + 0.12) {
      x.sound(g, echo.ref, wave.ref, n, rate);
      const b = audio.createBuffer(2, n, rate);
      b.getChannelData(0).set(new Float32Array(ram, wave.at, n));
      b.getChannelData(1).set(new Float32Array(ram, wave.at + n * 4, n));
      const s = audio.createBufferSource();
      s.buffer = b; s.connect(audio.destination); s.start(due);
      due += n / rate;
    }
  }

  // ---- one frame
  const edge = document.getElementById("edge");
  let last = 0, cost = 0, gpuCost = 0, inFlight = 0;
  function frame(now) {
    if (over) return;
    try { draw(now); } catch (e) { return halt(e); }
    requestAnimationFrame(frame);
  }
  function draw(now) {
    const t0 = performance.now(), pad = getComputedStyle(edge);
    input.fill(0);
    input.set([Math.min(0.1, (now - last) / 1000), document.body.clientWidth, document.body.clientHeight,
      parseFloat(pad.paddingLeft), parseFloat(pad.paddingTop), parseFloat(pad.paddingRight), parseFloat(pad.paddingBottom),
      keys | tapped, touch, waiting, inFlight, gpuCost, 0, cost, 0, devicePixelRatio || 1]);
    last = now; tapped = 0;
    let n = 0;
    for (const [key, p] of pointers) {
      if (n < 6) input.set([key, p.x, p.y, p.phase], 16 + 4 * n++);
      if (p.phase & 2) pointers.delete(key); else p.phase = 0;
    }
    input[14] = n;
    list[0] = 0;
    x.frame(g, inp.at, 48, vert.ref, index.ref, dyn.ref, cmd.ref, land.ref);
    if (play()) { inFlight++; dev.queue.onSubmittedWorkDone().then(() => { inFlight--; gpuCost = performance.now() - t0; }); }
    pump();
    const m = x.save(g, save.ref);
    if (m) try { localStorage.setItem(SAVE, btoa(String.fromCharCode(...saved.subarray(0, m)))); } catch {}
    cost = performance.now() - t0;
  }
  requestAnimationFrame(t => { last = t; frame(t); });
}

const tell = text => { const p = document.getElementById("wait"); p.hidden = false; p.textContent = text; };
// The first graphics error, small, in a corner: worth reading out, not worth stopping for.
function note(text) { const p = document.getElementById("note"); if (p.hidden) { p.hidden = false; p.textContent = "Graphics: " + String(text).slice(0, 300); } }
function halt(e) { tell("Apex Vela can't go on: " + e.message + ". Reload the page to try again."); }
