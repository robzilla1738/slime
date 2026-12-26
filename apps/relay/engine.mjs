// Slime's Sea is ten i32s. Reserve a separate page above the module stack.
export async function engine(bytes) {
  const {
    instance: { exports: api },
  } = await WebAssembly.instantiate(bytes);
  const ptr = api.memory.grow(1) * 65536;
  const state = new Int32Array(api.memory.buffer, ptr, 10);
  const reset = () => api.launch(ptr);
  reset();
  return { state, reset, step: (a, b) => api.sail(ptr, a, b) };
}
