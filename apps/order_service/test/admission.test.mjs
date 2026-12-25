import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { test } from "node:test";
import { writerQueue } from "../admission.mjs";
import { readBody } from "../body.mjs";
import { attachSlotArena, createSlotBuffer } from "../slot-arena.mjs";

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

test("cancel frees a waiting slot immediately, isolates active cancel flags, and coalesces batches", () => {
  const worker = new EventEmitter();
  const sent = [];
  const replies = [];
  const arena = attachSlotArena(createSlotBuffer(3), 3);
  worker.postMessage = count => {
    const batch = [];
    for (let i = 0; i < count; i++) batch.push(arena.ring[i]);
    sent.push(batch);
  };
  const queue = writerQueue(worker, arena, (response, status, body) => replies.push([response, status, body]));

  const slots = new Map();
  for (const id of ["A", "B", "C"]) {
    const slot = queue.reserve();
    assert.ok(slot >= 0);
    slots.set(id, slot);
    queue.enqueue(id, slot);
  }
  assert.deepEqual(queue.counts(), { waiting: 2, active: 1, abandoned: false });
  assert.equal(queue.reserve(), -1);
  queue.cancel("A");
  assert.equal(arena.isCancelled(slots.get("A")), true);
  assert.equal(queue.reserve(), -1);
  queue.cancel("B");
  assert.deepEqual(queue.counts(), { waiting: 1, active: 1, abandoned: true });
  const slotD = queue.reserve();
  assert.ok(slotD >= 0);
  queue.enqueue("D", slotD);
  assert.deepEqual(sent.length, 1);
  assert.equal(sent[0].length, 1);

  // Completing A coalesces both waiting jobs (C and D) into one batch of 2.
  arena.writeReply(sent[0][0], 504, '{"error":"deadline"}');
  worker.emit("message", 1);
  queue.cancel("A"); // late close after A's slot was released must not affect C or D
  assert.equal(sent.length, 2);
  assert.equal(sent[1].length, 2);
  assert.equal(arena.isCancelled(sent[1][0]), false);
  assert.equal(arena.isCancelled(sent[1][1]), false);
  // Cancelling C inside the active batch must NOT cancel sibling D.
  queue.cancel("C");
  assert.equal(arena.isCancelled(sent[1][0]), true);
  assert.equal(arena.isCancelled(sent[1][1]), false);
  arena.writeReply(sent[1][0], 504, '{"error":"deadline"}');
  arena.writeReply(sent[1][1], 200, "ok-D");
  worker.emit("message", 2);
  assert.deepEqual(queue.counts(), { waiting: 0, active: 0, abandoned: false });
  assert.deepEqual(replies, [["D", 200, "ok-D"]]);
});
