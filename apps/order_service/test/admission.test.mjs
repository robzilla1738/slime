import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { test } from "node:test";
import { writerQueue } from "../admission.mjs";
import { readBody } from "../body.mjs";

function request(...chunks) {
  return {
    headers: { "content-type": "application/json" },
    async *iterator() { yield* chunks; },
  };
}

test("a contiguous body is consumed in place and fragments preserve the exact byte cap", async () => {
  const bytes = Buffer.from('{"req_id":"A","csv":"7,7"}');
  const single = request(bytes);
  single.headers["content-length"] = String(bytes.length);
  assert.equal(await readBody(single), bytes);
  const fragment = Buffer.alloc(8192, 65);
  assert.deepEqual(await readBody(request(fragment, fragment)), Buffer.alloc(16384, 65));
  await assert.rejects(readBody(request(fragment, fragment, Buffer.from("!"))), { status: 413 });
  const joined = await readBody(request(bytes.subarray(0, 5), bytes.subarray(5, 10), bytes.subarray(10)));
  assert.deepEqual(joined, bytes);
  for (const bad of ["", "-1", "abc", "12.5", "1e2", "9007199254740993", ["5", "5"]]) {
    const req = request(bytes);
    req.headers["content-length"] = bad;
    await assert.rejects(readBody(req), { status: 400, message: "invalid_content_length" });
  }
});

test("cancel frees a waiting slot immediately but retains the active slot through acknowledgement", () => {
  const worker = new EventEmitter();
  const sent = [];
  const replies = [];
  const flag = new Int32Array(new SharedArrayBuffer(4));
  worker.postMessage = job => sent.push(job);
  const queue = writerQueue(worker, 3, flag, (response, status) => replies.push([response, status]));

  for (const id of ["A", "B", "C"]) assert.equal(queue.admit(id, { id }), true);
  assert.deepEqual(queue.counts(), { waiting: 2, active: 1, abandoned: false });
  queue.cancel("A");
  assert.equal(Atomics.load(flag, 0), 1);
  assert.equal(queue.admit("D", { id: "D" }), false);
  queue.cancel("B");
  assert.deepEqual(queue.counts(), { waiting: 1, active: 1, abandoned: true });
  assert.equal(queue.admit("D", { id: "D" }), true);
  assert.deepEqual(sent, [{ id: "A" }]);

  worker.emit("message", { status: 504 });
  queue.cancel("A"); // late close after the same flag has passed to C
  assert.equal(Atomics.load(flag, 0), 0);
  worker.emit("message", { status: 200 });
  worker.emit("message", { status: 200 });
  assert.deepEqual(sent, [{ id: "A" }, { id: "C" }, { id: "D" }]);
  assert.deepEqual(queue.counts(), { waiting: 0, active: 0, abandoned: false });
  assert.deepEqual(replies, [["C", 200], ["D", 200]]);
});
