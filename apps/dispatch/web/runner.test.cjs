const assert = require("node:assert/strict");
const { once } = require("node:events");
const { mkdtempSync, rmSync } = require("node:fs");
const { createServer } = require("node:net");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { test } = require("node:test");
const { withDispatch } = require("./runner.cjs");

function directory(t) {
  const dir = mkdtempSync(join(tmpdir(), "dispatch-startup-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

for (const port of [8790, 8791]) {
  test(`an occupied port ${port} prevents browser actions`, async (t) => {
    const other = createServer((socket) => {
      socket.destroy();
      assert.fail("Contacted an unrelated server");
    });
    other.listen(port, "127.0.0.1");
    await once(other, "listening");
    t.after(() => other.close());
    await assert.rejects(
      withDispatch(directory(t), () => assert.fail("Reached browser checks")),
      /Dispatch exited before startup/,
    );
  });
}

test("both servers are ready and released after a failed browser check", async (t) => {
  const dir = directory(t);
  await assert.rejects(
    withDispatch(dir, async (url) => {
      const page = await fetch(url);
      assert.equal(page.status, 200);
      await page.text();
      const response = await fetch("http://127.0.0.1:8791/points");
      assert.equal(response.status, 200);
      const { points } = await response.json();
      assert.deepEqual(points.map((p) => p.id), [3, 7, 11]);
      throw Error("browser unavailable");
    }),
    /browser unavailable/,
  );
  await withDispatch(dir, () => {});
});
