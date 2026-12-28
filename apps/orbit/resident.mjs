async function resident(kernel) {
  const {device} = kernel;
  const context = canvas.getContext("webgpu");
  const format = navigator.gpu.getPreferredCanvasFormat();

  const module = device.createShaderModule({code:assets.display});
  const additive = {srcFactor:"one",dstFactor:"one"};
  const pipeline = await device.createRenderPipelineAsync({
    layout:"auto",
    vertex:{module,entryPoint:"star",buffers:[{
      arrayStride:16,stepMode:"instance",attributes:[{shaderLocation:0,offset:0,format:"float32x4"}]
    }]},
    fragment:{module,entryPoint:"pixel",targets:[{format,blend:{color:additive,alpha:{}}}]},
    primitive:{topology:"triangle-strip"},
  });
  context.configure({device,format});
  const U = GPUBufferUsage;
  const stats = {dispatches:0,allocations:0,bytesUploaded:0,bytesReadBack:0,syncs:0,extraCopies:0};
  const makeBuffer = desc => { stats.allocations++; return device.createBuffer(desc); };
  const writeBuf = (buf,data) => { stats.bytesUploaded += data.byteLength; device.queue.writeBuffer(buf,0,data); };
  const particles = [0,1].map(() => makeBuffer({
    size:current.byteLength, usage:U.STORAGE|U.VERTEX|U.COPY_DST|U.COPY_SRC
  }));
  const readback = makeBuffer({size:current.byteLength,usage:U.MAP_READ|U.COPY_DST});
  const uniform = () => makeBuffer({size:16,usage:U.UNIFORM|U.COPY_DST});
  const forces = uniform(), view = uniform();
  const group = device.createBindGroup({layout:pipeline.getBindGroupLayout(0),
    entries:[{binding:0,resource:{buffer:view}}]});
  const steps = particles.map((buffer,i) => { stats.allocations++; return kernel.bindGPU(count,particles[1-i],buffer,forces); });
  let index = 0;
  const viewport = new Float32Array(4);
  function advanceParticles(encoder,control) {
    writeBuf(forces,control);
    const pass = encoder.beginComputePass();
    steps[index].dispatch(pass);
    pass.end();
    stats.dispatches++;
    index = 1-index;
  }
  return {
    stats,
    async replay(log) {
      const n = log.length / input.length;
      writeBuf(particles[index],current);
      stats.bytesUploaded += log.byteLength;
      stats.dispatches += n;
      stats.syncs += Math.ceil(n / 64);
      const result = await kernel.runStepsGPU(count,n,
        particles[index],particles[1-index],log);
      index = particles.indexOf(result);
    },
    async download() {
      const encoder = device.createCommandEncoder();
      encoder.copyBufferToBuffer(particles[index],0,readback,0,current.byteLength);
      device.queue.submit([encoder.finish()]);
      stats.syncs++;
      await readback.mapAsync(GPUMapMode.READ);
      stats.bytesReadBack += current.byteLength;
      try { current.set(new Float32Array(readback.getMappedRange())); }
      finally { readback.unmap(); }
    },
    async draw(upload, advance) {
      const ratio = devicePixelRatio;
      const w = Math.round(innerWidth*ratio), h = Math.round(innerHeight*ratio);
      if (canvas.width !== w || canvas.height !== h) {canvas.width = w; canvas.height = h;}
      viewport.set([w,h,scale()*ratio,ratio*Math.min(1,scale()/480)]);
      writeBuf(view,viewport);
      const encoder = device.createCommandEncoder();
      if (upload) writeBuf(particles[index],current);
      if (advance) advanceParticles(encoder,input);
      const render = encoder.beginRenderPass({colorAttachments:[{
        view:context.getCurrentTexture().createView(), loadOp:"clear", storeOp:"store",
        clearValue:[0.02,0.027,0.067,1]
      }]});
      render.setPipeline(pipeline);
      render.setBindGroup(0,group);
      render.setVertexBuffer(0,particles[index]);
      render.draw(4,count);
      render.end();
      device.queue.submit([encoder.finish()]);
      await device.queue.onSubmittedWorkDone();
      stats.syncs++;
    }
  };
}
