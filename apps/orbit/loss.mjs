// Installed only by the offline Chrome verifier. Observe real vertex buffers
// and destroy a real WebGPU device without adding test hooks to Orbit.
export function observeOrbit() {
  if (!navigator.gpu) return;
  const probe = window.orbitProbe = {draws:0,reads:0,devices:0,offline:false};
  probe.metrics = {};
  const request = GPU.prototype.requestAdapter;
  GPU.prototype.requestAdapter = function(...args) {
    return probe.offline ? Promise.resolve(null) : request.apply(this,args);
  };
  const create = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function(...args) {
    const device = await create.apply(this,args);
    const {vendor,architecture,isFallbackAdapter} = this.info;
    probe.adapter = {vendor,architecture,isFallbackAdapter};
    probe.device = device;
    probe.devices++;
    return device;
  };
  const compile = GPUDevice.prototype.createRenderPipelineAsync;
  GPUDevice.prototype.createRenderPipelineAsync = function(...args) {
    const result = compile.apply(this,args);
    if (probe.dropReplacement) {
      probe.dropReplacement = false;
      this.destroy();
    }
    return result;
  };
  const submit = GPUQueue.prototype.submit;
  GPUQueue.prototype.submit = function(...args) {
    const result = submit.apply(this,args);
    if (probe.dropReplay && this === probe.device.queue) {
      probe.dropReplay = false;
      probe.device.destroy();
    }
    return result;
  };
  const bind = GPURenderPassEncoder.prototype.setVertexBuffer;
  GPURenderPassEncoder.prototype.setVertexBuffer = function(slot,buffer,...args) {
    probe.buffer = buffer;
    probe.draws++;
    if (probe.started) { probe.metrics.replayMs = performance.now()-probe.started; probe.started = null; }
    if (probe.draws === probe.pauseAt) document.getElementById("pause").click();
    return bind.call(this,slot,buffer,...args);
  };
  const upload = WebGL2RenderingContext.prototype.bufferSubData;
  WebGL2RenderingContext.prototype.bufferSubData = function(target,offset,data,...args) {
    probe.metrics.cpuMs = performance.now()-probe.started;
    probe.cpu = data.slice();
    return upload.call(this,target,offset,data,...args);
  };
  const map = GPUBuffer.prototype.mapAsync;
  GPUBuffer.prototype.mapAsync = function(...args) {
    probe.reads++;
    const t = performance.now();
    const result = map.apply(this,args);
    if (probe.interrupt) {
      probe.interrupt = false;
      probe.device.destroy();
    }
    return result.then(()=>{ probe.metrics.mapMs = performance.now()-t; });
  };
  probe.snapshot = async function() {
    const {device,buffer} = probe;
    const staging = device.createBuffer({size:buffer.size,usage:GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ});
    const encoder = device.createCommandEncoder();
    encoder.copyBufferToBuffer(buffer,0,staging,0,buffer.size);
    device.queue.submit([encoder.finish()]);
    await map.call(staging,GPUMapMode.READ);
    const data = new Float32Array(staging.getMappedRange()).slice();
    staging.destroy();
    return data;
  };
  probe.delta = function(a,b) {
    if (a.length !== 400012 || b.length !== a.length) throw Error("Unexpected particle count");
    let error = 0;
    for (let i=0;i<a.length;i++) error = Math.max(error,Math.abs(a[i]-b[i]));
    if (!Number.isFinite(error)) throw Error("Non-finite state");
    return error;
  };
  probe.exact = function(a,b) {
    if (a.length !== 400012 || b.length !== a.length) throw Error("Unexpected particle count");
    for (let i=0;i<a.length;i++) {
      if (!Number.isFinite(a[i]) || !Object.is(a[i],b[i])) {
        throw Error(`Checkpoint lane ${i}: ${b[i]} vs ${a[i]}`);
      }
    }
    return a.length;
  };
  // For zero pointer force, the central field has potential
  // 0.16 * log(0.018 + r²). Shift its zero to the origin for the relative bound.
  probe.invariants = function(start,end) {
    if (start.length !== 400012 || end.length !== start.length) throw Error("Unexpected particle count");
    const energy = (x,y,vx,vy) => 0.5*(vx*vx+vy*vy) + 0.16*Math.log1p((x*x+y*y)/0.018);
    let energyDrift = 0, angularMomentumDrift = 0;
    for (let i=0;i<start.length;i+=4) {
      const x=start[i], y=start[i+1], vx=start[i+2], vy=start[i+3];
      const px=end[i], py=end[i+1], ux=end[i+2], uy=end[i+3];
      const e = energy(x,y,vx,vy), l = x*vy-y*vx;
      energyDrift = Math.max(energyDrift, Math.abs(energy(px,py,ux,uy)-e)/e);
      angularMomentumDrift = Math.max(angularMomentumDrift, Math.abs(px*uy-py*ux-l)/Math.abs(l));
    }
    if (!Number.isFinite(energyDrift) || !Number.isFinite(angularMomentumDrift)) {
      throw Error("Non-finite invariant drift");
    }
    return {particles:start.length/4,energyDrift,angularMomentumDrift};
  };
  // Independent scalar model for the no-input soak. Keep all intermediate
  // operations in binary32. The replacement CPU must reproduce its own
  // trajectory from the checkpoint, even if a GPU rounds differently.
  probe.verifyTrajectory = async function(start,actual,steps,tolerance=0) {
    const f = Math.fround;
    const dt = f(1/120), field = f(-0.32), softening = f(0.018);
    if (start.length !== 400012 || actual.length !== start.length) throw Error("Bad replay length");
    for (let i=0; i<start.length; i+=4) {
      let x=start[i], y=start[i+1], vx=start[i+2], vy=start[i+3];
      for (let j=0; j<steps; j++) {
        const r2 = f(f(x*x)+f(y*y));
        const g = f(field/f(softening+r2));
        vx = f(vx+f(f(x*g)*dt));
        vy = f(vy+f(f(y*g)*dt));
        x = f(x+f(vx*dt));
        y = f(y+f(vy*dt));
      }
      const expected = [x,y,vx,vy];
      for (let k=0;k<4;k++) {
        const got = actual[i+k], want = expected[k];
        const matches = tolerance ? Math.abs(got-want) <= tolerance : Object.is(got,want);
        if (!Number.isFinite(want) || !matches) {
          throw Error(`Trajectory lane ${i+k}: ${got} vs ${want}`);
        }
      }
      if (i%16384===0) await new Promise(requestAnimationFrame);
    }
    return start.length;
  };
  probe.lose = () => {
    probe.started = performance.now();
    probe.before = probe.draws;
    probe.device.destroy();
  };
}
