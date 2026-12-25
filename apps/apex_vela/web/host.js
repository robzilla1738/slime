// The page around the game, and all of its JavaScript. It lends Slime some
// memory, hands it touches and keys, plays the drawing list Slime writes on
// WebGPU, and queues the sound Slime makes. It knows nothing about racing.
const KEYS = {
  ArrowLeft: 1, KeyA: 1, ArrowRight: 2, KeyD: 2, ArrowUp: 4, KeyW: 4, ArrowDown: 8, KeyS: 8,
  Space: 16, KeyC: 32, KeyE: 64, KeyQ: 128, ShiftLeft: 256, ShiftRight: 256, Enter: 512, Escape: 1024, KeyP: 1024, KeyR: 2048,
};
const AWAY = 4096;
const SAVE = "apex-vela.save.1";

async function run(bytes, shaders, manifest) {
  const bindings = apexBindings(manifest);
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
  const module = dev.createShaderModule({ code: shaders });
  const errors = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
  if (errors.length) throw Error(errors.map(m => `line ${m.lineNum}: ${m.message}`).join("\n"));
  const entry = bindings.entry;

  // ---- memory: host reservations and Slime tables share one allocator
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const x = instance.exports;
  const sizes = Array.from({ length: 6 }, (_, i) => x.need(i));
  if (typeof x.__slime_bump_alloc !== "function") throw Error("Slime module has no shared allocator");
  const take = (n, align = 16) => {
    if (!Number.isSafeInteger(n) || n < 0 || n > 0xffffffff) throw RangeError("invalid host reservation");
    return x.__slime_bump_alloc(n, align) >>> 0;
  };
  const lend = n => {
    const at = take(n * 4), ref = take(8);
    new Uint32Array(x.memory.buffer, ref, 2).set([at, n]);
    return { at, ref, n };
  };
  const [vert, index, dyn, cmd, land, echo] = sizes.map(lend);
  const src = [vert, index, dyn];
  const inp = lend(48), wave = lend(4096), save = lend(256);
  let ram, input, list, saved;
  const refresh = () => {
    if (ram === x.memory.buffer) return;
    ram = x.memory.buffer;
    input = new Float32Array(ram, inp.at, 48);
    list = new Uint32Array(ram, cmd.at, cmd.n);
    saved = new Uint8Array(ram, save.at, 1024);
  };
  refresh();
  const g = take(262144);
  refresh();
  x.start(g, (Date.now() ^ (Math.random() * 1e9)) >>> 0);
  refresh();
  try { saved.set(Uint8Array.from(atob(localStorage.getItem(SAVE) || ""), c => c.charCodeAt(0)).subarray(0, 1024)); } catch {}
  x.resume(g, save.at, 256);
  refresh();

  // ---- the drawing list
  const FORMATS = [undefined, "rgba8unorm", "rgba16float", "depth32float", format, "r8unorm", "rgba8unorm-srgb"];
  const buf = {}, tex = {}, samp = {}, layout = {}, pipe = {};
  let waiting = 0, begun = false;
  // Retain at most two frames of draw state, even if uniform offsets change
  // every frame. A replaced asset invalidates both generations immediately.
  let groups = new Map(), previous = new Map();
  const retired = [];
  function replace(resource) {
    groups.clear(); previous.clear();
    if (resource) retired.push(resource);
  }
  const viewOf = (t, o, key) => t.views[key] ??= t.t.createView(o);
  const face = (id, layer, mip) => id === 0 ? ctx.getCurrentTexture().createView() :
    viewOf(tex[id], { dimension: "2d", baseArrayLayer: layer, arrayLayerCount: 1, baseMipLevel: mip, mipLevelCount: 1 }, layer * 32 + mip);
  const NONE = 9999;
  function play() {
    [previous, groups] = [groups, previous];
    groups.clear();
    let i = 1, pass, enc, p, shown;
    const end = list[0] + 1, next = () => list[i++];
    const needPass = op => { if (!pass) throw Error(`op ${op} without active render pass`); };
    while (i < end) {
      const op = next();
      if (op === 1) { const id = next(), size = next(), usage = next(); replace(buf[id]?.b); buf[id] = { b: dev.createBuffer({ size, usage }) }; }
      else if (op === 2) {
        const id = next(), w = next(), h = next(), mipLevelCount = next(), f = FORMATS[next()], sampleCount = next(), cube = next();
        replace(tex[id]?.t);
        const t = dev.createTexture({ size: [w, h, cube ? 6 : 1], mipLevelCount, format: f, sampleCount, usage: sampleCount > 1 ? 16 | (GPUTextureUsage.TRANSIENT_ATTACHMENT ?? 0) : 20 });
        tex[id] = { t, cube, views: {} };
      }
      else if (op === 3) {
        const id = next(), k = next(), a = k & 1 ? "linear" : "nearest", w = k & 2 ? "repeat" : "clamp-to-edge";
        replace();
        const value = dev.createSampler({ magFilter: a, minFilter: a, mipmapFilter: a, addressModeU: w, addressModeV: k & 8 ? "clamp-to-edge" : w, maxAnisotropy: k >> 8 || 1, ...(k & 4 ? { compare: "greater-equal" } : {}) });
        samp[id] = { value, comparison: !!(k & 4) };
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
        const vertex = name("v", vs), fragment = fs ? name("f", fs) : null;
        if (!vertex || (fs && !fragment)) throw Error("missing shader entry for pipeline " + id);
        const resources = bindings.forEntry(fragment);
        const f = (s, d) => ({ srcFactor: s, dstFactor: d });
        const mode = [undefined, { color: f("src-alpha", "one-minus-src-alpha"), alpha: f("zero", "one") }, { color: f("one", "one"), alpha: f("zero", "one") },
          { color: f("one", "zero"), alpha: f("zero", "one") }, { color: f("zero", "src"), alpha: f("zero", "one") }, { color: f("one", "one-minus-src-alpha"), alpha: f("one", "one-minus-src-alpha") }][blend];
        waiting++;
        dev.createRenderPipelineAsync({
          layout: "auto", vertex: { module, entryPoint: vertex, buffers: layout[lay] || [] },
          ...(fs ? { fragment: { module, entryPoint: fragment, targets: color ? [{ format: color, blend: mode }] : [] } } : {}),
          primitive: { topology: "triangle-list", frontFace: "cw", cullMode: ["none", "back", "front"][cull] },
          ...(depth ? { depthStencil: { format: "depth32float", depthWriteEnabled: !!(depth & 1), depthCompare: depth & 2 ? "greater-equal" : "always", ...(depth & 4 ? { depthBias: -2, depthBiasSlopeScale: -2.5 } : {}) } } : {}),
          multisample: { count, alphaToCoverageEnabled: !!a2c },
        }).then(p => { replace(); pipe[id] = { p, id, resources, fragment }; waiting--; }, e => {
          over = true;
          halt(Error(`pipeline ${id}: ${e.message}`));
        });
      }
      else if (op === 6) { const id = next(), at = next(), s = src[next()], first = next(), n = next(); dev.queue.writeBuffer(buf[id].b, at, ram, s.at + first * 4, n * 4); }
      else if (op === 7) {
        if (pass) throw Error("render pass already active before op 7");
        const color = next(), layer = next(), mip = next(), res = next(), dep = next(), load = next(), loadD = next(), keepD = next(), vx = next(), vy = next(), vw = next(), vh = next();
        enc ??= dev.createCommandEncoder(); shown ||= color === 0;
        pass = enc.beginRenderPass({
          colorAttachments: color === NONE ? [] : [{ view: face(color, layer, mip), resolveTarget: res === NONE ? undefined : face(res, 0, 0), loadOp: load ? "load" : "clear", storeOp: res === NONE ? "store" : "discard", clearValue: [0, 0, 0, 0] }],
          ...(dep === NONE ? {} : { depthStencilAttachment: { view: face(dep, 0, 0), depthClearValue: 0, depthLoadOp: loadD ? "load" : "clear", depthStoreOp: keepD ? "store" : "discard" } }),
        });
        if (vw) { pass.setViewport(vx, vy, vw, vh, 0, 1); pass.setScissorRect(vx, vy, vw, vh); }
      }
      else if (op === 8) {
        needPass(8);
        const pid = next();
        p = pipe[pid];
        if (!p) throw Error("missing pipeline " + pid);
        pass.setPipeline(p.p);
      }
      else if (op === 9) {
        needPass(9);
        if (!p) throw Error("missing pipeline before resource bind");
        const from = i, ub = next(), offset = next(), size = next();
        const fields = list.subarray(i, i + bindings.words);
        i += bindings.words;
        if (i > end) throw Error("truncated resource command for pipeline " + p.id);
        let key = String(p.id);
        for (let k = from; k < i; k++) key += "," + list[k];
        const set = groups.get(key) ?? previous.get(key)
          ?? apexBindGroups(dev, p, bindings, buf[ub]?.b, offset, size, fields, tex, samp, viewOf);
        groups.set(key, set);
        set.forEach((s, n) => pass.setBindGroup(n, s));
      }
      else if (op === 10) {
        needPass(10);
        const slot = next(), id = next(), b = buf[id]?.b;
        if (!b) throw Error("missing vertex buffer " + id);
        pass.setVertexBuffer(slot, b, next());
      }
      else if (op === 11) {
        needPass(11);
        const id = next(), b = buf[id]?.b;
        if (!b) throw Error("missing index buffer " + id);
        pass.setIndexBuffer(b, "uint32");
      }
      else if (op === 12) {
        needPass(12);
        if (!p) throw Error("drawIndexed without pipeline");
        const n = next(), m = next(), f = next();
        pass.drawIndexed(n, m, f, 0, next());
      }
      else if (op === 13) {
        needPass(13);
        if (!p) throw Error("draw without pipeline");
        const n = next(), m = next(), f = next();
        pass.draw(n, m, f, next());
      }
      else if (op === 14) { needPass(14); pass.end(); pass = null; p = null; }
      else if (op === 15) { canvas.width = next(); canvas.height = next(); }
      else throw new Error("unknown drawing step " + op + " at " + i);
    }
    if (pass) throw Error("unclosed render pass at end of frame");
    if (enc) dev.queue.submit([enc.finish()]);
    // WebGPU retains submitted objects. Never retire a buffer or image still
    // referenced by an encoder whose work has yet to be submitted.
    for (const resource of retired) resource.destroy();
    retired.length = 0;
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
      const Audio = window.AudioContext || window.webkitAudioContext;
      if (!Audio) return;
      audio ??= new Audio({ latencyHint: "interactive" });
      if (audio.state !== "running") audio.resume();
    } catch {}
  }
  function pump() {
    if (!audio || audio.state !== "running") return;
    const rate = audio.sampleRate, n = 1024;
    if (due < audio.currentTime) due = audio.currentTime + 0.03;
    while (due < audio.currentTime + 0.12) {
      x.sound(g, echo.ref, wave.ref, n, rate);
      refresh();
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
    refresh();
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
    refresh();
    if (play()) { inFlight++; dev.queue.onSubmittedWorkDone().then(() => { inFlight--; gpuCost = performance.now() - t0; }); }
    pump();
    const m = x.save(g, save.ref);
    refresh();
    if (m) try { localStorage.setItem(SAVE, btoa(String.fromCharCode(...saved.subarray(0, m)))); } catch {}
    cost = performance.now() - t0;
  }
  requestAnimationFrame(t => { last = t; frame(t); });
}

const tell = text => { const p = document.getElementById("wait"); p.hidden = false; p.textContent = text; };
// The first graphics error, small, in a corner: worth reading out, not worth stopping for.
function note(text) { const p = document.getElementById("note"); if (p.hidden) { p.hidden = false; p.textContent = "Graphics: " + String(text).slice(0, 300); } }
function halt(e) { tell("Apex Vela can't go on: " + e.message + ". Reload the page to try again."); }
