// The page around Slimefall. It lends the game memory, hands it touches and
// keys, and puts its pictures and sound on the device. The game is the wasm.
const KEYS = {
  ArrowLeft: 1, KeyA: 1, ArrowRight: 2, KeyD: 2, ArrowUp: 4, KeyW: 4, ArrowDown: 8, KeyS: 8,
  Space: 16 | 1024, KeyR: 32, KeyF: 64, ShiftLeft: 128, ShiftRight: 128, KeyQ: 256, KeyE: 512,
  Enter: 1024, Escape: 2048 | 4096, KeyP: 4096,
};
const AWAY = 8192;
const SAVE = "slimefall.save.1";

async function run(bytes) {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const x = instance.exports;

  // Slime's own allocator owns the first pages and grows upward without
  // telling anyone, so leave it a megabyte before the buffers start.
  const sizes = Array.from({ length: 10 }, (_, i) => x.need(i));
  let top = x.memory.buffer.byteLength + (1 << 20);
  const total = sizes.reduce((a, n) => a + n * 4 + 64, 1 << 17);
  x.memory.grow(Math.ceil((total + (1 << 20)) / 65536));
  const ram = x.memory.buffer;
  const take = n => { const p = top; top += (n + 15) & ~15; return p; };
  // A buffer the game may write is passed as the address of its (start, length).
  const lend = n => {
    const at = take(n * 4), ref = take(8);
    new Uint32Array(ram, ref, 2).set([at, n]);
    return { at, ref, n };
  };
  const [hgt, col, goo, rom, px, zb, out, bl, hud, echo] = sizes.map(lend);
  const inp = lend(48), wave = lend(4096), save = lend(256);
  const input = new Float32Array(ram, inp.at, 48);
  const saved = new Uint32Array(ram, save.at, 256); // Slime gives each byte of a [u8] four
  const g = take(65536);

  x.start(g, (Date.now() ^ (Math.random() * 1e9)) >>> 0);
  x.tables(rom.ref);
  try { saved.set(Uint8Array.from(atob(localStorage.getItem(SAVE) || ""), c => c.charCodeAt(0)).subarray(0, 256)); } catch {}
  x.resume(g, save.at, 256);

  // ---- pictures
  const show = id => {
    const canvas = document.getElementById(id), ctx = canvas.getContext("2d");
    let w = 0, h = 0, img;
    return (at, nw, nh) => {
      if (nw !== w || nh !== h) {
        w = canvas.width = nw; h = canvas.height = nh;
        img = new ImageData(new Uint8ClampedArray(ram, at, w * h * 4), w, h);
      }
      ctx.putImageData(img, 0, 0);
    };
  };
  const scene = show("scene"), glass = show("glass");

  // ---- touches, mouse, keys
  const pointers = new Map();
  let touch = matchMedia("(pointer: coarse)").matches ? 1 : 0;
  let keys = 0, tapped = 0, buttons = 0, moved = 0, mx = 0, my = 0;
  const id = e => e.pointerId % 100000;
  addEventListener("pointerdown", e => {
    e.preventDefault();
    focus();
    wake();
    touch = e.pointerType === "mouse" ? 0 : 1;
    if (!touch) buttons = e.buttons;
    if (e.button === 0) pointers.set(id(e), { x: e.clientX, y: e.clientY, phase: 1 });
  });
  addEventListener("pointermove", e => {
    if (e.pointerType === "mouse") { mx = e.clientX; my = e.clientY; moved = 1; buttons = e.buttons; }
    const p = pointers.get(id(e));
    if (p) { p.x = e.clientX; p.y = e.clientY; }
  });
  for (const end of ["pointerup", "pointercancel"]) addEventListener(end, e => {
    wake();
    if (e.pointerType === "mouse") buttons = e.buttons;
    const p = pointers.get(id(e));
    if (p) p.phase |= 2;
  });
  for (const no of ["contextmenu", "selectstart", "dragstart", "gesturestart"]) addEventListener(no, e => e.preventDefault());
  for (const no of ["touchstart", "touchmove", "touchend"]) document.addEventListener(no, e => e.preventDefault(), { passive: false });
  addEventListener("keydown", e => {
    const k = KEYS[e.code];
    if (!k || e.metaKey || e.ctrlKey) return;
    e.preventDefault();
    wake();
    touch = 0;
    keys |= k; tapped |= k;
  });
  addEventListener("keyup", e => { keys &= ~(KEYS[e.code] || 0); });
  const leave = () => { keys = 0; buttons = 0; pointers.clear(); tapped |= AWAY; };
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
      s.buffer = b;
      s.connect(audio.destination);
      s.start(due);
      due += n / rate;
    }
  }

  // ---- one frame
  const edge = document.getElementById("edge");
  let last = 0, cost = 0;
  function frame(now) {
    try { draw(now); } catch (e) { return halt(e); }
    requestAnimationFrame(frame);
  }
  function draw(now) {
    const t0 = performance.now();
    const pad = getComputedStyle(edge);
    input.fill(0);
    input.set([Math.min(0.05, (now - last) / 1000), document.body.clientWidth, document.body.clientHeight,
      parseFloat(pad.paddingLeft), parseFloat(pad.paddingTop), parseFloat(pad.paddingRight), parseFloat(pad.paddingBottom),
      keys | tapped, touch, mx, my, buttons, moved, cost, 0, devicePixelRatio || 1]);
    last = now; tapped = 0; moved = 0;
    let n = 0;
    for (const [key, p] of pointers) {
      if (n < 6) input.set([key, p.x, p.y, p.phase], 16 + 4 * n++);
      if (p.phase & 2) pointers.delete(key); else p.phase = 0;
    }
    input[14] = n;

    x.step(g, inp.at, 48, goo.ref, hgt.at, hgt.n);
    x.shape(g, hgt.ref, col.ref, goo.ref);
    x.paint(g, px.ref, zb.ref, hgt.at, hgt.n, col.at, col.n, goo.at, goo.n, rom.at, rom.n);
    x.develop(g, px.at, px.n, out.ref, bl.ref);
    x.glass(g, hud.ref, rom.at, rom.n, goo.at, goo.n);
    scene(out.at, x.scene_w(g), x.scene_h(g));
    glass(hud.at, x.glass_w(g), x.glass_h(g));
    pump();

    const m = x.save(g, save.ref);
    if (m) try { localStorage.setItem(SAVE, btoa(String.fromCharCode(...saved.subarray(0, m)))); } catch {}
    cost = performance.now() - t0;
  }
  requestAnimationFrame(t => { last = t; document.getElementById("wait").hidden = true; frame(t); });
}

function halt(e) {
  const p = document.getElementById("wait");
  p.hidden = false;
  p.textContent = "Slimefall stopped: " + e.message + ". Reload the page to start again; your progress is saved.";
}
