// The compiler supplies loadCompute. Each worker owns its Wasm instance.
const web = typeof globalThis.postMessage === "function";
const { parentPort: port, threadId } = web
  ? { parentPort: globalThis, threadId: null }
  : await import("node:worker_threads");
let runner;
async function handle(message) {
  const id = message?.id;
  try {
    if (message.wasm) {
      runner = await loadCompute(message.name, {
        backend: "cpu",
        wasm: message.wasm,
        shared: Boolean(message.shared),
        maxMemoryBytes: message.maxMemoryBytes,
      });
      port.postMessage({ id, threadId });
      return;
    }
    if (message.shared) {
      const buf = message.sharedBuffer;
      const done = new Int32Array(buf, 0, message.workers);
      const inputs = message.inputDescs.map(d => new Uint8Array(buf, d.offset, d.bytes));
      const output = new Uint8Array(buf, message.outputOffset, message.outputBytes);
      await runner.runStepsInto(output, message.count, message.steps, ...inputs);
      Atomics.store(done, message.slot, 1);
      port.postMessage({ id, ok: true, threadId, start: message.start, count: message.count, shared: true });
      return;
    }
    const output = await runner.runSteps(message.count, message.steps, ...message.inputs);
    port.postMessage({ id, output, threadId }, [output.buffer]);
  } catch (error) {
    port.postMessage({ id, error: String(error.message ?? error) });
  }
}
if (web) port.onmessage = event => handle(event.data);
else port.on("message", handle);
