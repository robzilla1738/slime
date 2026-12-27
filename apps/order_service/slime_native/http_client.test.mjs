import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";
import test from "node:test";
import { httpCall } from "./http_client.mjs";

test("fresh connections keep their diagnostics across early and partial HTTP failures", async t => {
  const ports = [];
  const server = createServer((req, res) => {
    ports.push(req.socket.remotePort);
    if (req.url === "/early") return req.socket.destroy();
    res.writeHead(200, { "Content-Length": 100 });
    res.write("x", () => req.socket.end());
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());

  const burst = { fresh: new Set(), start: performance.now(), lastConnectMs: 0 };
  for (const path of ["/early", "/partial"]) {
    await assert.rejects(httpCall(server.address().port, path, {}, { burst }), error => {
      assert.equal(error.code, "ECONNRESET");
      assert.equal(error.localPort, ports.at(-1));
      assert.equal(error.reusedSocket, false);
      assert.ok(error.bytesWritten > 0);
      assert.equal(error.bytesRead > 0, path === "/partial");
      return true;
    });
  }
  assert.equal(ports.length, 2);
  assert.equal(burst.fresh.size, 2);
});
