// All of this page's JavaScript. It lends Slime some memory, tells it where the
// visitor is, and plays the two lists Slime writes: one builds and moves page
// elements, one draws with WebGPU. It knows nothing about this site.
async function run(bytes, shaders) {
  const root = document.documentElement, home = document.getElementById("page"), edge = document.getElementById("edge");
  await Promise.all([200, 400].map(w => document.fonts.load(`${w} 20px Face`))).catch(() => {});
  const x = (await WebAssembly.instantiate(bytes, {})).instance.exports;

  // ---- memory: Slime's allocator owns the first pages, the rest is lent
  const words = Array.from({ length: 7 }, (_, i) => x.need(i));
  let top = x.memory.buffer.byteLength;
  x.memory.grow(Math.ceil((words.reduce((a, n) => a + n * 4 + 64, 0) + 65536) / 65536));
  const ram = x.memory.buffer;
  const take = n => { const p = top; top += (n + 15) & ~15; return p; };
  const [state, inp, glyph, text, draw, data, mesh] = words.map(n => {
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
  let dev, format, module, sampler, entry = {}, waiting = 0, sheet;
  const buf = {}, tex = {}, pipe = {}, screens = {};
  const context = id => screens[id] ??= (c => (c.configure({ device: dev, format, alphaMode: "opaque" }), c))(nodes[id].getContext("webgpu"));
  async function light() {
    const a = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
    if (!a) return;
    const d = await a.requestDevice();
    format = navigator.gpu.getPreferredCanvasFormat();
    module = d.createShaderModule({ code: shaders });
    sampler = d.createSampler({ magFilter: "linear", minFilter: "linear" });
    for (const m of shaders.matchAll(/fn (\w*?([vf]\d\d)_\w*)\(/g)) entry[m[2]] = m[1];
    d.addEventListener("uncapturederror", e => { console.error(e.error.message); d.destroy(); });
    // Without its graphics chip the page goes on with still pictures.
    d.lost.then(() => { dev = null; for (const id in screens) { const c = nodes[id].cloneNode(); c.slime = +id; nodes[id].replaceWith(c); nodes[id] = c; delete screens[id]; } });
    dev = d;
  }
  light().catch(e => console.error(e));
  const texture = (id, w, h, format) => { tex[id]?.destroy(); return tex[id] = dev.createTexture({ size: [w, h], format, usage: 22 }); };
  function paint() {
    let i = 1, enc;
    const l = draw.u, end = l[0] + 1, next = () => l[i++], signed = () => l[i++] - 100000;
    while (i < end) {
      const op = next();
      if (op === 1) { const id = next(), size = next(), usage = next(); buf[id]?.destroy(); buf[id] = dev.createBuffer({ size, usage }); }
      else if (op === 2) { const id = next(), w = next(), h = next(), at = next(); dev.queue.writeTexture({ texture: texture(id, w, h, "rgba16float") }, new Uint8Array(ram, mesh.at + at * 4, w * h * 8), { bytesPerRow: w * 8 }, [w, h]); }
      else if (op === 4) {
        const id = next(), name = k => entry[k + String(id).padStart(2, "0")];
        waiting++;
        dev.createRenderPipelineAsync({ layout: "auto", vertex: { module, entryPoint: name("v") }, fragment: { module, entryPoint: name("f"), targets: [{ format }] } })
          .then(p => { pipe[id] = p; waiting--; }, e => { console.error(e.message); dev?.destroy(); });
      }
      else if (op === 5) { const id = next(), at = next(), first = next(), n = next(); dev.queue.writeBuffer(buf[id], at, ram, data.at + first * 4, n * 4); }
      else if (op === 6) {
        const node = next(), p = pipe[next()], ub = next(), offset = next(), size = next(), pair = [next(), next(), next()].filter(Boolean);
        const group = (n, entries) => pass.setBindGroup(n, dev.createBindGroup({ layout: p.getBindGroupLayout(n), entries }));
        enc ??= dev.createCommandEncoder();
        const pass = enc.beginRenderPass({ colorAttachments: [{ view: context(node).getCurrentTexture().createView(), loadOp: "clear", storeOp: "store" }] });
        pass.setPipeline(p);
        group(0, [{ binding: 0, resource: { buffer: buf[ub], offset, size } }]);
        if (pair.length) { group(1, pair.map((t, k) => ({ binding: k, resource: tex[t].createView() }))); group(2, [{ binding: 0, resource: sampler }]); }
        pass.draw(3); pass.end();
      }
      else if (op === 12) { const c = nodes[next()]; c.width = next(); c.height = next(); }
      else if (op === 13) { const c = nodes[next()], w = c.width = next(), h = c.height = next(); c.getContext("2d").putImageData(new ImageData(new Uint8ClampedArray(ram, mesh.at, w * h * 4), w, h), 0, 0); }
      else if (op === 14) {
        // Print: the page's own type, set letter by letter so that tracking works everywhere.
        const id = next(), w = next(), h = next(), k = (sheet ??= document.createElement("canvas").getContext("2d", { willReadFrequently: true }));
        k.canvas.width = w; k.canvas.height = h;
        k.fillStyle = "#000"; k.fillRect(0, 0, w, h); k.globalCompositeOperation = "lighter";
        for (let n = next(); n > 0; n--) {
          const x = signed(), y = signed(), size = signed() / 10, weight = signed(), track = signed() / 1000 * size;
          k.fillStyle = ["#f00", "#0f0", "#00f", "#ff0"][next()];
          k.font = `${weight} ${size}px Face`;
          const c = Array.from({ length: next() }, () => String.fromCodePoint(next()));
          c.forEach((s, j) => k.fillText(s, x + (j ? k.measureText(c.slice(0, j + 1).join("")).width - k.measureText(s).width : 0) + j * track, y));
        }
        if (id !== 9999) dev.queue.copyExternalImageToTexture({ source: k.canvas }, { texture: texture(id, w, h, "rgba8unorm") }, [w, h]);
        else new Uint8Array(ram, mesh.at, w * h * 4).set(k.getImageData(0, 0, w, h).data);
      }
      else throw new Error("unknown drawing step " + op + " at " + i);
    }
    if (enc) dev.queue.submit([enc.finish()]);
    l[0] = 0;
    return !!enc;
  }

  // ---- the visitor: where they point, press, and which way they like it
  const p = { x: -1, y: -1, on: 0, over: 0, focus: 0, press: 0, turn: 0, value: 0, held: 0, kx: 0, ky: 0 };
  const of = e => { for (let n = e.target; n; n = n.parentNode) if (n.slime) return n.slime; return 0; };
  const at = (x, y, on) => { p.x = x; p.y = y; p.on = on; };
  addEventListener("pointermove", e => { if (e.pointerType !== "touch") { at(e.clientX, e.clientY, 1); p.over = of(e); } });
  // Something with data-grab can be held and moved, by hand or with the arrow keys.
  const grabbed = e => e.target.closest?.("[data-grab]");
  addEventListener("pointerdown", e => { at(e.clientX, e.clientY, 2); if (grabbed(e)) { p.held = of(e); if (e.pointerType === "mouse") e.target.setPointerCapture(e.pointerId); } });
  for (const t of ["pointerup", "pointercancel"]) addEventListener(t, () => { p.held = 0; });
  addEventListener("keydown", e => { const k = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key]; if (k && grabbed(e)) { p.kx += k[0]; p.ky += k[1]; e.preventDefault(); } });
  addEventListener("touchmove", e => at(e.touches[0].clientX, e.touches[0].clientY, 1), { passive: true });
  addEventListener("touchend", () => { p.on = p.over = 0; }, { passive: true });
  root.addEventListener("pointerleave", () => { p.on = p.over = 0; });
  addEventListener("focusin", e => { p.focus = of(e); });
  addEventListener("focusout", () => { p.focus = 0; });
  addEventListener("input", e => { p.turn = of(e); p.value = +e.target.value; });
  addEventListener("click", e => { p.press = of(e); });
  const dark = matchMedia("(prefers-color-scheme: dark)"), calm = matchMedia("(prefers-reduced-motion: reduce)");

  // ---- one frame
  let busy = 0;
  function frame(now) {
    const theme = root.dataset.theme, pad = getComputedStyle(edge);
    inp.f.set([now / 1000, root.clientWidth, innerHeight, edge.offsetHeight, scrollY, devicePixelRatio || 1,
      (theme ? theme === "dark" : dark.matches) ? 1 : 0, calm.matches ? 1 : 0, dev ? 1 : 0, waiting, busy,
      p.x, p.y, p.on, p.over, p.focus, p.press, p.turn, p.value, p.held,
      parseFloat(pad.paddingTop), parseFloat(pad.paddingRight), parseFloat(pad.paddingBottom), parseFloat(pad.paddingLeft), p.kx, p.ky]);
    p.press = p.turn = p.kx = p.ky = 0; if (p.on === 2) p.on = 1;
    x.frame(state.at, inp.at, words[1], glyph.at, words[2], text.ref, draw.ref, data.ref, mesh.ref);
    build();
    if (paint()) { busy++; const done = () => busy--; dev.queue.onSubmittedWorkDone().then(done, done); }
    requestAnimationFrame(frame);
  }
  x.start(state.at);
  requestAnimationFrame(frame);
}
