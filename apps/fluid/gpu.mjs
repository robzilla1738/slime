import {size, count, ticks} from "./model.mjs";

// Only the mass reduction crosses the device boundary during normal playback.
export async function gpu(code, displayShader, cells, surface, paint) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) return null;
  const device = await adapter.requestDevice();
  try {
    return await renderer(device, code, displayShader, cells, surface, paint);
  } catch (error) {
    device.destroy();
    throw error;
  }
}

async function renderer(device, code, displayShader, cells, surface, paint) {
  const context = surface.getContext("webgpu");
  const format = navigator.gpu.getPreferredCanvasFormat();
  context.configure({device, format, alphaMode:"opaque"});
  const shader = device.createShaderModule({code:displayShader});
  const [evolve, measure, render] = await Promise.all([
    device.createComputePipelineAsync({
      layout:"auto", compute:{module:device.createShaderModule({code}), entryPoint:"evolve"},
    }),
    device.createComputePipelineAsync({
      layout:"auto", compute:{module:shader, entryPoint:"measure"},
    }),
    device.createRenderPipelineAsync({
      layout:"auto", vertex:{module:shader,entryPoint:"triangle"},
      fragment:{module:shader,entryPoint:"pigment",targets:[{format}]},
    }),
  ]);
  const U = GPUBufferUsage;
  const make = (size, usage) => device.createBuffer({size, usage});
  const a = make(size, U.STORAGE | U.COPY_SRC | U.COPY_DST);
  const b = make(size, U.STORAGE);
  const uniform = make(16, U.UNIFORM | U.COPY_DST);
  const field = make(4, U.UNIFORM | U.COPY_DST);
  const colors = make(paint.rgb.byteLength, U.STORAGE | U.COPY_DST);
  const scalar = make(4*count, U.STORAGE);
  const audit = make(12, U.STORAGE | U.COPY_SRC | U.COPY_DST);
  const read = make(audit.size, U.COPY_DST | U.MAP_READ);
  const bind = (pipeline, ...buffers) => device.createBindGroup({
    layout:pipeline.getBindGroupLayout(0),
    entries:buffers.map((buffer,binding) => ({binding,resource:{buffer}})),
  });
  const groups = [bind(evolve,a,b,uniform), bind(evolve,b,a,uniform)];
  const stats = bind(measure,a,audit,scalar,field);
  const pigment = bind(render,scalar,colors);
  const stages = new Float64Array(4);
  const history = new Float32Array(3600*4);
  let age = 0, downloads = 0;
  function palette() {
    device.queue.writeBuffer(field,0,new Uint32Array([paint.field]));
    device.queue.writeBuffer(colors,0,paint.rgb);
  }
  function display(commands) {
    commands.clearBuffer(audit);
    const pass = commands.beginComputePass();
    pass.setPipeline(measure);
    pass.setBindGroup(0,stats);
    pass.dispatchWorkgroups(64);
    pass.end();
    const draw = commands.beginRenderPass({colorAttachments:[{
      view:context.getCurrentTexture().createView(),
      loadOp:"clear", clearValue:[0,0,0,1], storeOp:"store",
    }]});
    draw.setPipeline(render);
    draw.setBindGroup(0,pigment);
    draw.draw(3);
    draw.end();
  }
  function refresh() {
    palette();
    const commands = device.createCommandEncoder();
    display(commands);
    device.queue.submit([commands.finish()]);
  }

  // Staging for an explicit snapshot or a bounded recovery checkpoint
  // exists only while the transfer is pending.
  async function download() {
    if (!age) return;
    const staging = make(size, U.COPY_DST | U.MAP_READ);
    try {
      const commands = device.createCommandEncoder();
      commands.copyBufferToBuffer(a,0,staging,0,size);
      device.queue.submit([commands.finish()]);
      await staging.mapAsync(GPUMapMode.READ);
      cells.set(new Float32Array(staging.getMappedRange()));
      age = 0;
      downloads++;
    } finally {
      staging.destroy();
    }
  }
  return {
    stages, download, refresh,
    bytes: [a,b,uniform,field,colors,scalar,audit,read].reduce((sum,buf) => sum+buf.size,0),
    get dirty() { return age > 0; },
    get downloads() { return downloads; },
    recoveryBytes: history.byteLength,
    readBytes: read.size,
    upload() {
      device.queue.writeBuffer(a,0,cells);
      age = 0;
      refresh();
    },
    async recover(wasm) {
      for (let i = 0; i < age; i++) {
        if (i && i%8 === 0) await new Promise(requestAnimationFrame);
        wasm.advance(history.subarray(4*i,4*i+4));
      }
      context.unconfigure();
      device.destroy();
    },
    async advance(brush) {
      const start = performance.now();
      history.set(brush,age*4);
      age++;
      device.queue.writeBuffer(uniform,0,brush);
      const written = performance.now();
      const commands = device.createCommandEncoder();
      const pass = commands.beginComputePass();
      pass.setPipeline(evolve);
      for (let i = 0; i < ticks; i++) {
        pass.setBindGroup(0,groups[i%2]);
        pass.dispatchWorkgroups(count/64);
      }
      pass.end();
      display(commands);
      commands.copyBufferToBuffer(audit,0,read,0,read.size);
      device.queue.submit([commands.finish()]);
      const submitted = performance.now();
      await read.mapAsync(GPUMapMode.READ);
      const mapped = performance.now();
      const parts = new Int32Array(read.getMappedRange());
      const density = parts[0]/32768 + parts[1]/4294967296;
      const invalid = parts[2];
      read.unmap();
      if (invalid || density <= 0) throw Error("Invalid lattice population");
      stages[0] = written - start;
      stages[1] = submitted - written;
      stages[2] = mapped - submitted;
      stages[3] = performance.now() - mapped;
      if (age*4 === history.length) await download();
      return density;
    },
  };
}
