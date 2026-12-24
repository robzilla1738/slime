/** Lean shipping WebGPU/WASM runtime for Slime `--release` builds (no tape/scrub/HUD). */
import { loadSlimeWasm } from "./slime_host.mjs";
import { createRenderer, drawBindings, isBitmask, obsSym, renderInstancesCanvas2D, validateDescriptorExports } from "./slime_renderer.mjs";
export { renderInstancesCanvas2D, validateDescriptorExports };

const DEFAULT_DESCRIPTOR = {
  abi_version: 1, app_name: "slime_app", init_export: "slime_app_init", step_export: "slime_app_step",
  dispose_export: "slime_app_dispose", observe_exports: [], render_buffer_export: "slime_app_render_ptr",
  render_count_export: "slime_app_render_count", vertex_shader_entry: null,
  fragment_shader_entry: null, input_layout: "bitmask_u32",
};

const KEY_BITS = {
  ArrowLeft: 1, KeyA: 1,
  ArrowRight: 2, KeyD: 2,
  ArrowUp: 4, KeyW: 4,
  Space: 8, KeyJ: 8,
  ArrowDown: 16, KeyS: 16,
};

function createBitmaskInput(target = globalThis) {
  let bits = 0;
  const off = [];
  const on = (ev, fn) => { if (target?.addEventListener) { target.addEventListener(ev, fn); off.push(() => target.removeEventListener?.(ev, fn)); } };
  on("keydown", (e) => { const b = KEY_BITS[e.code]; if (b) bits |= b; });
  on("keyup", (e) => { const b = KEY_BITS[e.code]; if (b) bits &= ~b; });
  on("blur", () => { bits = 0; });
  return { get bits() { return bits; }, setBits(v) { bits = v >>> 0; }, dispose() { while (off.length) off.pop()(); bits = 0; } };
}

/** Instantiate a minimal shipping Slime app driven by an `AppDescriptor`. */
export async function createSlimeReleaseApp(opts) {
  const desc = opts.descriptor ?? DEFAULT_DESCRIPTOR;
  const host = await loadSlimeWasm(opts.wasm);
  validateDescriptorExports(desc, host.exports);
  host.exports[desc.init_export]();

  const canvas = opts.canvas ?? null;
  const fixedDt = opts.fixedDt ?? 1 / 60;
  const input = createBitmaskInput(opts.eventTarget ?? globalThis);
  const config = { ...opts, descriptor: desc };
  const gs = await createRenderer(config);
  const ctx2d = !gs.ready && canvas?.getContext ? canvas.getContext("2d") : null;
  const activeBackend = gs.ready ? "webgpu" : ctx2d ? "canvas2d" : "headless";

  let time = 0, lastTs = null, acc = 0, rafId = 0, running = false, disposed = false;

  const step = (inputBits = input.bits, dt = fixedDt) => {
    if (disposed) return;
    time += dt;
    if (desc.input_layout === "dt_only") host.exports[desc.step_export](dt);
    else if (isBitmask(desc)) host.exports[desc.step_export](inputBits >>> 0, dt);
    else host.exports[desc.step_export](dt);
  };

  const render = () => {
    if (disposed) return 0;
    if (gs.ready && host.memory) {
      const bindings = drawBindings(host, config);
      gs.draw(host, bindings, time);
      return bindings.count;
    }
    if (ctx2d) return renderInstancesCanvas2D(ctx2d, canvas, host, desc);
    return 0;
  };

  const observe = () => {
    const out = {};
    for (const o of desc.observe_exports ?? []) { const s = obsSym(o); if (s) out[s] = Number(host.exports[s]()); }
    return out;
  };

  const frame = (ts) => {
    if (!running || disposed) return;
    if (lastTs === null) lastTs = ts;
    acc += Math.min(0.1, Math.max(0, (ts - lastTs) / 1000));
    lastTs = ts;
    let steps = 0;
    while (acc >= fixedDt && steps < 8) { acc -= fixedDt; step(input.bits, fixedDt); steps += 1; }
    if (steps === 8) acc = 0;
    render();
    if (typeof requestAnimationFrame === "function") rafId = requestAnimationFrame(frame);
  };

  return {
    host,
    descriptor: desc,
    activeBackend,
    gpu: gs.gpu,
    input,
    step,
    render,
    observe,
    start() {
      if (!running && !disposed) {
        running = true;
        if (typeof requestAnimationFrame === "function") rafId = requestAnimationFrame(frame);
      }
    },
    stop() {
      running = false;
      lastTs = null;
      if (rafId && typeof cancelAnimationFrame === "function") cancelAnimationFrame(rafId);
    },
    dispose() {
      if (disposed) return;
      this.stop();
      disposed = true;
      input.dispose();
      gs.dispose?.();
      if (desc.dispose_export) host.exports[desc.dispose_export]();
    },
  };
}
