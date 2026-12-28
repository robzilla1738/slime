import assert from "node:assert/strict";
import { createServer } from "node:http";
import { test } from "node:test";
import { chromeResult } from "./chrome-result.mjs";

async function launcher(executable, args, timeout = 5000) {
  const server = createServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    return await chromeResult(
      executable,
      args,
      server,
      new Promise(() => {}),
      timeout,
    );
  } finally {
    assert.equal(server.listening, false);
  }
}

test("an early exit reports status and the last 8 KiB of noisy stderr", async () => {
  await assert.rejects(
    launcher(process.execPath, [
      "-e",
      "process.stderr.write('old-marker' + 'x'.repeat(524288) + 'startup-failed'); process.exitCode = 17",
    ]),
    (error) => {
      assert.match(error.message, /status 17/);
      assert.doesNotMatch(error.message, /old-marker/);
      assert.match(error.message, /startup-failed$/);
      assert.equal(error.message.split("Chrome stderr tail\n")[1].length, 8192);
      return true;
    },
  );
});

test("a missing executable releases its listener", async () => {
  await assert.rejects(launcher(process.execPath + "-missing", []), /ENOENT/);
});

test("a timeout reaps the child and releases its listener", async () => {
  await assert.rejects(
    launcher(process.execPath, ["-e", "setInterval(()=>{},1000)"], 50),
    /Chrome timeout/,
  );
});
