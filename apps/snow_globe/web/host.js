// The page around the globe, and all of its JavaScript. It lends Slime some
// memory, hands it touches and the time, plays the list of drawing steps that
// Slime writes, and queues the sound that Slime makes. Nothing about the globe
// itself is decided here.
async function run(bytes, shaders, manifest) {
  if (!navigator.gpu) throw new Error("This browser can't draw it yet. On iPhone it needs iOS 26 or newer; on a computer, a current Chrome, Edge or Safari.");
  const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw new Error("This device has no graphics chip that the page can use.");
  const dev = await adapter.requestDevice();
  const canvas = document.getElementById("view"), ctx = canvas.getContext("webgpu");
  const format = navigator.gpu.getPreferredCanvasFormat();
  ctx.configure({ device: dev, format, alphaMode: "opaque" });
  let over = false;
  dev.addEventListener("uncapturederror", e => note(e.error.message));
  dev.lost.then(i => { over = true; halt(new Error("The graphics chip was taken away (" + (i.message || i.reason) + "). Reload the page to see it again.")); });
  const module = dev.createShaderModule({ code: shaders });
  const wrong = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
  if (wrong.length) throw Error(wrong.map(m => `line ${m.lineNum}: ${m.message}`).join("\n"));
  const entry = {};
  for (const e of manifest.entry_points) { const m = /(?:^|_)([vfc]\d\d)_\w+$/.exec(e.source_name || e.shader_name); if (m) entry[m[1]] = e.shader_name; }
  const name = (k, n) => { const s = entry[k + String(n).padStart(2, "0")]; if (!s) throw Error("no shader " + k + n); return s; };

  // ---- memory, lent once
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const x = instance.exports;
  const lend = n => { const at = x.__slime_bump_alloc(n * 4, 16) >>> 0, ref = x.__slime_bump_alloc(8, 16) >>> 0; new Uint32Array(x.memory.buffer, ref, 2).set([at, n]); return { at, ref, n }; };
  const [vert, index, dyn, cmd, grid, cell, echo] = Array.from({ length: 7 }, (_, i) => lend(x.need(i)));
  const src = [vert, index, dyn], inp = lend(64), wave = lend(4096), g = x.__slime_bump_alloc(524288, 16) >>> 0;
  let ram, input, list;
  const refresh = () => { if (ram !== x.memory.buffer) { ram = x.memory.buffer; input = new Float32Array(ram, inp.at, 64); list = new Uint32Array(ram, cmd.at, cmd.n); } };
  x.start(g, (Date.now() ^ (Math.random() * 1e9)) >>> 0);
  refresh();

  // ---- the drawing list
  const FORMATS = [undefined, "rgba8unorm", "rgba16float", "depth32float", format, "r8unorm", "rgba16float"];
  const buf = {}, tex = {}, samp = {}, layout = {}, pipe = {}, NONE = 9999, old = [];
  let waiting = 0, begun = false, groups = new Map();
  const view = (t, mip) => t.views[mip] ??= t.t.createView(mip === 99 ? {} : { baseMipLevel: mip, mipLevelCount: 1 });
  const face = (id, mip) => id === 0 ? ctx.getCurrentTexture().createView() : view(tex[id], mip);
  const swap = o => { groups.clear(); if (o) old.push(o); };
  const ready = (id, make) => { waiting++; make.then(p => { pipe[id] = { p, id }; groups.clear(); waiting--; }, e => { over = true; halt(Error(`drawing step ${id}: ${e.message}`)); }); };
  function play() {
    let i = 1, pass, enc, p, shown;
    const end = list[0] + 1, next = () => list[i++];
    while (i < end) {
      const op = next();
      if (op === 1) { const id = next(), size = next(), usage = next(); swap(buf[id]); buf[id] = dev.createBuffer({ size, usage }); }
      else if (op === 2) {
        const id = next(), w = next(), h = next(), mipLevelCount = next(), f = FORMATS[next()], sampleCount = next();
        swap(tex[id]?.t);
        tex[id] = { views: {}, t: dev.createTexture({ size: [w, h], mipLevelCount, format: f, sampleCount, usage: sampleCount > 1 ? 16 : 20 }) };
      }
      else if (op === 3) { const id = next(), k = next(), a = k & 1 ? "linear" : "nearest", w = k & 2 ? "repeat" : "clamp-to-edge"; samp[id] = dev.createSampler({ magFilter: a, minFilter: a, mipmapFilter: a, addressModeU: w, addressModeV: w }); }
      else if (op === 4) {
        const id = next(), n = next();
        layout[id] = Array.from({ length: n }, () => {
          const arrayStride = next(), stepMode = next() ? "instance" : "vertex", m = next();
          return { arrayStride, stepMode, attributes: Array.from({ length: m }, () => ({ shaderLocation: next(), format: ["", "float32", "float32x2", "float32x3", "float32x4"][next()], offset: next() })) };
        });
      }
      else if (op === 5) {
        const id = next(), vs = next(), fs = next(), lay = next(), color = FORMATS[next()], depth = next(), count = next(), blend = next(), cull = next();
        const f = (s, d) => ({ srcFactor: s, dstFactor: d });
        const mode = [undefined, { color: f("src-alpha", "one-minus-src-alpha"), alpha: f("one", "one-minus-src-alpha") }, { color: f("one", "one"), alpha: f("one", "one") }, { color: f("one", "one-minus-src-alpha"), alpha: f("one", "one-minus-src-alpha") }][blend];
        ready(id, dev.createRenderPipelineAsync({
          layout: "auto", vertex: { module, entryPoint: name("v", vs), buffers: layout[lay] || [] },
          fragment: { module, entryPoint: name("f", fs), targets: [{ format: color, blend: mode }] },
          primitive: { topology: "triangle-list", frontFace: "cw", cullMode: ["none", "back", "front"][cull] },
          ...(depth ? { depthStencil: { format: "depth32float", depthWriteEnabled: depth === 1, depthCompare: depth < 3 ? "greater-equal" : "always" } } : {}),
          multisample: { count },
        }));
      }
      else if (op === 6) { const id = next(), at = next(), s = src[next()], first = next(), n = next(); dev.queue.writeBuffer(buf[id], at, ram, s.at + first * 4, n * 4); }
      else if (op === 7) {
        const color = next(), mip = next(), res = next(), dep = next(), load = next(), loadD = next(), keepD = next(), vx = next(), vy = next(), vw = next(), vh = next();
        enc ??= dev.createCommandEncoder(); shown ||= color === 0 || res === 0;
        pass = enc.beginRenderPass({
          colorAttachments: [{ view: face(color, mip), resolveTarget: res === NONE ? undefined : face(res, 0), loadOp: load ? "load" : "clear", storeOp: res === NONE ? "store" : "discard", clearValue: [0, 0, 0, 0] }],
          ...(dep === NONE ? {} : { depthStencilAttachment: { view: face(dep, 0), depthClearValue: 0, depthLoadOp: loadD ? "load" : "clear", depthStoreOp: keepD ? "store" : "discard" } }),
        });
        if (vw) { pass.setViewport(vx, vy, vw, vh, 0, 1); pass.setScissorRect(vx, vy, vw, vh); }
      }
      else if (op === 8) { p = pipe[next()]; if (!p) throw Error("a drawing step was used before it was ready"); pass.setPipeline(p.p); }
      else if (op === 9) {
        const from = i - 1, group = next(), n = next(), parts = [];
        for (let k = 0; k < n; k++) { const slot = next(), kind = next(), id = next(), at = next(), size = next(); parts.push([slot, kind, id, at, size]); }
        let key = String(p.id);
        for (let k = from; k < i; k++) key += "," + list[k];
        let set = groups.get(key);
        if (!set) {
          if (groups.size > 400) groups.clear();
          set = dev.createBindGroup({ layout: p.p.getBindGroupLayout(group), entries: parts.map(([binding, kind, id, at, size]) => ({ binding,
            resource: kind === 0 ? { buffer: buf[id], offset: at, size: size || undefined } : kind === 1 ? view(tex[id], at) : samp[id] })) });
          groups.set(key, set);
        }
        pass.setBindGroup(group, set);
      }
      else if (op === 10) { const slot = next(), id = next(); pass.setVertexBuffer(slot, buf[id], next()); }
      else if (op === 11) pass.setIndexBuffer(buf[next()], "uint32");
      else if (op === 12) pass.drawIndexed(next(), next(), next(), next(), next());
      else if (op === 13) pass.draw(next(), next(), next(), next());
      else if (op === 14) { pass.end(); pass = p = null; }
      else if (op === 15) { canvas.width = next(); canvas.height = next(); }
      else if (op === 16) { const id = next(), cs = next(); ready(id, dev.createComputePipelineAsync({ layout: "auto", compute: { module, entryPoint: name("c", cs) } })); }
      else if (op === 17) { enc ??= dev.createCommandEncoder(); pass = enc.beginComputePass(); }
      else if (op === 18) pass.dispatchWorkgroups(next(), next(), next());
      else throw new Error("unknown drawing step " + op + " at " + i);
    }
    if (enc) dev.queue.submit([enc.finish()]);
    for (const o of old) o.destroy();
    old.length = 0;
    if (shown && !begun) { begun = true; document.getElementById("wait").hidden = true; }
    return !!enc;
  }

  // ---- touches, wheel, tilt
  const pointers = new Map(), id = e => e.pointerId % 100000, tilt = [0, 0, 0, 0];
  let wheel = 0, keys = 0;
  addEventListener("pointerdown", e => { e.preventDefault(); wake(); if (e.button === 0) pointers.set(id(e), { x: e.clientX, y: e.clientY, phase: 1 }); });
  addEventListener("pointermove", e => { const p = pointers.get(id(e)); if (p) { p.x = e.clientX; p.y = e.clientY; } });
  for (const end of ["pointerup", "pointercancel"]) addEventListener(end, e => { wake(); const p = pointers.get(id(e)); if (p) p.phase |= 2; });
  for (const no of ["contextmenu", "selectstart", "dragstart", "gesturestart"]) addEventListener(no, e => e.preventDefault());
  for (const no of ["touchstart", "touchmove", "touchend"]) document.addEventListener(no, e => e.preventDefault(), { passive: false });
  addEventListener("wheel", e => { e.preventDefault(); wheel += e.deltaY; }, { passive: false });
  addEventListener("keydown", e => { const k = { ArrowLeft: 1, ArrowRight: 2, Space: 4, KeyM: 8 }[e.code]; if (k && !e.repeat) { e.preventDefault(); wake(); keys |= k; } });
  const Motion = window.DeviceMotionEvent;
  const felt = e => { const a = e.acceleration; if (a && a.x != null) { tilt[0] = 1; for (let k = 0; k < 3; k++) { const v = a["xyz"[k]]; if (Math.abs(v) > Math.abs(tilt[k + 1])) tilt[k + 1] = v; } } };
  let asked = !Motion;
  if (Motion && !Motion.requestPermission) addEventListener("devicemotion", felt);
  function ask() { if (asked) return; asked = true; Motion.requestPermission?.().then(a => { if (a === "granted") addEventListener("devicemotion", felt); }).catch(() => {}); }
  addEventListener("click", () => { if (list && x.wants(g)) ask(); });
  document.addEventListener("visibilitychange", () => { if (document.hidden) { pointers.clear(); audio?.suspend(); } else audio?.resume(); });

  // ---- sound: Slime renders it, this keeps a little queued
  let audio, due = 0;
  function wake() {
    try {
      const Audio = window.AudioContext || window.webkitAudioContext;
      if (Audio) { audio ??= new Audio({ latencyHint: "interactive" }); if (audio.state !== "running") audio.resume(); }
    } catch {}
  }
  function pump() {
    if (!audio || audio.state !== "running") return;
    const rate = audio.sampleRate, n = 1024;
    if (due < audio.currentTime) due = audio.currentTime + 0.05;
    while (due < audio.currentTime + 0.18) {
      x.sound(g, echo.ref, wave.ref, n, rate); refresh();
      const b = audio.createBuffer(2, n, rate), s = audio.createBufferSource();
      for (let c = 0; c < 2; c++) b.getChannelData(c).set(new Float32Array(ram, wave.at + c * n * 4, n));
      s.buffer = b; s.connect(audio.destination); s.start(due); due += n / rate;
    }
  }

  // ---- one frame
  const edge = document.getElementById("edge"), coarse = matchMedia("(pointer: coarse)").matches ? 1 : 0;
  let last = 0, cost = 0, gpuCost = 0, inFlight = 0;
  function frame(now) { if (over) return; try { draw(now); } catch (e) { over = true; return halt(e); } requestAnimationFrame(frame); }
  function draw(now) {
    const t0 = performance.now(), pad = getComputedStyle(edge), s = k => parseFloat(pad["padding" + k]);
    refresh(); input.fill(0);
    input.set([Math.min(0.1, (now - last) / 1000), document.body.clientWidth, document.body.clientHeight, s("Left"), s("Top"), s("Right"), s("Bottom"),
      keys, coarse, waiting, inFlight, gpuCost, wheel, cost, 0, devicePixelRatio || 1]);
    input.set([...tilt, audio && audio.state === "running" ? 1 : 0, Motion && Motion.requestPermission && !asked ? 1 : 0], 40);
    last = now; keys = wheel = 0; tilt.fill(0);
    let n = 0;
    for (const [key, p] of pointers) { if (n < 6) input.set([key, p.x, p.y, p.phase], 16 + 4 * n++); if (p.phase & 2) pointers.delete(key); else p.phase = 0; }
    input[14] = n; list[0] = 0;
    x.frame(g, inp.at, 64, vert.ref, index.ref, dyn.ref, cmd.ref, grid.ref, cell.ref); refresh();
    if (play()) { inFlight++; dev.queue.onSubmittedWorkDone().then(() => { inFlight--; gpuCost = performance.now() - t0; }); }
    pump();
    cost = performance.now() - t0;
  }
  requestAnimationFrame(t => { last = t; frame(t); });
}

function tell(text) { const p = document.getElementById("wait"); p.hidden = false; p.textContent = text; }
function note(text) { const p = document.getElementById("note"); if (p.hidden) { p.hidden = false; p.textContent = "Graphics: " + String(text).slice(0, 300); } }
function halt(e) { console.error(e); tell(e.message); }
