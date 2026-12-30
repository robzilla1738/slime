// Everything that runs live on the site. The rules and the shaders are Slime
// (slime/show). This file lends them memory, hands their numbers to the
// graphics chip, and only works while the picture is on the screen.

const W = 288, H = 108; // the map in flow.slime

/** Hands the page back for a moment. Long work stops for one every few milliseconds, so scrolling never waits for it. */
export const breath = () => new Promise(r => setTimeout(r));

/** Loads the Slime module and its shaders. */
export async function load(wasm, shaders) {
  const x = (await WebAssembly.instantiate(wasm, {})).instance.exports;
  const lend = (n, size = 4) => {
    const at = x.__slime_bump_alloc(n * size, 16) >>> 0, ref = x.__slime_bump_alloc(8, 16) >>> 0;
    if (!at || !ref) throw new Error("out of memory");
    new Uint32Array(x.memory.buffer, ref, 2).set([at, n]);
    return { at, ref, n, get floats() { return new Float32Array(x.memory.buffer, at, n * size / 4); } };
  };
  return { x, lend, shaders };
}

async function link(gl, shaders, v, f) {
  const p = gl.createProgram(), aside = gl.getExtension("KHR_parallel_shader_compile");
  for (const [kind, name] of [[gl.VERTEX_SHADER, v], [gl.FRAGMENT_SHADER, f]]) {
    const s = gl.createShader(kind);
    gl.shaderSource(s, shaders[name].text);
    gl.compileShader(s);
    gl.attachShader(p, s);
  }
  gl.linkProgram(p);
  // Asking for the result any sooner would stop the page until the shader is ready.
  while (aside && !gl.isContextLost() && !gl.getProgramParameter(p, aside.COMPLETION_STATUS_KHR)) await new Promise(r => setTimeout(r, 12));
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p) || "The shader didn't start.");
  for (const name of [v, f]) for (const b of shaders[name].blocks) gl.uniformBlockBinding(p, gl.getUniformBlockIndex(p, b), 0);
  const block = gl.createBuffer();
  return { p, use(values) {
    gl.useProgram(p);
    gl.bindBuffer(gl.UNIFORM_BUFFER, block);
    gl.bufferData(gl.UNIFORM_BUFFER, values, gl.DYNAMIC_DRAW);
    gl.bindBufferBase(gl.UNIFORM_BUFFER, 0, block);
  } };
}

/** Sparks that follow the outline of a word. `word(w, h, aspect)` returns its picture, one number from 0 to 1 a place. */
export async function flow(gl, kit, count, word) {
  const { x, lend, shaders } = kit, most = count;
  const letters = lend(W * H), spare = lend(W * H), high = lend(W * H), gust = lend(W * H, 8);
  const at = lend(most, 8), speed = lend(most, 8);
  const paint = await link(gl, shaders, "spark", "ember"), shape = gl.createVertexArray(), bufs = [at, speed].map(() => gl.createBuffer());
  gl.bindVertexArray(shape);
  bufs.forEach((b, k) => {
    gl.bindBuffer(gl.ARRAY_BUFFER, b);
    gl.bufferData(gl.ARRAY_BUFFER, most * 8, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(k);
    gl.vertexAttribPointer(k, 2, gl.FLOAT, false, 8, 0);
    gl.vertexAttribDivisor(k, 1);
  });
  let aspect = 0, w = 0, h = 0, dpr = 1, t = 20, turn = 0, n = most;
  const few = k => { for (const l of [at, speed]) new Uint32Array(x.memory.buffer, l.ref, 2)[1] = k; };
  return {
    hand: { x: -9, y: -9, stir: 0 },
    get count() { return n; },
    set count(k) { n = Math.min(k, most); few(n); },
    size(nw, nh, ratio = 1) {
      w = nw; h = nh; dpr = ratio;
      if (Math.abs(nw / nh - aspect) < 0.01) return;
      aspect = nw / nh;
      letters.floats.set(word(W, H, aspect));
      x.soften(letters.ref, spare.ref, 4);
      few(most); x.scatter(at.ref, speed.ref, aspect); few(n);
    },
    /** One step of the simulation. Returns how many milliseconds it took. */
    step(dt) {
      const from = performance.now();
      t += dt; turn = (turn + 1) >>> 0;
      x.wind(letters.at, letters.n, high.ref, gust.ref, aspect, t, this.hand.x, this.hand.y, this.hand.stir);
      x.step(at.ref, speed.ref, gust.at, gust.n, aspect, dt, turn);
      return performance.now() - from;
    },
    draw(glow = 1) {
      [at, speed].forEach((l, k) => { gl.bindBuffer(gl.ARRAY_BUFFER, bufs[k]); gl.bufferSubData(gl.ARRAY_BUFFER, 0, l.floats.subarray(0, n * 2)); });
      gl.viewport(0, 0, w, h);
      gl.clearColor(0, 0, 0, 0); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.enable(gl.BLEND); gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_COLOR);
      // The same amount of light however many sparks share the picture.
      const crowd = Math.sqrt((w * h / dpr / dpr) / 700000 * 100000 / n);
      paint.use(new Float32Array([aspect, 0.5 * dpr / h, 0.42 * Math.min(crowd, 1.8) * glow, t, 0.05, 0.42, 0.30, 0, 0.72, 1.0, 0.84, 0]));
      gl.bindVertexArray(shape);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, n);
      gl.disable(gl.BLEND);
    },
  };
}

const INK = 190000, EDGE = 60, PLACES = 420000; // places the word covers on its page, the room around it, and the most a page may have

/**
 * Liquid metal poured into a word. `put(page)` asks for the word on a page of any width, in white on
 * black, and has metal.slime work out the shape of the metal. That happens once for each word.
 */
export async function metal(gl, kit) {
  const { x, lend, shaders } = kit, ink = lend(PLACES), high = lend(PLACES);
  const paint = await link(gl, shaders, "sheet", "metal"), bare = gl.createVertexArray(), tex = gl.createTexture();
  gl.useProgram(paint.p);
  gl.uniform1i(gl.getUniformLocation(paint.p, shaders.metal.textures[0]), 0);
  let w = 1, h = 1, t = 8, dense = 0, wide = 0;
  return {
    // each from 0 to 1, but bright
    look: { melt: 0.4, split: 0.5, bands: 0.2, bright: 1 }, tint: [0.93, 1.0, 0.97], ground: [0.020, 0.024, 0.024, 1], word: [0, 0, 1, 1],
    size(nw, nh) { w = nw; h = nh; },
    async put(page) {
      let d = read(page(dense || 400));
      if (!d) return;
      const place = () => { this.word = [(d.l - EDGE) / d.w, (d.a - EDGE) / d.h, (d.r - d.l + 2 * EDGE) / d.w, (d.b - d.a + 2 * EDGE) / d.h]; };
      // A new screen shape moves the word but leaves the metal as it was.
      if (dense && Math.abs(d.r - d.l - wide) < 3) return place();
      await breath();
      // However long the word and whatever the screen, its shape costs the same to work out.
      if (!dense) { d = read(page(Math.round(400 * Math.sqrt(INK / ((d.r - d.l) * (d.b - d.a)))))); await breath(); }
      const l = d.l - EDGE, a = d.a - EDGE, W = d.r - d.l + 2 * EDGE, H = d.b - d.a + 2 * EDGE;
      if (W * H > PLACES) throw new Error("The word is too big.");
      const letters = new Float32Array(W * H);
      let area = 0, rim = 0;
      for (let j = Math.max(0, -a); j < H && j + a < d.h; j++) for (let i = Math.max(0, -l); i < W && i + l < d.w; i++) {
        const v = letters[j * W + i] = d.data[((j + a) * d.w + i + l) * 4] / 255;
        area += v; if (v > .1 && v < .9) rim++;
      }
      await breath();
      // Liquid has no sharp corners, so they are rounded first, by as much as the stroke is wide.
      const word = await blur(letters, W, H, Math.max(2, Math.round(area / rim * .12))), near = await blur(letters, W, H, EDGE / 3 - 1), line = [];
      for (let i = 0; i < W * H; i++) { const s = Math.min(1, Math.max(0, (word[i] - .33) / .14)); word[i] = s * s * (3 - 2 * s); if (word[i] > .4 && word[i] < .6) line.push(i); }
      new Uint32Array(x.memory.buffer, high.ref, 2)[1] = W * H;
      ink.floats.set(word); high.floats.fill(0);
      for (const [gap, turns] of [[8, 48], [4, 28], [2, 18], [1, 13]]) {
        const each = 2 * gap * gap;
        for (let k = 0; k < turns; k += each) { await breath(); x.settle(ink.at, W * H, high.ref, W, H, gap, Math.min(each, turns - k)); }
        if (gap > 1) x.spread(high.ref, W, H, gap);
      }
      await breath();
      // The metal ends at the height it has along the word's own outline.
      const u = high.floats, end = line.map(i => u[i]).sort((a, b) => a - b)[line.length >> 1] || 1, out = new Float32Array(W * H * 4);
      // For each place: which way the metal slopes, how high it stands, and how near the word is.
      for (let k = 0; k < W * H; k++) {
        const side = k % W, i = k * 4;
        if (side && side < W - 1) out[i] = (u[k + 1] - u[k - 1]) / 2;
        if (k >= W && k < W * H - W) out[i + 1] = (u[k + W] - u[k - W]) / 2;
        out[i + 2] = u[k] - end; out[i + 3] = near[k];
      }
      await breath();
      place(); dense = d.w; wide = d.r - d.l;
      gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, W, H, 0, gl.RGBA, gl.FLOAT, out);
      for (const [k, v] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]) gl.texParameteri(gl.TEXTURE_2D, k, v);
    },
    step(dt) { t += dt; },
    draw() {
      const k = this.look;
      gl.viewport(0, 0, w, h);
      paint.use(new Float32Array([w, h, t, w / h, k.melt, k.split, k.bands, k.bright, ...this.word, ...this.tint, w / dense, ...this.ground]));
      gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.bindVertexArray(bare);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    },
  };
}

/** A word as large as fits, in white on black. */
export function write(canvas, w, h, words, { weight = 700, room = 0.9, lift = 0.5, side = 0.5 } = {}) {
  canvas.width = w; canvas.height = h;
  const c = canvas.getContext("2d", { willReadFrequently: true });
  c.fillStyle = "#000"; c.fillRect(0, 0, w, h);
  c.fillStyle = "#fff"; c.textAlign = "center"; c.textBaseline = "alphabetic";
  let size = 100;
  const face = () => { c.font = `${weight} ${size}px Geist, "Helvetica Neue", Arial, sans-serif`; };
  face();
  size = Math.min(size * w * room / c.measureText(words).width, h * 0.95);
  face();
  const m = c.measureText(words), up = m.actualBoundingBoxAscent || size * 0.71, down = m.actualBoundingBoxDescent || 0;
  c.fillText(words, w * side, h * lift + (up - down) / 2);
  return c;
}
/** A page's picture, and where the word is on it: left, right, top and bottom. */
function read(c) {
  const { width: w, height: h } = c.canvas, data = c.getImageData(0, 0, w, h).data;
  let l = w, r = -1, a = h, b = 0;
  for (let j = 0; j < h; j++) for (let i = 0; i < w; i++) if (data[(j * w + i) * 4]) { if (i < l) l = i; if (i > r) r = i; if (j < a) a = j; if (j > b) b = j; }
  return r < l ? null : { l, r, a, b, w, h, data };
}
/** Blurs a page of numbers, `w` across and `h` down, and returns the new page. */
async function blur(page, w, h, radius) {
  let a = page.slice(), b = new Float32Array(w * h);
  const run = (from, to, n, m, sn, sm) => { for (let j = 0; j < m; j++) { let s = 0; for (let i = -radius; i <= radius; i++) s += from[Math.min(Math.max(i, 0), n - 1) * sn + j * sm]; for (let i = 0; i < n; i++) { to[i * sn + j * sm] = s / (2 * radius + 1); s += from[Math.min(i + radius + 1, n - 1) * sn + j * sm] - from[Math.max(i - radius, 0) * sn + j * sm]; } } };
  for (let k = 0; k < 3; k++) { run(a, b, w, h, 1, w); await breath(); run(b, a, h, w, w, 1); await breath(); }
  return a;
}
