// Preserve native buttons for focus, hit testing and the non-GPU rendering path.
async function mountHistogram(bars, wgsl) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) return;
  const device = await adapter.requestDevice();
  const canvas = document.createElement("canvas");
  canvas.setAttribute("aria-hidden","true");
  const context = canvas.getContext("webgpu");
  if (!context) return;
  const format = navigator.gpu.getPreferredCanvasFormat();
  const module = device.createShaderModule({code:wgsl});
  const compiled = await module.getCompilationInfo();
  if (compiled.messages.some(m => m.type === "error")) return;
  const pipeline = await device.createRenderPipelineAsync({
    layout:"auto", primitive:{topology:"triangle-strip"},
    vertex:{module, entryPoint:"histogram",buffers:[{
      arrayStride:32,stepMode:"instance",attributes:[
        {shaderLocation:0,offset:0,format:"float32x4"},
        {shaderLocation:1,offset:16,format:"float32x4"}
      ]
    }]},
    fragment:{module,entryPoint:"shade",targets:[{format}]},
  });
  context.configure({device,format,alphaMode:"premultiplied"});
  const buffer = device.createBuffer({size:48*32,usage:GPUBufferUsage.VERTEX|GPUBufferUsage.COPY_DST});
  const words = new Float32Array(48*8);
  let disposed = false;
  function paint() {
    if (disposed) return;
    const buttons = Array.from(bars.children);
    const rect = bars.getBoundingClientRect();
    if (!rect.width || !rect.height || !buttons.length || buttons.length > 48) return;
    const width = Math.round(rect.width * devicePixelRatio);
    const height = Math.round(rect.height * devicePixelRatio);
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    for (const [i, button] of buttons.entries()) {
      const bounds = button.getBoundingClientRect();
      const rawBar = parseFloat(button.style.getPropertyValue("--bar"));
      const fraction = Number.isFinite(rawBar) ? rawBar / 100 : 0;
      const highlight = button.matches(":hover,:focus-visible,[aria-pressed=true]");
      const rawAlpha = Number(getComputedStyle(button).opacity);
      const alpha = Number.isFinite(rawAlpha) ? rawAlpha : 1;
      const tint = highlight ? [0.69,1,0.89] : [0.34,0.74,0.65];
      words.set([2*(bounds.left-rect.left)/rect.width-1,-1,2*(bounds.right-rect.left)/rect.width-1,
        2*fraction-1,...tint.map(v=>v*alpha),alpha],8*i);
    }
    const bytes = buttons.length * 32;
    device.queue.writeBuffer(buffer,0,words.buffer,0,bytes);
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginRenderPass({colorAttachments:[{
      view:context.getCurrentTexture().createView(),loadOp:"clear",storeOp:"store",clearValue:[0,0,0,0]
    }]});
    pass.setPipeline(pipeline);
    pass.setVertexBuffer(0,buffer);
    pass.draw(4,buttons.length);
    pass.end();
    device.queue.submit([encoder.finish()]);
    bars.dataset.uploadBytes = bytes;
    bars.dataset.backend = "webgpu";
  }
  bars.before(canvas);
  const resize = new ResizeObserver(paint);
  const change = new MutationObserver(paint);
  resize.observe(bars);
  change.observe(bars,{childList:true});
  const events = ["pointerover","pointerout","focusin","focusout"];
  for(const event of events) bars.addEventListener(event,paint);
  function fallback() {
    if (disposed) return;
    disposed = true;
    resize.disconnect();
    change.disconnect();
    for(const event of events) bars.removeEventListener(event,paint);
    canvas.hidden = true;
    bars.dataset.backend = "css";
    buffer.destroy();
  }
  device.lost.then(fallback);
  device.addEventListener("uncapturederror",fallback,{once:true});
  paint();
}
