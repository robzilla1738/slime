// The compiler supplies loadCompute. Each worker owns its Wasm instance.
const web = typeof globalThis.postMessage === "function";
const { parentPort: port, threadId } = web
  ? { parentPort: globalThis, threadId: null }
  : await import("node:worker_threads");
let runner;
async function handle(message) {
  try {
    if (message.wasm) {
      runner = await loadCompute(message.name, { backend: "cpu", wasm: message.wasm });
      port.postMessage({ threadId });
      return;
    }
    const output = await runner.runSteps(message.count, message.steps, ...message.inputs);
    port.postMessage({ output, threadId }, [output.buffer]);
  } catch (error) {
    port.postMessage({ error: String(error.message ?? error) });
  }
}
if (web) port.onmessage = event => handle(event.data);
else port.on("message", handle);
