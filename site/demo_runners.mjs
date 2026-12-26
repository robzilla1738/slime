// Self-contained live canvas/control runners for the compiled Slime WASM showcase demos.

const TAU = Math.PI * 2;

export function mountDemoCanvas(demoId, container, wasmBytes, onStatus) {
  let raf = 0;
  let stopped = false;
  let paused = false;
  const pressed = new Set();
  const cleanupFns = [];

  container.replaceChildren();

  const stage = document.createElement("div");
  stage.className = "demo-stage";
  const canvas = document.createElement("canvas");
  canvas.className = "demo-canvas";
  canvas.setAttribute("aria-label", `${demoId} live WebAssembly canvas`);
  stage.append(canvas);

  const controls = document.createElement("div");
  controls.className = "demo-controls";
  const metrics = document.createElement("div");
  metrics.className = "demo-metrics mono";
  container.append(stage, controls, metrics);

  const ctx = canvas.getContext("2d");
  const resize = () => {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
    const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
  };
  const ro = new ResizeObserver(resize);
  ro.observe(canvas);
  cleanupFns.push(() => ro.disconnect());

  function addBtn(label, onClick, primary = false) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = primary ? "btn btn-primary" : "btn";
    b.textContent = label;
    if (onClick) b.addEventListener("click", onClick);
    controls.append(b);
    return b;
  }

  function addRange(label, min, max, value, type = "range") {
    const wrap = document.createElement("label");
    wrap.className = "demo-field";
    const cap = document.createElement("span");
    const input = document.createElement("input");
    Object.assign(input, { type, min, max, value });
    const sync = () => {
      cap.textContent = type === "range" ? `${label}: ${input.value}` : label;
    };
    sync();
    input.addEventListener("input", sync);
    wrap.append(cap, input);
    controls.append(wrap);
    return input;
  }

  function drawDot(x, y, r, color) {
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.arc(x, y, r, 0, TAU);
    ctx.fill();
  }

  function drawLine(points, color, width = 2) {
    if (points.length < 2) return;
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.beginPath();
    ctx.moveTo(points[0][0], points[0][1]);
    for (let i = 1; i < points.length; i++) ctx.lineTo(points[i][0], points[i][1]);
    ctx.stroke();
  }

  function accentPalette() {
    const isLight = document.documentElement.dataset.theme === "light";
    return isLight
      ? { bg: "#f4f6f5", grid: "#d9dfdd", a: "#4f7a0b", b: "#2d6a8e", c: "#8a5a00", ink: "#181d1c" }
      : { bg: "#0d1113", grid: "#222a2d", a: "#b8f35d", b: "#58c4dc", c: "#e6b450", ink: "#eef2f0" };
  }

  WebAssembly.instantiate(wasmBytes)
    .then(({ instance }) => {
      if (stopped) return;
      const e = instance.exports;
      onStatus(`${wasmBytes.byteLength.toLocaleString()} B WASM instantiated`);
      let runFrame = () => {};

      if (demoId === "physics") {
        const gravity = addRange("Gravity", 0, 250, 90);
        const base = e.memory.grow(1) * 65536;
        const n = 36;
        let bodies = new Float32Array(e.memory.buffer, base, n * 8);
        new Uint32Array(e.memory.buffer, base + 2048, 2).set([base, n]);
        let paths = [];
        let drag = -1;
        const reset = () => {
          bodies = new Float32Array(e.memory.buffer, base, n * 8);
          paths = Array.from({ length: n }, () => []);
          for (let i = 0; i < n; i++) {
            const a = (i * TAU) / n;
            const r = 155 + 70 * Math.sin(a * 3) + 20 * Math.sin(a * 6);
            bodies.set([r * Math.cos(a), r * Math.sin(a), -64 * Math.sin(a), 64 * Math.cos(a), 0, 0, 0.05, 5 + (i % 5)], i * 8);
          }
        };
        reset();
        const toggle = addBtn("Pause", () => {
          paused = !paused;
          toggle.textContent = paused ? "Resume" : "Pause";
        }, true);
        addBtn("Reset", () => {
          reset();
          paused = false;
          toggle.textContent = "Pause";
        });
        const onMove = (ev) => {
          const rect = canvas.getBoundingClientRect();
          const s = 640 / Math.min(rect.width, rect.height);
          const x = (ev.clientX - rect.left - rect.width / 2) * s;
          const y = (ev.clientY - rect.top - rect.height / 2) * s;
          if (ev.type === "pointerdown") {
            canvas.setPointerCapture(ev.pointerId);
            let best = Infinity;
            for (let k = 0; k < n * 8; k += 8) {
              const d = Math.hypot(bodies[k] - x, bodies[k + 1] - y);
              if (d < best) {
                best = d;
                drag = k;
              }
            }
          }
          if (drag >= 0) {
            bodies.set([Math.max(-305, Math.min(305, x)), Math.max(-305, Math.min(305, y)), 0, 0], drag);
          }
        };
        const onUp = () => { drag = -1; };
        canvas.addEventListener("pointerdown", onMove);
        canvas.addEventListener("pointermove", onMove);
        canvas.addEventListener("lostpointercapture", onUp);
        cleanupFns.push(() => {
          canvas.removeEventListener("pointerdown", onMove);
          canvas.removeEventListener("pointermove", onMove);
          canvas.removeEventListener("lostpointercapture", onUp);
        });
        runFrame = (dt) => {
          const p = accentPalette();
          if (!paused) {
            for (let j = 0; j < 3; j++) {
              e.widget_step(base + 2100, base + 2048, 0, 0, -315, -315, 315, 315, 0.98, +gravity.value, dt / 3);
            }
          }
          let speed = 0;
          const colors = [p.a, p.b, p.c];
          for (let i = 0; i < n; i++) {
            const off = i * 8;
            const x = bodies[off], y = bodies[off + 1], vx = bodies[off + 2], vy = bodies[off + 3], r = bodies[off + 7];
            speed += Math.hypot(vx, vy);
            if (!paused) {
              paths[i].push([x, y]);
              if (paths[i].length > 60) paths[i].shift();
            }
            ctx.globalAlpha = 0.35;
            drawLine(paths[i], colors[i % 3], 2.5);
            ctx.globalAlpha = 1;
            drawDot(x, y, r, colors[i % 3]);
          }
          metrics.textContent = `${n} SoA bodies · ${(speed / n).toFixed(1)} mean speed`;
        };
      } else if (demoId === "asteroids") {
        let ended = "";
        const reset = () => { e.slime_app_init(42); ended = ""; pressed.clear(); };
        reset();
        const holdBtn = (label, bit, primary = false) => {
          const b = addBtn(label, null, primary);
          const down = (ev) => { b.setPointerCapture(ev.pointerId); pressed.add(bit); };
          const up = () => pressed.delete(bit);
          b.addEventListener("pointerdown", down);
          b.addEventListener("lostpointercapture", up);
        };
        holdBtn("Left", 1);
        holdBtn("Right", 2);
        holdBtn("Thrust", 4);
        holdBtn("Fire", 8, true);
        const toggle = addBtn("Pause", () => {
          paused = !paused;
          toggle.textContent = paused ? "Resume" : "Pause";
        });
        addBtn("Reset", () => { reset(); paused = false; toggle.textContent = "Pause"; });
        const onKey = (ev) => {
          const bit = { ArrowLeft: 1, ArrowRight: 2, ArrowUp: 4, Space: 8 }[ev.code];
          if (!bit || ev.target.tagName === "TEXTAREA" || ev.target.tagName === "INPUT") return;
          if (ev.code === "Space" && ev.target.matches("button:focus-visible")) return;
          ev.preventDefault();
          if (ev.type === "keydown") pressed.add(bit);
          else pressed.delete(bit);
        };
        window.addEventListener("keydown", onKey);
        window.addEventListener("keyup", onKey);
        cleanupFns.push(() => {
          window.removeEventListener("keydown", onKey);
          window.removeEventListener("keyup", onKey);
        });
        runFrame = (dt) => {
          const p = accentPalette();
          if (!paused && !ended) e.slime_app_step([...pressed].reduce((a, b) => a | b, 0), dt);
          ctx.strokeStyle = p.grid;
          ctx.lineWidth = 2;
          ctx.strokeRect(-319, -319, 638, 638);
          const n = e.slime_app_render_count();
          const ptr = e.slime_app_render_ptr();
          const f = new Float32Array(e.memory.buffer, ptr, 8 * n);
          const u = new Uint32Array(e.memory.buffer, ptr, 8 * n);
          for (let i = 0; i < 8 * n; i += 8) {
            const x = f[i], y = f[i + 1], r = f[i + 2], kind = u[i + 3];
            if (kind === 0) {
              ctx.save();
              ctx.translate(x, y);
              ctx.rotate(e.slime_app_ship_angle());
              drawLine([[15, 0], [-11, -10], [-6, 0], [-11, 10], [15, 0]], p.a, 3);
              ctx.restore();
            } else if (kind === 1) {
              const pts = [];
              for (let k = 0; k <= 12; k++) {
                const a = (k * TAU) / 12;
                const d = r * (k % 2 ? 0.84 : 1.14);
                pts.push([x + d * Math.cos(a), y + d * Math.sin(a)]);
              }
              drawLine(pts, p.b, 2.5);
            } else {
              drawDot(x, y, Math.max(2.5, r), kind === 2 ? p.a : p.c);
            }
          }
          if (!e.slime_app_lives()) ended = "Game over";
          else if (!e.slime_app_asteroid_count()) ended = "Field cleared";
          metrics.textContent = `Score ${e.slime_app_score()} · Lives ${e.slime_app_lives()} · Asteroids ${e.slime_app_asteroid_count()}${ended ? " · " + ended : ""}`;
        };
      } else if (demoId === "synth") {
        const freq = addRange("Frequency (Hz)", 125, 1250, 440);
        const drive = addRange("Drive (%)", 10, 400, 165);
        runFrame = () => {
          const p = accentPalette();
          const hz = +freq.value;
          const drv = +drive.value / 100;
          const raw = [];
          const shaped = [];
          for (let i = 0; i <= 400; i++) {
            const sample = 0.76 * Math.sin(TAU * (i / 400) * hz * 0.008);
            const x = (i - 200) * 1.45;
            raw.push([x, -180 * sample]);
            shaped.push([x, -180 * e.synth_soft_clip(sample, drv)]);
          }
          ctx.setLineDash([6, 6]);
          drawLine(raw, p.b, 2);
          ctx.setLineDash([]);
          drawLine(shaped, p.a, 3.5);
          metrics.textContent = `${hz.toFixed(0)} Hz · drive ${drv.toFixed(2)}x · soft-clip from synth.wasm`;
        };
      } else if (demoId === "order_policy") {
        const incoming = addRange("Incoming cents", -99999999, 99999999, 1275, "number");
        const saved = addRange("Saved cents", 0, 99999999, 1250, "number");
        const modeBtn = addBtn("New order", () => {
          saved.disabled = !saved.disabled;
          modeBtn.textContent = saved.disabled ? "Saved order" : "New order";
        });
        runFrame = () => {
          const p = accentPalette();
          if (!incoming.validity.valid || !saved.validity.valid) {
            metrics.textContent = "Enter valid whole cents.";
            return;
          }
          const args = [71n, BigInt(Math.trunc(incoming.valueAsNumber || 0)), saved.disabled ? 0 : 1, BigInt(saved.disabled ? 0 : Math.trunc(saved.valueAsNumber || 0))];
          const code = e.order_policy_decide_code(...args);
          const delta = e.order_policy_diff_cents(...args);
          const labels = ["", "Insert", "Unchanged", "Reject negative", "Review conflict"];
          const colors = [p.ink, p.b, p.a, "#d14343", p.c];
          ctx.textAlign = "center";
          ctx.fillStyle = colors[code] || p.ink;
          ctx.font = "700 38px system-ui, sans-serif";
          ctx.fillText(labels[code] || `Code ${code}`, 0, -10);
          ctx.font = "500 22px ui-monospace, monospace";
          ctx.fillStyle = p.ink;
          ctx.fillText(`Policy delta: ${delta} cents`, 0, 38);
          metrics.textContent = `Order #71 · decision code ${code} · ${wasmBytes.byteLength.toLocaleString()} B raw WASM`;
        };
      }

      let last = performance.now();
      const tick = (now) => {
        if (stopped) return;
        const dt = Math.min(0.04, Math.max(0.001, (now - last) / 1000));
        last = now;
        const p = accentPalette();
        const scale = Math.min(canvas.width, canvas.height) / 640;
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.fillStyle = p.bg;
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        ctx.setTransform(scale, 0, 0, scale, canvas.width / 2, canvas.height / 2);
        ctx.fillStyle = p.grid;
        for (let x = -480; x <= 480; x += 40) {
          for (let y = -320; y <= 320; y += 40) {
            ctx.fillRect(x - 1, y - 1, 2, 2);
          }
        }
        runFrame(dt);
        raf = requestAnimationFrame(tick);
      };
      resize();
      raf = requestAnimationFrame(tick);
    })
    .catch((err) => {
      if (!stopped) onStatus(`Demo failed: ${err.message}`);
    });

  return () => {
    stopped = true;
    cancelAnimationFrame(raf);
    for (const fn of cleanupFns) fn();
  };
}
