// The Slime build adds loadCompute and the two offline assets to this module.
const $ = id => document.getElementById(id);
let canvas = document.querySelector("canvas");
const count = 100003;
let current = new Float32Array(count * 4);
let next = new Float32Array(current.length);
const control = new Float32Array([0, 0, 0, 1/120]);
const input = control.slice();
const engines = {};
let active, resetPending = true, comparePending = false;
let paused = matchMedia("(prefers-reduced-motion: reduce)").matches;
const report = message => { $("status").textContent = message; };

function seed() {
  let n = 413;
  const rand = () => ((n = (Math.imul(1664525, n) + 1013904223) >>> 0) / 4294967296);
  for (let i = 0; i < current.length; i += 4) {
    const r = 0.01 + Math.pow(rand(), 1.18) * (0.86 + rand() * 0.17);
    const theta = Math.log(r + 0.19) * 4.5 + Math.floor(rand() * 3) * 2.094395
      + (rand() + rand() + rand() - 1.5) * (rand() < 0.26 ? 6 : 0.53);
    const speed = r * Math.sqrt(0.32 / (0.018 + r*r)) * (0.94 + 0.12 * rand());
    current[i] = r * Math.cos(theta);
    current[i+1] = r * Math.sin(theta);
    current[i+2] = -speed * Math.sin(theta);
    current[i+3] = speed * Math.cos(theta);
  }
}

const scale = () => Math.min(innerWidth * 0.49, innerHeight * 0.57);
const tilt = 0.74;
const angle = -0.37;
const c = Math.cos(angle), s = Math.sin(angle);
function point(x, y) {
  const dx = (x - innerWidth/2) / scale(), dy = (y - innerHeight/2) / scale();
  control.set([dx*c + dy*s, (dy*c - dx*s)/tilt, 0.45]);
}
// A canvas cannot change its context type between WebGPU and WebGL.
function replaceSurface() {
  const surface = canvas.cloneNode(false);
  canvas.replaceWith(surface);
  canvas = surface;
  control[2] = 0;
  listen();
}
function listen() {
  canvas.onpointerdown = e => { canvas.setPointerCapture(e.pointerId); point(e.clientX,e.clientY); };
  canvas.onpointermove = e => { if (canvas.hasPointerCapture(e.pointerId)) point(e.clientX,e.clientY); };
  canvas.onlostpointercapture = window.onblur = () => { control[2] = 0; };
}
listen();
const keys = {ArrowLeft:[-1,0], ArrowRight:[1,0], ArrowUp:[0,-1], ArrowDown:[0,1]};
window.onkeydown = e => {
  const dir = keys[e.key];
  if (Array.isArray(dir)) {
    e.preventDefault();
    point(innerWidth/2 + scale()*dir[0]*0.5, innerHeight/2 + scale()*dir[1]*0.5);
  }
};
window.onkeyup = e => { if (keys[e.key]) control[2] = 0; };

function renderer() {
  const gl = canvas.getContext("webgl2", {alpha:false, antialias:false});
  if (!gl) throw Error("Orbit requires WebGL 2 for display.");
  const program = gl.createProgram();
  function shader(type, source) {
    const sh = gl.createShader(type);
    gl.shaderSource(sh, source);
    gl.compileShader(sh);
    if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(sh));
    gl.attachShader(program, sh);
  }
  shader(gl.VERTEX_SHADER, `#version 300 es
    layout(location=0) in vec4 star;
    uniform vec3 view;
    uniform mat2 projection;
    out vec3 color;
    void main(){
      vec2 p = projection * star.xy;
      float z = sin(float(gl_VertexID)*91.137);
      p.y += z * 0.027 * cos(float(gl_VertexID)*0.023);
      gl_Position = vec4(p * view.xy, 0., 1.);
      float r = length(star.xy);
      float bright = step(0.994,z);
      gl_PointSize = max(1.5,(2.1 + 2.5*bright) * view.z);
      vec3 cold = mix(vec3(0.18,0.44,1.), vec3(0.26,0.96,0.86),smoothstep(.42,.95,r));
      color = mix(vec3(1.,.49,.19),cold,smoothstep(.12,.38,r)) * (.36 + .2*z + .44*bright);
    }`);
  shader(gl.FRAGMENT_SHADER, `#version 300 es
    precision highp float;
    in vec3 color;
    out vec4 pixel;
    void main(){
      vec2 d = gl_PointCoord * 2. - 1.;
      pixel = vec4(color * pow(max(0., 1. - dot(d,d)), 2.),1.);
    }`);
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program,gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
  gl.useProgram(program);
  gl.uniformMatrix2fv(gl.getUniformLocation(program,"projection"), false, [c,s,-s*tilt,c*tilt]);
  const view = gl.getUniformLocation(program,"view");
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE,gl.ONE);
  gl.clearColor(.02,.027,.067,1);
  gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER,current.byteLength,gl.DYNAMIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0,4,gl.FLOAT,false,16,0);
  return () => {
    const ratio = devicePixelRatio;
    const w = Math.round(innerWidth * ratio), h = Math.round(innerHeight * ratio);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w; canvas.height = h;
    }
    gl.viewport(0,0,w,h);
    gl.uniform3f(view,2*scale()/innerWidth,-2*scale()/innerHeight,ratio*Math.min(1,scale()/480));
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.bufferSubData(gl.ARRAY_BUFFER,0,current);
    gl.drawArrays(gl.POINTS,0,count);
  };
}

function choose(name) {
  active = name;
  for (const id of ["cpu","webgl2","gpu"]) $(id).setAttribute("aria-pressed",String(id===name));
  report(name === "gpu" ? "WebGPU · Slime kernel" : name === "webgl2" ? "WebGL2 · WebAssembly" : "CPU · WebAssembly");
  $("step").textContent = "—";
}
function pause() {
  $("pause").textContent = paused ? "Play" : "Pause";
  if (paused) $("fps").textContent = "Paused";
}
async function compare() {
  const reference = new Float32Array(current.length);
  await engines.cpu.runInto(reference, count, current, input);
  await engines.gpu.runInto(next, count, current, input);
  let error = 0;
  for (let i = 0; i < next.length; i++)
    error = Math.max(error,Math.abs(next[i]-reference[i]));
  const result = error <= 0.000002 ? "Match" : "Mismatch";
  report(result + " · 100,003 stars · max Δ " + error.toExponential(2));
}

async function cpuStep(forces) {
  await engines.cpu.runInto(next,count,current,forces);
  [current,next] = [next,current];
}

async function start() {
  const rawProfile = new URLSearchParams(location.search).get("profile");
  const normalizedProfile = rawProfile === "webgpu" ? "gpu" : rawProfile;
  if (normalizedProfile !== null && !["cpu","webgl2","gpu"].includes(normalizedProfile)) {
    throw Error("Unknown profile: " + rawProfile);
  }
  engines.cpu = await loadCompute("advance",{...assets,backend:"cpu"});
  // current is the last shared state. Only completed CPU steps or successful
  // downloads replace it. This bounded log covers the intervening GPU steps.
  const log = new Float32Array(4096 * input.length);
  let used = 0, uploaded = false, lost = false, retry = false, profileRequest = null;
  let gpu, draw, resized = false, recovering = false, logicalStep = 0;

  async function disconnectGpu() {
    if (used) {
      await gpu.download();
      used = 0;
    }
    const old = engines.gpu;
    engines.gpu = gpu = null;
    old?.destroy();
    if (!draw) {
      replaceSurface();
      draw = renderer();
    }
    $("compare").disabled = true;
    uploaded = false;
    resized = true;
  }

  async function connect() {
    const kernel = await loadCompute("advance",{...assets,backend:"auto"});
    if (kernel.backend === "cpu") {
      kernel.destroy();
      return kernel.fallbackReason;
    }
    if (draw) {
      replaceSurface();
      draw = null;
    }
    engines.gpu = kernel;
    kernel.device.lost.then(() => { if (engines.gpu === kernel) lost = true; });
    try {
      gpu = await resident(kernel);
    } catch (error) {
      await new Promise(requestAnimationFrame);
      if (!lost) throw error;
    }
    return null;
  }

  async function recover() {
    const requested = retry ? "gpu" : active;
    // A replacement that cannot present even one frame should not send
    // the app into an endless adapter acquisition loop.
    const failedReplacement = recovering;
    recovering = true;
    retry = comparePending = lost = uploaded = false;
    $("cpu").disabled = $("webgl2").disabled = $("gpu").disabled = $("compare").disabled = true;
    report("Restoring simulation…");
    engines.gpu?.destroy();
    engines.gpu = gpu = null;
    const reason = failedReplacement ? "Replacement device lost" : await connect();
    if (lost) return;
    if (gpu) {
      if (used) {
        await gpu.replay(log.subarray(0,used));
        uploaded = true;
      }
      choose(requested);
      $("compare").disabled = false;
      report(requested === "gpu" ? "WebGPU restored" : "CPU · WebGPU display restored");
    } else {
      if (!draw) {
        replaceSurface();
        draw = renderer();
      }
      choose("cpu");
      // Yield for input and paint every 32 controls without tying recovery
      // speed to the display refresh rate on browsers with task scheduling.
      const batch = 32 * input.length;
      for (let i=0;i<used;i+=batch) {
        const end = Math.min(i+batch,used);
        await engines.cpu.runStepsInto(next,count,(end-i)/input.length,current,log.subarray(i,end));
        [current,next] = [next,current];
        if (end%batch === 0) {
          report("Restoring on CPU · "+Math.round(end*100/used)+"%");
          if (globalThis.scheduler?.yield) await scheduler.yield();
          else await new Promise(requestAnimationFrame);
        }
      }
      used = 0;
      report("CPU · "+reason+" · Select GPU to retry");
    }
    $("cpu").disabled = $("webgl2").disabled = $("gpu").disabled = false;
    resized = true;
  }

  const webGpuAvailable = typeof navigator.gpu?.requestAdapter === "function";
  const reason = normalizedProfile === "webgl2" ? "WebGL2 profile selected" : await connect();
  if (normalizedProfile === "webgl2") {
    choose("webgl2");
    draw = renderer();
    $("gpu").disabled = !webGpuAvailable;
    $("compare").disabled = true;
    report("WebGL2 · WebAssembly");
  } else if (normalizedProfile === "cpu") {
    choose("cpu");
    if (!gpu && !lost) {
      draw = renderer();
      $("gpu").disabled = $("compare").disabled = true;
      report("CPU · " + reason);
    }
  } else {
    choose(gpu || lost ? "gpu" : "cpu");
    if (!gpu && !lost) {
      draw = renderer();
      $("gpu").disabled = $("compare").disabled = true;
      report("CPU · " + reason);
    }
  }
  const setProfile = name => {
    const target = name === "webgpu" ? "gpu" : name;
    if (!["cpu","webgl2","gpu"].includes(target)) throw Error("Unknown profile: " + name);
    profileRequest = target;
  };
  globalThis.orbitSetProfile = setProfile;
  $("cpu").onclick = () => choose("cpu");
  $("webgl2").onclick = () => { profileRequest = "webgl2"; };
  $("gpu").onclick = () => { if (gpu) choose("gpu"); else retry = true; };
  $("pause").onclick = () => { paused = !paused; pause(); };
  $("reset").onclick = () => { resetPending = true; };
  $("compare").onclick = () => { comparePending = true; };
  pause();
  let start = performance.now(), frames = 0, duration = 0;
  const ring = new Float64Array(512);
  let ringLen = 0, ringPos = 0, fallbackReason = reason ?? null, cpuDispatches = 0;
  globalThis.orbitTelemetry = () => {
    const sorted = Array.from(ring.subarray(0, ringLen)).sort((a,b) => a-b);
    const q = p => sorted.length ? sorted[Math.min(sorted.length-1, Math.ceil(p*sorted.length)-1)] : 0;
    const s = gpu?.stats ?? {dispatches:0,allocations:0,bytesUploaded:0,bytesReadBack:0,syncs:0,extraCopies:0};
    return {
      activeParticles: count, workgroupSize: 64, lastWorkgroupLanes: count % 64 || 64,
      profile: active === "gpu" ? "webgpu" : active,
      computeBackend: active === "gpu" ? "gpu" : "cpu",
      renderBackend: gpu ? "webgpu" : "webgl2",
      simClockDt: 1/120, logicalStep, assetBudgetGzip: 50000,
      backend: active, hasGpu: !!gpu, fallbackReason, paused,
      loggedSteps: used / input.length, cpuDispatches,
      dispatches: s.dispatches, allocations: s.allocations,
      bytesUploaded: s.bytesUploaded, bytesReadBack: s.bytesReadBack,
      syncs: s.syncs, extraCopies: s.extraCopies,
      frameSamples: ringLen, frameMs: {p50:q(.5),p95:q(.95),p99:q(.99)},
    };
  };
  window.onresize = () => { resized = true; };

  async function frame() {
    if (resetPending) {
      seed();
      uploaded = resetPending = false;
      used = 0;
      logicalStep = 0;
      resized = true;
    }
    if (profileRequest) {
      const target = profileRequest;
      profileRequest = null;
      if (target === "webgl2") {
        comparePending = retry = false;
        if (gpu) await disconnectGpu();
        choose("webgl2");
        $("gpu").disabled = !webGpuAvailable;
      } else if (target === "cpu") {
        choose("cpu");
      } else if (target === "gpu") {
        if (gpu) choose("gpu");
        else retry = true;
      }
    }
    if (lost || retry) await recover();
    if (lost) return;
    const redraw = resized;
    resized = false;
    input.set(control);
    const useGPU = active === "gpu", advance = !paused;
    const before = performance.now();
    if (used && (!useGPU || comparePending || (advance && used === log.length))) {
      await gpu.download();
      used = 0;
    }
    if (comparePending && gpu) { comparePending = false; await compare(); }
    else comparePending = false;
    if (advance || redraw) {
      if (advance && !useGPU) {
        await cpuStep(input);
        cpuDispatches++;
        logicalStep++;
        uploaded = false;
      }
      if (gpu) {
        if (advance && useGPU) {
          log.set(input,used);
          used += input.length;
          logicalStep++;
        }
        await gpu.draw(!uploaded,advance && useGPU);
        uploaded = true;
      } else draw();
      if (!lost) recovering = false;
      if (advance) {
        const dt = performance.now()-before;
        duration += dt;
        ring[ringPos] = dt;
        ringPos = (ringPos + 1) % ring.length;
        if (ringLen < ring.length) ringLen++;
        frames++;
      }
    }
    const now = performance.now();
    if (now-start >= 500) {
      if (!paused && frames) {
        $("step").textContent = (duration/frames).toFixed(2) + " ms";
        $("fps").textContent = Math.round(frames*1000/(now-start)) + " fps";
      }
      start = now; frames = 0; duration = 0;
    }
  }
  async function tick() {
    try { await frame(); }
    catch (error) {
      // mapAsync may reject just before the device's loss promise resolves.
      await new Promise(requestAnimationFrame);
      if (!lost) throw error;
    }
    requestAnimationFrame(() => tick().catch(failure));
  }
  await tick();
}
function failure(error) { report(error.message); console.error(error); }
start().catch(failure);
