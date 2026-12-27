// Test pages POST their own results. Keep Chrome diagnostics available
// without making stderr volume or an inherited helper pipe a prerequisite.
import { spawn } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";

export async function chromeResult(
  executable,
  args,
  server,
  result,
  timeoutMs,
) {
  let chrome, timer, closed;
  let tail = Buffer.alloc(0);
  try {
    chrome = spawn(executable, args, { stdio: ["ignore", "ignore", "pipe"] });
    closed = new Promise((resolve) => chrome.once("close", resolve));
    chrome.stderr.on("data", (chunk) => {
      tail = Buffer.from(Buffer.concat([tail, chunk]).subarray(-8192));
    });
    const failure = new Promise((_, reject) => {
      chrome.once("error", reject);
      chrome.stderr.once("error", reject);
      chrome.once("exit", (code, signal) => {
        reject(
          Error(
            "Chrome exited before reporting results (" +
              (signal ?? "status " + code) +
              ")",
          ),
        );
      });
      timer = setTimeout(
        () => reject(Error("Chrome timeout after " + timeoutMs + " ms")),
        timeoutMs,
      );
    });
    return await Promise.race([result, failure]);
  } catch (error) {
    if (closed) await Promise.race([closed, delay(250)]);
    throw Error(
      error.message +
        " (" +
        executable +
        ")\nChrome stderr tail\n" +
        tail.toString(),
      { cause: error },
    );
  } finally {
    clearTimeout(timer);
    server.close();
    server.closeAllConnections();
    if (chrome) {
      chrome.stderr.destroy();
      chrome.kill();
      const force = setTimeout(() => chrome.kill("SIGKILL"), 1000);
      await closed;
      clearTimeout(force);
    }
  }
}
