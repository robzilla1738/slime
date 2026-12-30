// The moving parts of the pages: the film, the frame in layers and the two
// Slime scenes. None of them listens to touches or the wheel, and none covers
// the page, so scrolling always belongs to the reader.
import { load, flow, metal, write, breath } from "./live.js";

const still = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
let kit;
/** The Slime module and its shaders, fetched once for each scene that uses them. */
const slime = async () => {
  kit ||= Promise.all([
    fetch("show/show.wasm").then(r => r.ok ? r.arrayBuffer() : Promise.reject(new Error("wasm"))),
    fetch("show/shaders.json").then(r => r.ok ? r.json() : Promise.reject(new Error("shaders"))),
  ]).catch(e => { kit = null; throw e; });
  return load(...await kit);
};

const MOST = 2.6e6; // pixels a scene may have, whatever the screen

/**
 * Runs a scene while its canvas is on the screen and stops it when it isn't.
 * `make(gl, kit)` returns { size(w, h, ratio), frame(dt), picture() }. It is made one screen
 * before it's needed, a little at a time, and shows itself when it's ready. If it can't start,
 * the canvas goes and the picture behind it stays. Returns how to end it.
 */
function run(canvas, sharp, make, failed) {
  let scene = null, gl, seen = false, gone = false, ready = false, busy = false, loop = 0, last = 0;
  const fail = () => { if (gone) return; end(); canvas.classList.remove("on"); failed?.(); };
  // A device that falls behind gets a softer picture before it gets a slow one. When that
  // doesn't help, something else sets the pace, such as low power mode, and it goes back.
  let scale = 1, late = [], was = 0, held = false;
  const pace = ms => {
    late.push(ms);
    if (held || late.length < 45) return;
    const now = middle(late); late = [];
    if (was && now > was * .9) { scale /= .8; held = true; fit(); }
    else if (now > 21 && scale > .55) { was = now; scale *= .8; fit(); }
    else was = 0;
  };
  const tick = now => {
    loop = requestAnimationFrame(tick);
    const ms = now - last;
    last = now;
    if (busy) return;
    if (ms < 200) pace(ms);
    scene.frame(Math.min(ms / 1000, 1 / 30));
  };
  const fit = async () => {
    if (!scene || busy || gone || !canvas.clientWidth) return;
    const cw = canvas.clientWidth, ch = canvas.clientHeight, ratio = Math.min(devicePixelRatio || 1, sharp, Math.sqrt(MOST / (cw * ch))) * scale;
    const w = Math.round(cw * ratio), h = Math.round(ch * ratio);
    if (canvas.width === w && canvas.height === h && ready) return;
    busy = true;
    try {
      await scene.size(w, h, ratio);
      if (gone) return;
      canvas.width = w; canvas.height = h;
      scene.picture();
      ready = true; canvas.classList.add("on");
    } catch { return fail(); } finally { busy = false; }
    turn();
    if (canvas.clientWidth !== cw || canvas.clientHeight !== ch) fit();
  };
  const turn = () => {
    const on = ready && seen && !document.hidden && !still();
    if (on && !loop) { last = performance.now(); late = []; loop = requestAnimationFrame(tick); }
    if (!on && loop) { cancelAnimationFrame(loop); loop = 0; }
  };
  const start = async () => {
    try {
      gl = canvas.getContext("webgl2", { alpha: true, antialias: false, powerPreference: "high-performance" });
      if (!gl) throw new Error("WebGL 2");
      const [module] = await Promise.all([slime(), document.fonts?.load("700 100px Geist").catch(() => {})]);
      if (gone) return;
      const made = await make(gl, module);
      if (gone) return;
      scene = made;
      await fit();
    } catch { fail(); }
  };
  const soon = new IntersectionObserver(all => { if (all.at(-1).isIntersecting) { soon.disconnect(); start(); } }, { rootMargin: "100% 0px" });
  const eye = new IntersectionObserver(all => { seen = all.at(-1).isIntersecting; turn(); });
  const shape = new ResizeObserver(fit);
  for (const o of [soon, eye, shape]) o.observe(canvas);
  canvas.addEventListener("webglcontextlost", fail);
  document.addEventListener("visibilitychange", turn);
  const end = () => {
    if (gone) return;
    gone = true; cancelAnimationFrame(loop); loop = 0;
    for (const o of [soon, eye, shape]) o.disconnect();
    document.removeEventListener("visibilitychange", turn);
    canvas.removeEventListener("webglcontextlost", fail);
    gl?.getExtension("WEBGL_lose_context")?.loseContext(); // phones allow only a few at once
  };
  return { end, draw: () => { if (ready && !busy && !loop) scene.picture(); } };
}
const middle = a => a.slice().sort((x, y) => x - y)[a.length >> 1];

const pages = document.createElement("canvas"), small = document.createElement("canvas");
/** A word as the map in flow.slime wants it: drawn in the picture's shape, then squeezed onto the map. */
const mapped = (text, place) => (w, h, aspect) => {
  write(pages, Math.round(h * 4 * aspect), h * 4, text, place(aspect));
  small.width = w; small.height = h;
  const c = small.getContext("2d", { willReadFrequently: true });
  c.drawImage(pages, 0, 0, w, h);
  const d = c.getImageData(0, 0, w, h).data;
  return Float32Array.from({ length: w * h }, (_, i) => d[i * 4] / 255);
};
/** Beside the words on a wide screen, above them on a tall one. */
const beside = aspect => aspect > 1.15 ? { room: Math.min(0.40, 0.62 / aspect), side: 0.72 } : { room: Math.min(0.62, 0.34 / aspect), lift: 0.31 };

/** Sparks that follow a letter. `tell(count, ms)` hears how long Slime takes, twice a second. */
export function sparks(canvas, { count = 100000, most = count, text = "S", place = beside, fixed = false, tell, failed } = {}) {
  let f, times = [], since = 0, slow = 0, n = count;
  const hand = { x: -9, y: -9, stir: 0, want: 0 };
  const move = e => {
    if (e.pointerType !== "mouse" || !f) return;
    const b = canvas.getBoundingClientRect();
    hand.x = (e.clientX - b.left) / b.height; hand.y = (e.clientY - b.top) / b.height;
    hand.want = e.clientY > b.top && e.clientY < b.bottom ? 1 : 0;
  };
  addEventListener("pointermove", move, { passive: true });
  const r = run(canvas, 2, async (gl, kit) => {
    f = await flow(gl, kit, most, mapped(text, place));
    f.count = n;
    let shape = 0;
    return {
      async size(w, h, ratio) {
        f.size(w, h, ratio);
        if (Math.abs(w / h - shape) < .01) return;
        shape = w / h;
        // A second and a half to find the letter, before anyone looks.
        for (let k = 0; k < 90; k++) { f.step(1 / 60); if (k % 2) await breath(); }
      },
      frame(dt) {
        hand.stir += (hand.want - hand.stir) * Math.min(1, dt * 5);
        Object.assign(f.hand, { x: hand.x, y: hand.y, stir: hand.stir });
        times.push(f.step(dt)); f.draw();
        since += dt;
        if (since < .5) return;
        const ms = middle(times);
        times = []; since = 0;
        // A device that can't keep up gets fewer sparks, and the page says so.
        slow = ms > 12 ? slow + 1 : 0;
        if (slow > 2 && !fixed && n > 25000) { n = f.count = n / 2; slow = 0; }
        tell?.(f.count, ms);
      },
      picture() { const ms = f.step(1 / 60); f.draw(); tell?.(f.count, ms); },
    };
  }, failed);
  return {
    set count(k) { n = k; times = []; since = 0; if (f) f.count = k; r.draw(); },
    end() { removeEventListener("pointermove", move); r.end(); },
  };
}

/** Liquid metal in the shape of a word. Returns its settings, which can be changed while it runs. */
export function chrome(canvas, text, { room = .88, lift = .5, failed } = {}) {
  let m, look = {};
  const r = run(canvas, 2, async (gl, kit) => {
    m = await metal(gl, kit);
    Object.assign(m.look, look); look = m.look;
    return {
      async size(w, h) {
        await m.put(wide => write(pages, wide, Math.round(wide * h / w), text, { room, lift }));
        m.size(w, h);
      },
      frame(dt) { m.step(dt); m.draw(); },
      picture() { m.draw(); },
    };
  }, failed);
  return { set(k, v) { look[k] = v; r.draw(); }, end: r.end };
}

/** The smaller file where the device can play it, which is every recent iPhone and Mac. */
export function source(video, name) {
  const small = video.canPlayType?.('video/mp4; codecs="hvc1.1.6.L93.B0"') === "probably";
  if (small) video.addEventListener("error", () => { video.src = name + ".mp4"; if (!still()) video.play()?.catch?.(() => {}); }, { once: true });
  video.src = name + (small ? "-hevc.mp4" : ".mp4");
}
export const formula = () => `film/${matchMedia("(max-aspect-ratio: 4/5)").matches ? "tall" : "wide"}`;

/** The film at the top: a list of its shots, each a button, and a way to stop it. */
export function film(root, cuts) {
  const video = root.querySelector("video"), name = formula(), halt = root.querySelector(".halt"), shots = [...root.querySelectorAll("[data-shot]")];
  video.poster = name + ".webp";
  source(video, name);
  let wanted = !still() && !navigator.connection?.saveData, seen = false;
  const play = () => { if (wanted && seen && !document.hidden) video.play()?.catch?.(show); else video.pause?.(); };
  const show = () => {
    const t = video.currentTime || 0, now = Math.max(0, cuts.findLastIndex(c => t >= c - .05)), next = cuts[now + 1] ?? video.duration ?? 1;
    shots.forEach((b, i) => {
      b.setAttribute("aria-current", i === now);
      b.style.setProperty("--done", i < now ? 1 : i > now ? 0 : Math.min(1, (t - cuts[now]) / (next - cuts[now] || 1)));
    });
    const on = !video.paused;
    halt.setAttribute("aria-label", on ? "Pause the film" : "Play the film");
    halt.classList.toggle("off", !on);
  };
  for (const e of ["timeupdate", "play", "pause", "seeked"]) video.addEventListener(e, show);
  halt.onclick = () => { wanted = video.paused; play(); };
  shots.forEach((b, i) => b.onclick = () => { video.currentTime = cuts[i] + .02; show(); });
  const eye = new IntersectionObserver(all => { seen = all.at(-1).isIntersecting; play(); });
  eye.observe(video);
  document.addEventListener("visibilitychange", play);
  show();
  return () => { eye.disconnect(); document.removeEventListener("visibilitychange", play); video.pause?.(); };
}
