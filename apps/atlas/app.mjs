import {generator,residency} from "./world.mjs";
import {renderer} from "./renderer.mjs";

const el = id => document.getElementById(id);
const clamp = (n,min,max) => Math.max(min,Math.min(n,max));

function failure(error) {
  el("loading").hidden = false;
  el("loading").role = "alert";
  el("loading").textContent = error.message;
}

function instruments(source) {
  const chart = document.createElement("canvas");
  chart.width = chart.height = 128;
  const image = new ImageData(source.chart,128,128);
  const ctx = el("map").getContext("2d");
  const unit = 284/384;
  return ({x,y,z,yaw},distance,tiles,changed) => {
    if (changed) chart.getContext("2d").putImageData(image,0,0);
    const left = Math.floor(x/80)*80+40-x-256;
    const top = Math.floor(z/80)*80+40-z-256;
    ctx.drawImage(chart,142+left*unit,142+top*unit,512*unit,512*unit);
    ctx.save();
    ctx.translate(142,142);
    ctx.fillStyle="#ffd681";
    ctx.strokeStyle="#102c3e";
    ctx.lineWidth=3;
    for (const t of tiles) if (t.light) {
      ctx.beginPath();
      ctx.arc((t.x-40-x)*unit,(t.z-40-z)*unit,8,0,2*Math.PI);
      ctx.stroke();
      ctx.fill();
    }
    ctx.font="bold 24px system-ui";
    ctx.textAlign="center";
    ctx.fillStyle="white";
    ctx.strokeText("N",0,-104);
    ctx.fillText("N",0,-104);
    ctx.rotate(yaw);
    ctx.beginPath();
    ctx.moveTo(0,-20);
    ctx.lineTo(12,13);
    ctx.lineTo(0,8);
    ctx.lineTo(-12,13);
    ctx.closePath();
    ctx.stroke();
    ctx.fill();
    ctx.restore();
    el("heading").textContent = String((Math.round(yaw*180/Math.PI)%360+360)%360).padStart(3,"0")+"°";
    el("altitude").textContent = Math.round(y)+" m";
    el("range").textContent = distance < 1000 ? Math.floor(distance)+" m" : (distance/1000).toFixed(1)+" km";
  };
}

function controls(camera,load,stats) {
  const keys = new Set();
  const pad = el("pad"), canvas = el("scene"), guide = el("guide");
  const play = el("symbol").getAttribute("d");
  let cruise = false, forward = 0, right = 0, lift = 0;
  function tour(active) {
    if (active === cruise) return;
    cruise = active;
    el("tour").ariaPressed = String(active);
    el("symbol").setAttribute("d",active?"M8 4V20M16 4V20":play);
    el("tour").querySelector("span").textContent = active?"Pause":"Cruise";
  }
  function release() {
    keys.clear();
    right = forward = lift = 0;
    el("knob").style.transform = "";
  }
  function reset(seed) {
    tour(false);
    release();
    load(seed);
    canvas.focus();
  }
  el("seedForm").onsubmit = e => {
    e.preventDefault();
    reset(Number(el("seed").value));
  };
  el("shuffle").onclick = () => reset(Math.floor(Math.random()*10000000));
  el("tour").onclick = () => { tour(!cruise); canvas.focus(); };
  el("home").onclick = () => reset();
  el("help").onclick = () => {
    release();
    el("stats").textContent = stats();
    guide.showModal();
  };
  el("close").onclick = () => guide.close();
  window.addEventListener("blur",release);
  window.addEventListener("keydown",e => {
    if (guide.open || e.target === el("seed") || e.ctrlKey || e.metaKey || e.altKey) return;
    const k = e.key.toLowerCase();
    if (e.code === "Space" && e.target.tagName !== "BUTTON") {
      e.preventDefault();
      if (!e.repeat) tour(!cruise);
    } else if (k === "h" && !e.repeat) reset();
    else if (/^([wasdeqijkl]|arrow(up|down|left|right)|shift)$/.test(k)) {
      e.preventDefault();
      if (k !== "shift") tour(false);
      keys.add(k);
    }
  });
  window.addEventListener("keyup",e => keys.delete(e.key.toLowerCase()));
  function drag(node,move,end) {
    let pos;
    node.onpointerdown = e => {
      if (pos || e.button !== 0) return;
      tour(false);
      node.setPointerCapture(e.pointerId);
      pos = e;
      move(e,0,0);
    };
    node.onpointermove = e => {
      if (pos?.pointerId !== e.pointerId) return;
      move(e,e.clientX-pos.clientX,e.clientY-pos.clientY);
      pos = e;
    };
    node.onlostpointercapture = e => {
      if (e.pointerId !== pos?.pointerId) return;
      pos = null;
      end?.();
    };
  }
  drag(canvas,(_,dx,dy) => {
    camera.yaw += dx*.004;
    camera.pitch -= dy*.004;
  });
  canvas.onwheel = e => {
    if (e.ctrlKey) return;
    e.preventDefault();
    tour(false);
    camera.y -= clamp(e.deltaY*(e.deltaMode ? .9 : .065),-12,12);
  };
  drag(pad,e => {
    const b = pad.getBoundingClientRect();
    const x = e.clientX-b.x-b.width/2, y = e.clientY-b.y-b.height/2;
    const d = Math.max(31,Math.hypot(x,y));
    right = x/d;
    forward = -y/d;
    el("knob").style.transform = "translate("+right*31+"px,"+(-forward*31)+"px)";
  },release);
  for (const [id,dir] of [["rise",1],["sink",-1]]) {
    drag(el(id),()=>lift=dir,()=>lift=0);
    el(id).onclick = e => {
      if (!e.detail) { tour(false); camera.y += 4*dir; }
    };
  }
  const down = (...names) => Number(names.some(name=>keys.has(name)));
  return () => ({
    cruise,boost:keys.has("shift"),forward:forward+down("w","arrowup")-down("s","arrowdown"),
    right:right+down("d","arrowright")-down("a","arrowleft"),
    lift:lift+down("e")-down("q"), turn:down("l")-down("j"), tilt:down("i")-down("k")
  });
}

function fly(camera,input,dt,floor,distance) {
  const {cruise,boost,right,lift,turn,tilt} = input;
  const forward = cruise ? 1 : input.forward;
  const step = (boost?78:cruise?32:24)*dt;
  const amount = step/Math.max(1,Math.hypot(forward,right));
  camera.yaw += dt*(cruise ? .13*Math.sin(distance*.012) : 1.55*turn);
  camera.pitch = clamp(camera.pitch+dt*tilt,-.95,.72);
  const sx = Math.sin(camera.yaw), sz = -Math.cos(camera.yaw);
  const x = clamp(camera.x+amount*(forward*sx-right*sz),-200000,200000);
  const z = clamp(camera.z+amount*(forward*sz+right*sx),-200000,200000);
  const traveled = Math.hypot(x-camera.x,z-camera.z);
  camera.x = x;
  camera.z = z;
  const low = floor(x,z);
  if (cruise) {
    const target = 22+Math.max(low,floor(x+sx*18,z+sz*18),floor(x+sx*40,z+sz*40));
    camera.y += (target-camera.y)*dt*1.8;
    camera.pitch += (-.19-camera.pitch)*dt*1.2;
  } else camera.y += step*lift*.7;
  camera.y = clamp(camera.y,low,145);
  return traveled;
}

async function start(bytes,shaders) {
  const source = await generator(bytes);
  const canvas = el("scene");
  const view = renderer(canvas,source,shaders);
  const gl = canvas.getContext("webgl2");
  let uploadMs = 0, maxUploadMs = 0, firstReadbackMs;
  const world = residency(source,tile => {
    const before = performance.now();
    view.upload(tile);
    uploadMs += performance.now()-before;
  });
  const gauges = instruments(source);
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const camera = {};
  let seed, distance, readyMs, generationMs, maxStreamMs = 0, frames = 0;
  const timing = new Float64Array(240), submit = new Float64Array(240);
  function report() {
    function percentiles(samples,n) {
      const sorted = samples.slice(0,Math.min(n,samples.length)).sort();
      const ms = p => sorted[Math.floor(sorted.length*p)];
      return {p50:ms(.5),p95:ms(.95),p99:ms(.99)};
    }
    return {...world.report(),camera:{...camera},distance,frames,readyMs,generationMs,maxStreamMs,
      maxUploadMs,firstReadbackMs,frameMs:percentiles(timing,frames-1),submitMs:percentiles(submit,frames),
      bufferBytes:view.bufferBytes,textureBytes:view.textureBytes};
  }
  function stats() {
    const r = report();
    return "Slime · "+r.resident+" patches · "+r.trees.toLocaleString()+" trees · "+
      r.triangles.toLocaleString()+" resident triangles · "+Math.round(readyMs)+" ms to first frame · "+
      (r.wasmPages*64)+" KiB Wasm · "+((r.bufferBytes+r.textureBytes)/1048576).toFixed(1)+" MiB WebGL resources";
  }
  function load(next = seed) {
    el("seed").value = next;
    if (next !== seed) {
      seed = next;
      source.material(seed);
      view.reload();
    }
    Object.assign(camera,{x:31,y:23,z:88,yaw:-.14,pitch:-.07});
    distance = 0;
  }
  function floor(x,z) {
    const nearLight = Math.hypot(x-Math.round(x/480)*480,z-Math.round(z/480)*480)<6;
    return nearLight ? 41 : Math.max(0,source.elevation(seed,x,z))+6;
  }
  const input = controls(camera,load,stats);
  const initial = performance.now();
  load(Number(el("seed").value));
  let last, previous, stopped = false;
  canvas.addEventListener("webglcontextlost",() => {
    stopped = true;
    failure(Error("Graphics context lost. Reload Atlas to resume."));
  });
  function frame(now) {
    try { render(now); }
    catch (error) { failure(error); }
  }
  function render(now) {
    if (stopped) return;
    const dt = last === undefined ? 0 : Math.min(.05,(now-last)/1000);
    if (!el("guide").open) distance += fly(camera,input(),dt,floor,distance);
    const before = performance.now();
    uploadMs = 0;
    const changed = world.update(seed,camera.x,camera.z);
    if (frames) maxUploadMs = Math.max(maxUploadMs,uploadMs);
    if (!frames) generationMs = performance.now()-initial;
    else if (changed) maxStreamMs = Math.max(maxStreamMs,performance.now()-before);
    const pose = [camera.x,camera.y,camera.z,camera.yaw,camera.pitch,innerWidth,innerHeight,devicePixelRatio];
    const moved = changed || pose.some((v,i)=>v!==previous[i]);
    if (moved) gauges(camera,distance,world.tiles,changed);
    if (moved || !reduced.matches) {
      const startDraw = performance.now();
      view.draw(camera,world.tiles,changed,reduced.matches?0:now*.001);
      submit[frames%submit.length] = performance.now()-startDraw;
      if (!frames) {
        const read = performance.now();
        gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,new Uint8Array(4));
        firstReadbackMs = performance.now()-read;
        view.check();
        readyMs = performance.now();
        el("loading").hidden = true;
        window.atlas = Object.freeze({report,check:view.check});
      } else timing[(frames-1)%timing.length] = now-last;
      frames++;
    }
    previous = pose;
    last = now;
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}
