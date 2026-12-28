const { fork } = require("node:child_process");
const { once } = require("node:events");
const path = require("node:path");

// Wait for this pair of servers, and release both ports even if Chrome fails.
async function withDispatch(directory, check) {
  const server = fork(path.resolve(__dirname, "../run.mjs"), [], {
    env: { ...process.env, DISPATCH_DATA: directory },
    execArgv: [],
  });
  const exited = once(server, "exit");
  const timer = AbortSignal.timeout(10000);
  try {
    const [url] = await Promise.race([
      once(server, "message", { signal: timer }),
      exited.then(([code, signal]) => {
        throw Error(`Dispatch exited before startup (${signal ?? code})`);
      }),
    ]);
    if (url !== "http://127.0.0.1:8790") throw Error("Unexpected Dispatch URL");
    await check(url + "/");
    if (!server.connected) throw Error("Dispatch exited during browser test");
  } finally {
    if (server.connected) server.disconnect();
    await exited;
  }
  if (server.signalCode || server.exitCode !== 0) {
    throw Error(
      `Dispatch failed to stop cleanly (${server.signalCode ?? server.exitCode})`,
    );
  }
}

module.exports = { withDispatch };
