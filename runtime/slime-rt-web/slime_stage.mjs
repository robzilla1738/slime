/**
 * Slime Stage: the browser side of a whole application written in Slime.
 *
 * A web page may only reach WebGPU, WebAudio and input events from script, so
 * this file lends those to a Slime module and does nothing else. It has no
 * idea what it is showing. `slime build --lib --target web --bundle-html`
 * inlines it when a package exports `stage_frame`.
 *
 * Exports the module provides. A slice to read arrives as address and length,
 * one to write as the address of such a pair:
 *   stage_need(k) -> u32           sizes of the lent buffers, in 32-bit words
 *   stage_start(state, seed)       fill in a fresh state
 *   stage_load(state, saved)       what stage_save kept last time, or zeros
 *   stage_save(state, saved) -> u32   words to keep, 0 when nothing changed
 *   stage_frame(state, input, vert, index, dyn, land, cmd, voice)
 *       vert is a plain pointer, for a struct the program lays over it
 *   stage_voice_start(synth, rate) and stage_voice(synth, voice, out, n)
 *   stage_splash(state, width, height, out) -> u32   optional: lines to show
 *       until the first frame is drawn, see `curtain`
 *
 * stage_frame leaves a list of drawing commands in `cmd` (word 0 counts the
 * words that follow) and the numbers its synthesiser needs in `voice`. The
 * same module runs a second time inside an AudioWorklet for the sound.
 */
const NONE = 0xffff;
const FORMATS = [null, "rgba8unorm", "rgba8unorm-srgb", "rgba16float", "rg16float", "r8unorm", "r16float", "rgb10a2unorm", null, "depth32float", "rg8unorm", "r32float"];
const CANVAS = 8, DEPTH = 9;
const VERTEX = [null, "float32", "float32x2", "float32x3", "float32x4", "snorm8x4", "unorm8x4", "uint32", "uint8x4", "unorm16x2", "snorm16x2"];
const f = (srcFactor, dstFactor) => ({ srcFactor, dstFactor, operation: "add" });
const BLEND = [undefined,
  { color: f("src-alpha", "one-minus-src-alpha"), alpha: f("one", "one-minus-src-alpha") },
  { color: f("one", "one"), alpha: f("zero", "one") },
  { color: f("one", "one-minus-src-alpha"), alpha: f("one", "one-minus-src-alpha") },
  { color: f("zero", "src"), alpha: f("zero", "one") },
  { color: f("zero", "one"), alpha: f("zero", "one") }];
/** Order of the keys in the input block. Slime reads them by this number. */
const KEYS = ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "KeyA", "KeyD", "KeyW", "KeyS", "Space", "Enter", "Escape", "ShiftLeft", "ShiftRight",
  "ControlLeft", "Tab", "KeyC", "KeyE", "KeyQ", "KeyR", "KeyP", "KeyV", "KeyB", "KeyZ", "KeyX", "KeyM", "KeyH", "KeyL", "KeyF", "KeyT", "KeyG", "KeyN",
  "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Backspace", "Numpad4", "Numpad6", "Numpad8", "Numpad2", "Comma", "Period"];
const INPUT = 256, TOUCHES = 6, SPLASH = 32768;

/** Which bindings each shader entry uses, from the compiler's manifest. */
function readManifest(manifest) {
  const kinds = new Map(), entries = new Map(), at = (g, b) => g + "/" + b;
  for (const u of manifest.uniforms ?? []) kinds.set(at(u.group, u.binding), { buffer: { type: "uniform", hasDynamicOffset: true }, size: u.byte_size });
  for (const s of manifest.storage_columns ?? []) kinds.set(at(s.group, s.binding), { buffer: { type: s.read_write ? "storage" : "read-only-storage" } });
  const RES = {
    "texture2d<float>": { texture: { sampleType: "float" } }, "texturecube<float>": { texture: { sampleType: "float", viewDimension: "cube" } },
    depth_texture2d: { texture: { sampleType: "depth" } }, sampler: { sampler: { type: "filtering" } }, comparison_sampler: { sampler: { type: "comparison" } },
  };
  for (const r of manifest.resources ?? []) {
    if (!RES[r.kind]) throw Error("unknown shader resource kind " + r.kind);
    kinds.set(at(r.group, r.binding), RES[r.kind]);
  }
  for (const e of manifest.entry_points) entries.set(e.shader_name, { ...e, uses: new Map() });
  for (const m of manifest.metal_bindings ?? []) entries.get(m.entry)?.uses.set(at(m.group, m.binding), [m.group, m.binding]);
  return {
    kinds,
    find(name, stage) {
      const all = [...entries.values()].filter(e => e.stage === stage && (e.source_name === name || e.source_name.endsWith("__" + name)));
      if (all.length !== 1) throw Error(`shader entry ${name} (${stage}): ${all.length} found`);
      return all[0];
    },
  };
}

/** Plays a command list written by Slime on one GPU device. */
export function createPlayer(dev, module, manifest, format, present) {
  const man = readManifest(manifest), formats = FORMATS.slice();
  formats[CANVAS] = format;
  const buf = [], tex = [], samp = [], pipe = [], layouts = new Map(), slots = new Map(), dead = [], bits = new Float32Array(1), word = new Uint32Array(bits.buffer);
  let groups = new Map(), waiting = 0, serial = 0, failed = null;
  const forget = old => { groups = new Map(); if (old) dead.push(old); };
  const float = w => { word[0] = w; return bits[0]; };

  function viewOf(t, key) {
    if (t.views[key]) return t.views[key];
    // 0: everything. 1 + mip: one level. 64 + layer * 16 + mip: one level of one side.
    const one = key === 0 ? { dimension: t.cube ? "cube" : "2d" } : key < 64
      ? { dimension: "2d", baseMipLevel: key - 1, mipLevelCount: 1, arrayLayerCount: 1 }
      : { dimension: "2d", baseArrayLayer: (key - 64) >> 4, arrayLayerCount: 1, baseMipLevel: (key - 64) & 15, mipLevelCount: 1 };
    return t.views[key] = t.t.createView(one);
  }
  /** Group layouts for the union of what the given entries bind. */
  function layoutFor(list) {
    const all = new Map();
    for (const e of list) for (const [key, [g, b]] of e.uses) {
      const kind = man.kinds.get(key);
      if (!kind) throw Error(`${e.source_name} uses an undescribed binding ${key}`);
      const seen = all.get(key) ?? { g, b, kind, visibility: 0 };
      seen.visibility |= { vertex: 1, fragment: 2, compute: 4 }[e.stage];
      all.set(key, seen);
    }
    const sorted = [...all.values()].sort((a, b) => a.g - b.g || a.b - b.b);
    const key = sorted.map(s => `${s.g}.${s.b}.${s.visibility}`).join();
    if (layouts.has(key)) return layouts.get(key);
    const sets = [];
    for (const s of sorted) (sets[s.g] ??= []).push(s);
    for (let g = 0; g < sets.length; g++) sets[g] ??= [];
    const made = sets.map(set => {
      const bgl = dev.createBindGroupLayout({ entries: set.map(({ b, kind: { size, ...kind }, visibility }) => ({ binding: b, visibility, ...kind })) });
      return { bgl, set, id: ++serial };
    });
    const out = { made, layout: dev.createPipelineLayout({ bindGroupLayouts: made.map(m => m.bgl) }) };
    layouts.set(key, out);
    return out;
  }
  function bindAll(pass, p) {
    for (let g = 0; g < p.sets.length; g++) {
      const { bgl, set, id } = p.sets[g], offsets = [];
      let key = "" + id;
      for (const s of set) {
        const slot = slots.get(s.g * 1000 + s.b);
        if (!slot) throw Error(`nothing bound at ${s.g}/${s.b} for pipeline ${p.id}`);
        key += "|" + slot.id + "," + slot.view;
        if (s.kind.size) offsets.push(slot.offset);
      }
      let group = groups.get(key);
      if (!group) {
        group = dev.createBindGroup({ layout: bgl, entries: set.map(s => {
          const slot = slots.get(s.g * 1000 + s.b);
          let resource;
          if (s.kind.buffer) resource = { buffer: buf[slot.id], offset: 0, ...(s.kind.size ? { size: s.kind.size } : {}) };
          else if (s.kind.sampler) resource = samp[slot.id];
          else resource = viewOf(tex[slot.id], slot.view);
          if (!resource) throw Error(`missing asset ${slot.id} at ${s.g}/${s.b}`);
          return { binding: s.b, resource };
        }) });
        groups.set(key, group);
      }
      pass.setBindGroup(g, group, offsets);
    }
  }
  function made(id, start) {
    waiting++;
    start.then(p => { pipe[id].p = p; waiting--; }, e => { failed = Error(`pipeline ${id}: ${e.message}`); });
  }

  /** Returns whether anything was drawn on the canvas. */
  function play(list, ram, src, host) {
    if (failed) throw failed;
    let i = 1, enc = null, pass = null, p = null, dirty = false, shown = false;
    const end = list[0] + 1, next = () => list[i++];
    const text = () => { const n = next(), at = i * 4; i += (n + 3) >> 2; return String.fromCharCode(...new Uint8Array(list.buffer, list.byteOffset + at, n)); };
    const ready = () => { if (!pass || !p) throw Error("drawing outside a pass or without a pipeline at " + i); if (dirty) { bindAll(pass, p); dirty = false; } };
    const upload = () => { if (enc) { if (pass) throw Error("upload inside a pass"); dev.queue.submit([enc.finish()]); enc = null; } };
    while (i < end) {
      const op = next();
      switch (op) {
        case 1: { const id = next(), size = next(), usage = next(); forget(buf[id]); buf[id] = dev.createBuffer({ size, usage }); break; }
        case 2: {
          const id = next(), w = next(), h = next(), cube = next(), mipLevelCount = next(), fmt = next(); let usage = 4 | 16 | 2;
          forget(tex[id]?.t);
          tex[id] = { t: dev.createTexture({ size: [w, h, cube ? 6 : 1], mipLevelCount, format: formats[fmt], usage }), cube, views: [], w, h };
          break;
        }
        case 3: {
          const id = next(), k = next(), maxAnisotropy = next() || 1, lin = k & 1 ? "linear" : "nearest", mode = b => k & b ? "repeat" : "clamp-to-edge";
          forget();
          samp[id] = dev.createSampler({ magFilter: lin, minFilter: lin, mipmapFilter: lin, addressModeU: mode(2), addressModeV: mode(4), maxAnisotropy, ...(k & 8 ? { compare: "greater-equal" } : {}) });
          break;
        }
        case 4: {
          const id = next(), vs = man.find(text(), "vertex"), fname = text(), fs = fname ? man.find(fname, "fragment") : null;
          const buffers = Array.from({ length: next() }, () => {
            const arrayStride = next(), stepMode = next() ? "instance" : "vertex", n = next();
            return { arrayStride, stepMode, attributes: Array.from({ length: n }, () => ({ shaderLocation: next(), format: VERTEX[next()], offset: next() })) };
          });
          const targets = Array.from({ length: next() }, () => { const fm = next(), b = next(); return { format: formats[fm], blend: BLEND[b], writeMask: b === 5 ? 0 : 15 }; });
          const depth = next(), write = next(), test = next(), bias = next() | 0, slope = float(next()), cull = next();
          const l = layoutFor(fs ? [vs, fs] : [vs]);
          pipe[id] = { id, sets: l.made, p: null };
          made(id, dev.createRenderPipelineAsync({
            layout: l.layout, vertex: { module, entryPoint: vs.shader_name, buffers },
            ...(fs ? { fragment: { module, entryPoint: fs.shader_name, targets } } : {}),
            primitive: { topology: "triangle-list", frontFace: "cw", cullMode: ["none", "back", "front"][cull] },
            ...(depth ? { depthStencil: { format: formats[DEPTH], depthWriteEnabled: !!write, depthCompare: ["always", "greater-equal", "greater", "equal"][test], depthBias: bias, depthBiasSlopeScale: slope } } : {}),
          }));
          break;
        }
        case 5: {
          const id = next(), cs = man.find(text(), "compute"), l = layoutFor([cs]);
          pipe[id] = { id, sets: l.made, p: null };
          made(id, dev.createComputePipelineAsync({ layout: l.layout, compute: { module, entryPoint: cs.shader_name } }));
          break;
        }
        case 6: { const id = next(), at = next(), s = src[next()], first = next(), n = next(); upload(); if ((first + n) > s.n) throw Error("upload past its source"); dev.queue.writeBuffer(buf[id], at, ram, s.at + first * 4, n * 4); break; }
        case 7: {
          const id = next(), layer = next(), mipLevel = next(), x = next(), y = next(), w = next(), h = next(), s = src[next()], first = next(), row = next(); upload();
          dev.queue.writeTexture({ texture: tex[id].t, mipLevel, origin: [x, y, layer] }, new Uint8Array(ram, s.at + first * 4, row * h * 4), { bytesPerRow: row * 4 }, [w, h]);
          break;
        }
        case 8: {
          if (pass) throw Error("a pass is already open");
          const colorAttachments = Array.from({ length: next() }, () => {
            const id = next(), layer = next(), mip = next(), load = next(), clearValue = [float(next()), float(next()), float(next()), float(next())];
            if (id === 0) shown = true;
            return { view: id === 0 ? present().createView() : viewOf(tex[id], 64 + layer * 16 + mip), loadOp: load ? "load" : "clear", storeOp: "store", clearValue };
          });
          const d = next(), how = next();
          enc ??= dev.createCommandEncoder();
          pass = enc.beginRenderPass({ colorAttachments, ...(d === NONE ? {} : { depthStencilAttachment: how === 2 ? { view: viewOf(tex[d], 0), depthReadOnly: true } : { view: viewOf(tex[d], 0), depthClearValue: 0, depthLoadOp: how ? "load" : "clear", depthStoreOp: "store" } }) });
          p = null; dirty = true;
          break;
        }
        case 9: { const x = next(), y = next(), w = next(), h = next(); pass.setViewport(x, y, w, h, 0, 1); pass.setScissorRect(x, y, w, h); break; }
        case 10: { p = pipe[next()]; if (!p?.p) throw Error("pipeline is not ready at " + i); pass.setPipeline(p.p); dirty = true; break; }
        case 11: { const slot = next(), id = next(); pass.setVertexBuffer(slot, buf[id], next()); break; }
        case 12: pass.setIndexBuffer(buf[next()], "uint32"); break;
        case 13: { ready(); const n = next(), m = next(), first = next(), base = next(); pass.drawIndexed(n, m, first, base, next()); break; }
        case 14: { ready(); const n = next(), m = next(), first = next(); pass.draw(n, m, first, next()); break; }
        case 15: pass.end(); pass = null; p = null; break;
        case 16: if (pass) throw Error("a pass is already open"); enc ??= dev.createCommandEncoder(); pass = enc.beginComputePass(); p = null; dirty = true; break;
        case 17: { ready(); const x = next(), y = next(); pass.dispatchWorkgroups(x, y, next()); break; }
        case 18: { const g = next(), b = next(), id = next(); slots.set(g * 1000 + b, { id, offset: next(), view: 0 }); dirty = true; break; }
        case 19: { const g = next(), b = next(), id = next(); slots.set(g * 1000 + b, { id, view: next(), offset: 0 }); dirty = true; break; }
        case 20: { const g = next(), b = next(); slots.set(g * 1000 + b, { id: next(), view: 0, offset: 0 }); dirty = true; break; }
        case 21: host.size(next(), next()); break;
        case 22: host.rumble(next(), next(), next()); break;
        case 23: host.title(text()); break;
        case 24: { const from = next(), to = next(), w = next(), h = next(); if (pass) throw Error("copy inside a pass"); enc ??= dev.createCommandEncoder(); enc.copyTextureToTexture({ texture: tex[from].t }, { texture: tex[to].t }, [w, h]); break; }
        default: throw Error(`unknown command ${op} at ${i}`);
      }
    }
    if (pass) throw Error("a pass was left open");
    if (enc) dev.queue.submit([enc.finish()]);
    for (const d of dead.splice(0)) d.destroy();
    return shown;
  }
  return { play, get waiting() { return waiting; } };
}

/** A second copy of the module that only sounds, a block of up to 128 at a time. */
function makeVoice(o, rate) {
  const x = new WebAssembly.Instance(new WebAssembly.Module(o.wasm), {}).exports, take = n => x.__slime_bump_alloc(n, 16) >>> 0;
  const lend = n => { const at = take(n * 4), ref = take(8); new Uint32Array(x.memory.buffer, ref, 2).set([at, n]); return { at, ref, n }; };
  const state = take(x.stage_need(6) * 4), voice = lend(o.voice), sound = lend(256);
  x.stage_voice_start(state, rate);
  return {
    hear(data) { new Float32Array(x.memory.buffer, voice.at, o.voice).set(data); },
    fill(out, from, n) {
      x.stage_voice(state, voice.at, voice.n, sound.ref, n);
      for (let c = 0; c < out.length; c++) out[c].set(new Float32Array(x.memory.buffer, sound.at + Math.min(c, 1) * n * 4, n), from);
    },
  };
}
/** The synthesiser in its own thread, fed one block of numbers per frame. */
function worklet(makeVoice) {
  registerProcessor("slime-voice", class extends AudioWorkletProcessor {
    constructor({ processorOptions: o }) { super(); this.v = makeVoice(o, sampleRate); this.port.onmessage = e => this.v.hear(e.data); }
    process(_, [out]) { this.v.fill(out, 0, out[0].length); return true; }
  });
}
/** The same on the page's own thread, where a policy forbids modules made on the spot. */
function plainNode(audio, o) {
  const v = makeVoice(o, audio.sampleRate), node = audio.createScriptProcessor(2048, 0, 2);
  node.onaudioprocess = ({ outputBuffer: b }) => { const out = [b.getChannelData(0), b.getChannelData(1)]; for (let k = 0; k < b.length; k += 128) v.fill(out, k, 128); };
  return { connect: to => node.connect(to), port: { postMessage: v.hear } };
}

/**
 * A first picture made of lines the program worked out, shown while shaders
 * compile. Each line is ten numbers and its points: how many, red, green, blue,
 * opacity, half width, glow, start and length in seconds, and the seconds a
 * light needs to run round it.
 */
function curtain(v, w, h) {
  const make = (tag, set) => { const e = document.createElementNS("http://www.w3.org/2000/svg", tag); for (const k in set) e.setAttribute(k, set[k]); return e; };
  const svg = make("svg", { viewBox: `0 0 ${w} ${h}`, role: "img", "aria-label": "Loading", fill: "none", "stroke-linecap": "round", "stroke-linejoin": "round" });
  Object.assign(svg.style, { position: "absolute", inset: "0", width: "100%", height: "100%", pointerEvents: "none" });
  const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
  for (let i = 0; i + 10 <= v.length;) {
    const [n, r, g, b, a, half, glow, start, takes, run] = v.subarray(i, i += 10), d = [];
    for (let k = 0; k < n; k++, i += 2) d.push(v[i].toFixed(1) + " " + v[i + 1].toFixed(1));
    const ink = `rgb(${[r, g, b].map(c => Math.round(c * 255))})`, line = "M" + d.join("L");
    const path = (width, opacity, more) => svg.appendChild(make("path", { d: line, pathLength: 1, stroke: ink, "stroke-width": width, "stroke-opacity": opacity, ...more }));
    const parts = glow > 0 ? [2, 1.6, 1.25, 0.95, 0.7, 0.48, 0.3, 0.16].map((q, k) => path(2 * half + glow * q, 0.018 + 0.011 * k)) : [];
    parts.push(path(2 * half, a));
    if (!calm) for (const p of parts) {
      p.setAttribute("stroke-dasharray", "1 2");
      p.animate([{ strokeDashoffset: 1.02 }, { strokeDashoffset: 0 }], { delay: start * 1000, duration: takes * 1000, easing: "cubic-bezier(.4,0,.6,1)", fill: "both" });
      p.animate([{ opacity: 0 }, { opacity: 1 }], { delay: start * 1000, duration: 50, fill: "both" });
    }
    if (run > 0 && !calm) for (const [width, opacity] of [[half * 5, 0.35], [half * 1.7, 1]]) {
      const p = path(width, opacity, { stroke: "#f4ffe4", "stroke-dasharray": "0.0005 0.33283" });
      p.animate([{ strokeDashoffset: 0 }, { strokeDashoffset: -1 }], { duration: run * 1000, iterations: Infinity });
      p.animate([{ opacity: 0 }, { opacity: 1 }], { delay: (start + takes) * 1000, duration: 300, fill: "both" });
    }
  }
  return svg;
}

/**
 * The fingers on the glass, and the mouse button. Browsers number fingers as
 * they like: iPhones use numbers so large that some come out negative. The
 * program gets small numbers of our own, always above zero.
 */
export function createFingers() {
  let all = [], count = 0;
  const find = id => all.find(f => f.id === id && !(f.phase & 2));
  const lift = f => { if (f) f.phase |= 2; };
  return {
    /** Phase 1: came down since the last picture; 2: went up; 3: both. */
    press(id, x, y) { lift(find(id)); count = count % 9999 + 1; all.push({ id, n: count, x, y, phase: 1 }); },
    move(id, x, y) { const f = find(id); if (f) { f.x = x; f.y = y; } },
    lift(id) { lift(find(id)); },
    /** The page says how many fingers are really down: older ones were missed. */
    keep(many) { const down = all.filter(f => !(f.phase & 2)); if (many < 2) down.slice(0, down.length - many).forEach(lift); },
    clear() { all = []; },
    /** Write number, place and phase of each into `out`, four values a finger. */
    take(out, at, most) {
      all.slice(0, most).forEach((f, k) => out.set([f.n, f.x, f.y, f.phase], at + 4 * k));
      all = all.filter(f => !(f.phase & 2)); all.forEach(f => { f.phase = 0; });
    },
  };
}

/** Run a Slime application in the page. `opts` holds wasm bytes, WGSL and the manifest. */
export async function runStage(page) {
  const first = {};
  try { return await start(page, first); } catch (e) { first.veil?.remove(); throw e; }
}
async function start({ wasm, wgsl, manifest, name, canvas, edge, tell }, first) {
  if (!navigator.gpu) throw Error("this browser has no WebGPU. Use a current Chrome or Edge, Safari 26 or Firefox 141 and newer");
  const { instance: { exports: x } } = await WebAssembly.instantiate(wasm, {});
  const take = n => x.__slime_bump_alloc(n, 16) >>> 0;
  const lend = n => { const at = take(n * 4), ref = take(8); new Uint32Array(x.memory.buffer, ref, 2).set([at, n]); return { at, ref, n }; };
  const [vert, index, dyn, land, cmd, voice] = [0, 1, 2, 3, 4, 5].map(k => lend(x.stage_need(k)));
  const inp = lend(INPUT), save = lend(1024), state = take(x.stage_need(7) * 4), src = [vert, index, dyn, land], SAVE = "slime-stage." + name;
  x.stage_start(state, (Date.now() ^ (Math.random() * 1e9)) >>> 0);
  try { new Uint8Array(x.memory.buffer, save.at, 4096).set(Uint8Array.from(atob(localStorage.getItem(SAVE) || ""), c => c.charCodeAt(0)).subarray(0, 4096)); } catch {}
  x.stage_load(state, save.at, save.n);
  if (x.stage_splash) {
    const lines = lend(SPLASH), n = x.stage_splash(state, innerWidth, innerHeight, lines.ref);
    first.veil = curtain(new Float32Array(x.memory.buffer, lines.at, n), innerWidth, innerHeight);
    canvas.after(first.veil);
    tell("");
    await new Promise(r => requestAnimationFrame(() => setTimeout(r)));
  }
  const say = t => { if (t) first.veil?.remove(); tell(t); };

  const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
  if (!adapter) throw Error("WebGPU found no graphics chip it can use");
  const dev = await adapter.requestDevice();
  const ctx = canvas.getContext("webgpu"), format = navigator.gpu.getPreferredCanvasFormat();
  ctx.configure({ device: dev, format, alphaMode: "opaque" });
  let over = false, told = 0;
  dev.addEventListener("uncapturederror", e => { if (told++ < 4) console.error(e.error.message); });
  dev.lost.then(i => { over = true; say("The graphics device was lost: " + (i.message || i.reason)); });
  const module = dev.createShaderModule({ code: wgsl });
  const bad = (await module.getCompilationInfo()).messages.filter(m => m.type === "error");
  if (bad.length) throw Error(bad.map(m => `shader line ${m.lineNum}: ${m.message}`).join("\n"));

  const player = createPlayer(dev, module, manifest, format, () => ctx.getCurrentTexture());

  // ---- input
  const down = new Uint8Array(KEYS.length), hit = new Uint8Array(KEYS.length), fingers = createFingers();
  let touch = matchMedia("(pointer: coarse)").matches ? 1 : 0, wheel = 0, away = 0, mx = -1, my = -1, moved = 0;
  addEventListener("keydown", e => {
    if (e.metaKey || e.altKey || (e.ctrlKey && e.code !== "ControlLeft")) return;
    const k = KEYS.indexOf(e.code); if (k < 0) return;
    e.preventDefault(); wake(); touch = 0;
    if (e.code === "KeyF" && !e.repeat) { if (document.fullscreenElement) document.exitFullscreen(); else document.documentElement.requestFullscreen?.().catch(() => {}); }
    down[k] = 1; if (!e.repeat) hit[k] = 1;
  });
  addEventListener("keyup", e => { const k = KEYS.indexOf(e.code); if (k >= 0) down[k] = 0; });
  addEventListener("pointerdown", e => { e.preventDefault(); focus(); wake(); touch = e.pointerType === "mouse" ? 0 : 1; if (e.button === 0) fingers.press(e.pointerId, mx = e.clientX, my = e.clientY); });
  addEventListener("pointermove", e => { mx = e.clientX; my = e.clientY; moved = 1; fingers.move(e.pointerId, mx, my); });
  for (const t of ["pointerup", "pointercancel"]) addEventListener(t, e => { wake(); fingers.lift(e.pointerId); });
  addEventListener("wheel", e => { wheel += Math.sign(e.deltaY); }, { passive: true });
  for (const t of ["contextmenu", "selectstart", "dragstart", "gesturestart"]) addEventListener(t, e => e.preventDefault());
  for (const t of ["touchstart", "touchmove", "touchend", "touchcancel"]) document.addEventListener(t, e => { if (e.cancelable) e.preventDefault(); if (t !== "touchmove") fingers.keep(e.touches.length); }, { passive: false });
  const leave = () => { down.fill(0); fingers.clear(); away = 1; };
  addEventListener("blur", leave);
  document.addEventListener("visibilitychange", () => { if (document.hidden) { leave(); audio?.suspend(); } else audio?.resume(); });
  // A frame's policy may forbid gamepads, which throws.
  const pad = () => { try { for (const g of navigator.getGamepads?.() ?? []) if (g?.connected && g.mapping === "standard") return g; } catch {} };

  // ---- sound
  let audio, node;
  async function wake() {
    try {
      const Audio = window.AudioContext || window.webkitAudioContext;
      if (!Audio) return;
      if (audio) { if (audio.state !== "running") audio.resume(); return; }
      audio = new Audio({ latencyHint: "interactive" });
      const o = { wasm, voice: voice.n };
      try {
        const url = URL.createObjectURL(new Blob([`(${worklet})(${makeVoice})`], { type: "text/javascript" }));
        try { await audio.audioWorklet.addModule(url); } finally { URL.revokeObjectURL(url); }
        node = new AudioWorkletNode(audio, "slime-voice", { numberOfInputs: 0, outputChannelCount: [2], processorOptions: o });
      } catch { node = plainNode(audio, o); }
      node.connect(audio.destination);
    } catch (e) { console.warn("no sound: " + e.message); }
  }

  // ---- one frame
  const host = {
    size(w, h) { canvas.width = w; canvas.height = h; },
    title(t) { document.title = t; },
    rumble(strong, weak, duration) {
      pad()?.vibrationActuator?.playEffect?.("dual-rumble", { duration, strongMagnitude: strong / 100, weakMagnitude: weak / 100 }).catch(() => {});
      // A phone only knows on and off: the harder, the longer.
      if (touch) navigator.vibrate?.(Math.round(Math.min(80, duration * strong / 100)));
    },
  };
  /** The program's own pictures have begun. */
  const lift = () => { tell(""); const v = first.veil; if (!v) return; first.veil = null; v.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 260, fill: "forwards" }).finished.then(() => v.remove(), () => v.remove()); };
  let last = 0, cpu = 0, gpu = 0, flight = 0;
  function draw(now) {
    const t0 = performance.now(), ram = x.memory.buffer, input = new Float32Array(ram, inp.at, INPUT), list = new Uint32Array(ram, cmd.at, cmd.n), css = getComputedStyle(edge), g = pad();
    input.fill(0);
    input.set([Math.min(0.25, (now - last) / 1000), document.body.clientWidth, document.body.clientHeight, devicePixelRatio || 1,
      parseFloat(css.paddingLeft), parseFloat(css.paddingTop), parseFloat(css.paddingRight), parseFloat(css.paddingBottom),
      touch, player.waiting, flight, gpu, cpu, away, wheel, mx, my, moved, g ? 1 : 0]);
    if (g) { input.set(g.axes.slice(0, 4), 20); g.buttons.slice(0, 17).forEach((b, k) => { input[24 + k] = b.value; }); }
    fingers.take(input, 48, TOUCHES);
    input.set(down, 96); input.set(hit, 160);
    hit.fill(0); last = now; away = wheel = moved = 0; list[0] = 0;
    x.stage_frame(state, inp.at, inp.n, vert.at, index.ref, dyn.ref, land.ref, cmd.ref, voice.ref);
    if (player.play(list, ram, src, host)) { flight++; dev.queue.onSubmittedWorkDone().then(() => { flight--; gpu = performance.now() - t0; }); lift(); }
    node?.port.postMessage(new Float32Array(ram, voice.at, voice.n).slice());
    const m = x.stage_save(state, save.ref);
    if (m) try { localStorage.setItem(SAVE, btoa(String.fromCharCode(...new Uint8Array(ram, save.at, m * 4)))); } catch {}
    cpu = performance.now() - t0;
  }
  const stage = { x, state, inp, voice, dev, get over() { return over; } };
  const loop = now => {
    if (over) return;
    try { draw(now); } catch (e) { over = true; const at = x.__slime_trap_code?.value, code = at && new Uint32Array(x.memory.buffer, at, 1)[0]; say(`${name} stopped: ${e.message}${code ? ` (trap ${code})` : ""}`); console.error(e); return; }
    requestAnimationFrame(loop);
  };
  requestAnimationFrame(t => { last = t; loop(t); });
  return stage;
}
