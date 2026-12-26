import { width, height, count, ticks, frames, size, idle, steer, seed, sample, mass, cpu } from "./model.mjs";
import { gpu } from "./gpu.mjs";
import { painter } from "./paint.mjs";

const ui = id => document.getElementById(id);
const canvas = document.querySelector("canvas");
const paint = painter(canvas);
const notice = text => { ui("notice").textContent = text; };
function failure(error) {
  ui("failure").hidden = false;
  ui("failure").textContent = String(error.message ?? error);
}

function digest(cells) {
  let hash = 2166136261;
  for (const word of new Uint32Array(cells.buffer, cells.byteOffset, cells.length)) {
    hash = Math.imul(hash ^ word, 16777619);
  }
  return (hash >>> 0).toString(16).padStart(8,"0");
}

async function start(bytes, code, display, download) {
  const wasm = await cpu(bytes);
  const cells = wasm.cells;
  const baseline = mass(cells);
  let compute = wasm, webgpu = null;
  let running = !matchMedia("(prefers-reduced-motion: reduce)").matches;
  let frame = 0, single = false;
  let state = "live", cursor = 0;
  let clip = { frame:0, tape:sample(), length:frames };
  const timings = new Float64Array(frames);
  const intervals = new Float64Array(frames);
  const stages = Array.from({length:4}, () => new Float64Array(frames));
  let lastStart = 0;
  let samples = 0, peak = 0, drift = 0;
  const paddle = idle.slice();
  const commands = [];
  const backend = () => compute === wasm ? "cpu" : "gpu";
  const unavailable = () => !navigator.gpu || ui("gpu").dataset.failed === "true";
  function controls() {
    ui("play").querySelector("span").textContent = running ? "Pause" : "Play";
    ui("symbol").setAttribute("d", running ? "M6 4V16M14 4V16" : "M5 3L16 10L5 17Z");
    ui("record").querySelector("span").textContent = state === "record" ? "Stop" : "Record";
    ui("replay").querySelector("span").textContent = state === "replay" ? "Exit" : "Replay";
    ui("replay").disabled = state === "record";
    ui("record").disabled = state === "replay";
    ui("surface").hidden = compute === wasm;
    ui("cpu").disabled = state !== "live";
    ui("gpu").disabled = state !== "live" || unavailable();
    ui("cpu").ariaPressed = String(compute === wasm);
    ui("gpu").ariaPressed = String(compute !== wasm);
    ui("engine").textContent = compute !== wasm ? "WebGPU · 4 lattice steps" :
      unavailable() ? "Wasm · WebGPU unavailable" : "Wasm · 4 lattice steps";
    const mib = (wasm.pages*65536 + (webgpu?.bytes ?? 0))/1048576;
    ui("memory").textContent = mib.toFixed(2) + " MiB Wasm + GPU buffers";
    if (!running) ui("work").textContent = "Paused · 4 ticks per step";
  }
  function draw(total = mass(cells)) {
    drift = (total/baseline-1)*1e6;
    if (!Number.isFinite(drift)) throw Error("Non-finite fluid state");
    peak = Math.max(peak, Math.abs(drift));
    if (compute === wasm) paint.draw(cells);
    ui("tick").textContent = (frame*ticks).toLocaleString("en-US");
    ui("drift").textContent = Math.abs(drift) < 0.0005 ? "0.000" : drift.toFixed(3);
  }
  function restore(snapshot, at) {
    if (snapshot) cells.set(snapshot);
    else seed(cells);
    if (compute !== wasm) compute.upload();
    frame = at;
    peak = samples = cursor = 0;
    ui("progress").value = 0;
    paddle.set(idle);
    ui("cursor").hidden = true;
    draw();
  }
  async function recover(error) {
    ui("engine").textContent = "Restoring field on CPU…";
    await webgpu.recover(wasm);
    webgpu = null;
    compute = wasm;
    samples = 0;
    ui("gpu").dataset.failed = "true";
    failure(Error("Replayed on CPU after WebGPU failed. " + error.message));
    controls();
  }
  async function sync() {
    if (compute !== wasm) {
      try { await compute.download(); }
      catch (error) { await recover(error); draw(); }
    }
  }
  async function finish() {
    running = false;
    if (clip.backend === backend() || state === "record") await sync();
    const words = new Uint32Array(cells.buffer, cells.byteOffset, cells.length);
    if (state === "record") {
      clip.final = words.slice();
      notice("Saved " + clip.length + " frames. Replay to check the result.");
    } else if (clip.backend === backend() && !clip.final.every((value,i) => words[i] === value)) {
      failure(Error("Replay differs from the recorded field."));
    } else {
      notice((clip.backend === backend() ? "Exact replay" : "Replay complete") + " · " + clip.length + " frames");
    }
    state = "live";
    ui("cursor").hidden = true;
    controls();
  }
  function command(id, callback) {
    ui(id).onclick = () => commands.push(() => { if (!ui(id).disabled) return callback(); });
  }
  command("play", () => { running = !running; });
  command("step", () => { running = false; single = true; });
  command("reset", async () => {
    if (state === "record") await finish();
    state = "live";
    restore(null, 0);
    notice("Initial field restored. Your clip is available to replay.");
  });
  command("record", async () => {
    if (state === "record") return finish();
    await sync();
    clip = {frame, backend:backend(), initial:cells.slice(), length:0, tape:new Float32Array(frames*4)};
    state = "record";
    running = true;
    cursor = 0;
    ui("progress").max = frames;
    notice("Recording up to 240 frames. Drag to stir.");
  });
  command("replay", () => {
    if (state === "replay") {
      state = "live";
      running = false;
      ui("cursor").hidden = true;
      return notice("Replay stopped.");
    }
    restore(clip.initial, clip.frame);
    state = "replay";
    running = true;
    ui("progress").max = clip.length;
    notice("Replaying " + clip.length + " frames.");
  });
  command("cpu", async () => {
    if (compute === wasm) return;
    await sync();
    compute = wasm;
    samples = 0;
    draw();
  });
  command("gpu", async () => {
    if (compute === webgpu) return;
    ui("engine").textContent = "Connecting to WebGPU…";
    ui("gpu").disabled = true;
    try {
      webgpu ??= await gpu(code, display, cells, ui("surface"), paint);
      if (!webgpu) throw Error("No WebGPU adapter. Continuing on CPU.");
      webgpu.upload();
      compute = webgpu;
      samples = 0;
    } catch (error) {
      ui("gpu").dataset.failed = "true";
      failure(error);
    }
  });
  for (const field of ["ink","spin","speed"]) {
    command(field, () => {
      for (const button of ["ink","spin","speed"]) ui(button).ariaPressed = String(button === field);
      paint.setMode(field);
      if (compute === wasm) paint.draw(cells);
      else compute.refresh();
    });
  }

  function showBrush(brush) {
    ui("cursor").hidden = brush[0] < 0;
    ui("cursor").style.left = (100*brush[0]/width) + "%";
    ui("cursor").style.top = (100*brush[1]/height) + "%";
  }
  let x = width/2, y = height/2;
  function move(px, py, initial = false) {
    if (state === "replay") return;
    px = Math.min(width-1, Math.max(0, px));
    py = Math.min(height-1, Math.max(0, py));
    steer(px, py, initial ? 0 : px-x, initial ? 0 : py-y, paddle);
    x = px; y = py;
    showBrush(paddle);
    if (!running) single = true;
  }
  function pointer(event) {
    if (!canvas.hasPointerCapture(event.pointerId)) return;
    const rect = canvas.getBoundingClientRect();
    move(width*(event.clientX-rect.left)/rect.width, height*(event.clientY-rect.top)/rect.height, event.type === "pointerdown");
  }
  canvas.onpointerdown = event => {
    if (!event.isPrimary) return;
    canvas.setPointerCapture(event.pointerId);
    pointer(event);
  };
  canvas.onpointermove = pointer;
  function release() { paddle.set(idle); ui("cursor").hidden = true; }
  canvas.onlostpointercapture = release;
  canvas.onblur = release;
  canvas.onkeydown = event => {
    const delta = {ArrowDown:[0,4], ArrowUp:[0,-4], ArrowLeft:[-4,0], ArrowRight:[4,0]}[event.key];
    if (!delta) return;
    event.preventDefault();
    move(x + delta[0], y + delta[1]);
  };
  canvas.onkeyup = release;

  async function animate() {
    if (commands.length) {
      await commands.shift()();
      controls();
    }
    if (running || single) {
      single = false;
      const start = performance.now();
      const brush = state === "replay" ? clip.tape.subarray(4*cursor, 4*cursor+4) : paddle;
      if (state === "record") clip.tape.set(brush, 4*cursor);
      if (state === "replay") showBrush(brush);
      let total;
      if (compute === wasm) wasm.advance(brush);
      else {
        try { total = await compute.advance(brush); }
        catch (error) { await recover(error); }
      }
      frame++;
      draw(total);
      const slot = samples % frames;
      timings[slot] = performance.now()-start;
      if (samples) intervals[(samples-1)%frames] = start-lastStart;
      lastStart = start;
      if (compute !== wasm) {
        for (let i = 0; i < stages.length; i++) stages[i][slot] = compute.stages[i];
      }
      samples++;
      if (running && samples%12 === 1) {
        const n = Math.min(samples, timings.length);
        const mean = timings.subarray(0,n).reduce((a,b) => a+b, 0)/n;
        ui("work").textContent = mean.toFixed(2) + " ms work · 4 ticks per frame";
      }
      if (state !== "live") {
        ui("progress").value = ++cursor;
        if (state === "record") clip.length = cursor;
        if (cursor === (state === "record" ? frames : clip.length)) await finish();
      }
    }
    requestAnimationFrame(loop);
  }
  function loop() { animate().catch(failure); }

  // A stable host boundary for offline captures, regressions and profiling.
  ui("payload").textContent = download + " kB gzip · complete file";
  draw();
  controls();
  const readyMs = performance.now();
  function percentiles(data, n = samples) {
    const sorted = data.slice(0, Math.min(Math.max(0,n),frames)).sort();
    const q = p => sorted[Math.ceil(p*sorted.length)-1] ?? null;
    return {p50:q(.5),p95:q(.95),p99:q(.99)};
  }
  window.undertow = {
    snapshot() {
      return new Promise((resolve,reject) => commands.push(async () => {
        try { await sync(); resolve(cells.slice()); }
        catch (error) { reject(error); }
      }));
    },
    report() {
      return {backend:backend(), frame, state, running, drift, peak, hash:webgpu?.dirty ? null : digest(cells), readyMs,
        wasmPages:wasm.pages, gpuBuffers:webgpu?.bytes ?? 0, recordBytes:clip.tape.byteLength + (clip.initial?.byteLength ?? 0) + (clip.final?.byteLength ?? 0),
        hostToGPU:compute === wasm ? 0 : 16, gpuToHost:compute === wasm ? 0 : compute.readBytes,
        fieldDownloadBytes:(webgpu?.downloads ?? 0)*size, recoveryBytes:webgpu?.recoveryBytes ?? 0,
        samples:Math.min(samples,frames), workMs:percentiles(timings), intervalMs:percentiles(intervals,samples-1),
        gpuHostMs:compute === wasm ? null : {
          write:percentiles(stages[0]), encodeAndSubmit:percentiles(stages[1]),
          waitAndMap:percentiles(stages[2]), readAndUnmap:percentiles(stages[3]),
        }};
    },
  };
  requestAnimationFrame(loop);
}
