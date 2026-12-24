// All of this page's JavaScript. It lends Slime some memory, tells it where the
// visitor is, and plays the two lists Slime writes: one builds and moves page
// elements, one draws with WebGPU. It knows nothing about this site.
async function run(bytes, shaders) {
  const root = document.documentElement, home = document.getElementById("page"), edge = document.getElementById("edge");
  await Promise.all([200, 400].map(w => document.fonts.load(`${w} 20px Face`))).catch(() => {});
  const x = (await WebAssembly.instantiate(bytes, {})).instance.exports;

  // ---- memory: Slime's allocator owns the first pages, the rest is lent
  const words = Array.from({ length: 8 }, (_, i) => x.need(i));
  let top = x.memory.buffer.byteLength;
  x.memory.grow(Math.ceil((words.reduce((a, n) => a + n * 4 + 64, 0) + 65536) / 65536));
  const ram = x.memory.buffer;
  const take = n => { const p = top; top += (n + 15) & ~15; return p; };
  const [state, inp, glyph, text, draw, data, mesh, wave] = words.map(n => {
    const at = take(n * 4), ref = take(8);
    new Uint32Array(ram, ref, 2).set([at, n]);
    return { at, ref, u: new Uint32Array(ram, at, n), f: new Float32Array(ram, at, n) };
  });

  // ---- how wide each letter is, at five weights
  const pen = document.createElement("canvas").getContext("2d");
  for (let w = 0, i = 0; w < 5; w++) {
    pen.font = `${w * 100 + 100} 1000px Face`;
    for (let c = 0; c < 272; c++) glyph.f[i++] = pen.measureText(String.fromCodePoint(c < 224 ? c + 32 : c + 7968)).width / 1000;
  }

  // ---- the page list: make, words, attribute, style
  const nodes = [home], SVG = "http://www.w3.org/2000/svg";
  function build() {
    let i = 1;
    const l = text.u, end = l[0] + 1, next = () => l[i++];
    const str = () => { const n = next(); let s = ""; for (let k = 0; k < n; k++) s += String.fromCodePoint(next()); return s; };
    while (i < end) {
      const op = next(), id = next();
      if (op === 1) {
        const up = nodes[next()], tag = str();
        nodes[id] = tag === "svg" || tag === "path" ? document.createElementNS(SVG, tag) : document.createElement(tag);
        nodes[id].slime = id; up.append(nodes[id]);
      }
      else if (op === 2) nodes[id].textContent = str();
      else if (op === 3) { const k = str(), v = str(); k === "value" ? nodes[id].value = v : nodes[id].setAttribute(k, v); }
      else if (op === 4) { const k = str(); nodes[id].style.setProperty(k, str()); }
      else throw new Error("unknown page step " + op + " at " + i);
    }
    l[0] = 0;
  }

  // ---- the drawing list
  let dev, format, module, entry = {}, waiting = 0;
  const buf = {}, tex = {}, layout = {}, pipe = {}, screens = {}, NONE = 9999;
  const context = id => screens[id] ??= (c => (c.configure({ device: dev, format, alphaMode: "opaque" }), c))(nodes[id].getContext("webgpu"));
  const view = id => id >= 1000 ? context(id - 1000).getCurrentTexture().createView() : tex[id].createView();
  async function light() {
    const a = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
    if (!a) return;
    const d = await a.requestDevice();
    format = navigator.gpu.getPreferredCanvasFormat();
    module = d.createShaderModule({ code: shaders });
    for (const m of shaders.matchAll(/fn (\w*?([vf]\d\d)_\w*)\(/g)) entry[m[2]] = m[1];
    d.addEventListener("uncapturederror", e => { console.error(e.error.message); d.destroy(); });
    // Without its graphics chip the page goes on with still pictures.
    d.lost.then(() => { dev = null; for (const id in screens) { const c = nodes[id].cloneNode(); c.slime = +id; nodes[id].replaceWith(c); nodes[id] = c; delete screens[id]; } });
    dev = d;
  }
  light().catch(e => console.error(e));
  function paint() {
    let i = 1, pass, enc;
    const l = draw.u, end = l[0] + 1, next = () => l[i++];
    while (i < end) {
      const op = next();
      if (op === 1) { const id = next(), size = next(), usage = next(); buf[id]?.destroy(); buf[id] = dev.createBuffer({ size, usage }); }
      else if (op === 2) { const id = next(), w = next(), h = next(), f = next(); tex[id]?.destroy(); tex[id] = dev.createTexture({ size: [w, h], format: f ? "depth32float" : format, sampleCount: 4, usage: 16 }); }
      else if (op === 3) {
        const id = next(), n = next();
        layout[id] = Array.from({ length: n }, () => {
          const arrayStride = next(), stepMode = next() ? "instance" : "vertex", m = next();
          return { arrayStride, stepMode, attributes: Array.from({ length: m }, () => ({ shaderLocation: next(), format: ["", "float32", "float32x2", "float32x3", "float32x4"][next()], offset: next() })) };
        });
      }
      else if (op === 4) {
        const id = next(), lay = next(), depth = next(), count = next(), name = k => entry[k + String(id).padStart(2, "0")];
        waiting++;
        dev.createRenderPipelineAsync({
          layout: "auto", vertex: { module, entryPoint: name("v"), buffers: layout[lay] || [] }, fragment: { module, entryPoint: name("f"), targets: [{ format }] },
          primitive: { topology: "triangle-list" }, multisample: { count },
          ...(depth ? { depthStencil: { format: "depth32float", depthWriteEnabled: true, depthCompare: "greater-equal" } } : {}),
        }).then(p => { pipe[id] = p; waiting--; }, e => { console.error(e.message); dev?.destroy(); });
      }
      else if (op === 5) { const id = next(), at = next(), s = next() ? mesh : data, first = next(), n = next(); dev.queue.writeBuffer(buf[id], at, ram, s.at + first * 4, n * 4); }
      else if (op === 6) {
        const color = next(), res = next(), dep = next(), clearValue = [0, 0, 0].map(() => next() / 255);
        enc ??= dev.createCommandEncoder();
        pass = enc.beginRenderPass({
          colorAttachments: [{ view: view(color), resolveTarget: res === NONE ? undefined : view(res), loadOp: "clear", storeOp: res === NONE ? "store" : "discard", clearValue: [...clearValue, 1] }],
          ...(dep === NONE ? {} : { depthStencilAttachment: { view: view(dep), depthClearValue: 0, depthLoadOp: "clear", depthStoreOp: "discard" } }),
        });
      }
      else if (op === 7) {
        const p = pipe[next()], ub = next(), offset = next(), size = next();
        pass.setPipeline(p);
        pass.setBindGroup(0, dev.createBindGroup({ layout: p.getBindGroupLayout(0), entries: [{ binding: 0, resource: { buffer: buf[ub], offset, size } }] }));
      }
      else if (op === 8) { const slot = next(), id = next(); pass.setVertexBuffer(slot, buf[id], next()); }
      else if (op === 9) { pass.setIndexBuffer(buf[next()], "uint32"); pass.drawIndexed(next()); }
      else if (op === 10) pass.draw(next());
      else if (op === 11) { pass.end(); pass = null; }
      else if (op === 12) { const c = nodes[next()]; c.width = next(); c.height = next(); }
      else if (op === 13) { const c = nodes[next()], w = c.width = next(), h = c.height = next(); c.getContext("2d").putImageData(new ImageData(new Uint8ClampedArray(ram, mesh.at, w * h * 4), w, h), 0, 0); }
      else throw new Error("unknown drawing step " + op + " at " + i);
    }
    if (enc) dev.queue.submit([enc.finish()]);
    l[0] = 0;
    return !!enc;
  }

  // ---- the visitor: where they point, press, and which way they like it
  const p = { x: -1, y: -1, on: 0, over: 0, focus: 0, press: 0, turn: 0, value: 0 };
  const of = e => { for (let n = e.target; n; n = n.parentNode) if (n.slime) return n.slime; return 0; };
  const at = (x, y, on) => { p.x = x; p.y = y; p.on = on; };
  addEventListener("pointermove", e => { if (e.pointerType !== "touch") { at(e.clientX, e.clientY, 1); p.over = of(e); } });
  addEventListener("pointerdown", e => at(e.clientX, e.clientY, 2));
  addEventListener("touchmove", e => at(e.touches[0].clientX, e.touches[0].clientY, 1), { passive: true });
  addEventListener("touchend", () => { p.on = p.over = 0; }, { passive: true });
  root.addEventListener("pointerleave", () => { p.on = p.over = 0; });
  addEventListener("focusin", e => { p.focus = of(e); });
  addEventListener("focusout", () => { p.focus = 0; });
  addEventListener("input", e => { p.turn = of(e); p.value = +e.target.value; });
  addEventListener("click", e => { p.press = of(e); if (e.target.closest?.("[data-sound]")) wake(); });
  const dark = matchMedia("(prefers-color-scheme: dark)"), calm = matchMedia("(prefers-reduced-motion: reduce)");

  // ---- sound: Slime makes it, this keeps a tenth of a second queued
  let audio, due = 0, loud = 0;
  function wake() {
    try { if (navigator.audioSession) navigator.audioSession.type = "playback"; } catch {}  // heard with the iPhone's silent switch on: they pressed Listen
    try { audio ??= new (window.AudioContext || window.webkitAudioContext)(); audio.resume(); } catch {}
  }
  function pump() {
    if (!audio) return;
    if (!loud || document.hidden) { if (audio.state === "running" && due < audio.currentTime) audio.suspend(); return; }
    if (audio.state !== "running") return;
    const rate = audio.sampleRate, n = 1024;
    if (due < audio.currentTime) due = audio.currentTime + 0.03;
    while (due < audio.currentTime + 0.12) {
      x.sound(state.at, wave.ref, n, rate);
      const b = audio.createBuffer(2, n, rate), s = audio.createBufferSource();
      for (const side of [0, 1]) b.getChannelData(side).set(wave.f.subarray(side * n, side * n + n));
      s.buffer = b; s.connect(audio.destination); s.start(due);
      due += n / rate;
    }
  }

  // ---- one frame
  let busy = 0;
  function frame(now) {
    const theme = root.dataset.theme, pad = getComputedStyle(edge);
    inp.f.set([now / 1000, root.clientWidth, innerHeight, edge.offsetHeight, scrollY, devicePixelRatio || 1,
      (theme ? theme === "dark" : dark.matches) ? 1 : 0, calm.matches ? 1 : 0, dev ? 1 : 0, waiting, busy,
      p.x, p.y, p.on, p.over, p.focus, p.press, p.turn, p.value, audio?.state === "running" ? 1 : 0,
      parseFloat(pad.paddingTop), parseFloat(pad.paddingRight), parseFloat(pad.paddingBottom), parseFloat(pad.paddingLeft)]);
    p.press = p.turn = 0; if (p.on === 2) p.on = 1;
    loud = x.frame(state.at, inp.at, words[1], glyph.at, words[2], text.ref, draw.ref, data.ref, mesh.ref);
    build();
    if (paint()) { busy++; const done = () => busy--; dev.queue.onSubmittedWorkDone().then(done, done); }
    pump();
    requestAnimationFrame(frame);
  }
  x.start(state.at);
  requestAnimationFrame(frame);
}
