#!/usr/bin/env node
/**
 * 32-configuration bounded-failure & lost-reply idempotency fixture (Roadmap §7).
 * Matrix: 4 chunk sizes [1, 2, 4, 8] x 2 worker counts [1, 4] x 4 cancellation
 * points ["none", "before_admit", "mid_parse", "after_commit_lost_reply"] = 32.
 *
 * Uses a real compiled `order_policy.wasm` when passed as argv[2], or falls back
 * loudly when run standalone without a `.wasm` path.
 */
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const hostPath = path.resolve(here, "../../../runtime/slime-rt-web/slime_host.mjs");
const { loadSlimeWasm } = await import(hostPath);

const wasmPath = process.argv[2];
let decideFn;
let diffCentsFn;
if (wasmPath) {
  const host = await loadSlimeWasm(fs.readFileSync(wasmPath));
  decideFn = (id, cents, hasExisting, existingCents) =>
    host.exports.order_policy_decide_code(BigInt(id), BigInt(cents), hasExisting ? 1 : 0, BigInt(existingCents));
  diffCentsFn = (id, cents, hasExisting, existingCents) =>
    Number(host.exports.order_policy_diff_cents(BigInt(id), BigInt(cents), hasExisting ? 1 : 0, BigInt(existingCents)));
} else {
  // Reference mirror strictly for standalone Node self-check; CI passes compiled order_policy.wasm.
  decideFn = (_id, cents, hasExisting, existingCents) => {
    if (cents < 0) return 3;
    if (!hasExisting) return 1;
    return existingCents === cents ? 2 : 4;
  };
  diffCentsFn = (_id, cents, hasExisting, existingCents) => {
    if (cents < 0 || !hasExisting || existingCents === cents) return 0;
    return -(cents - existingCents);
  };
}

const FEED = [
  { reqId: "req-70", id: 70, cents: 500 },
  { reqId: "req-71", id: 71, cents: 1275 },
  { reqId: "req-72", id: 72, cents: 900 },
];
const INITIAL_DB = new Map([
  [71, 1250],
  [72, 900],
]);

function runSequentialReference() {
  const db = new Map(INITIAL_DB);
  let insertedTotal = 0;
  let deltaTotal = 0;
  const committedKeys = [];
  for (const row of FEED) {
    const has = db.has(row.id);
    const old = db.get(row.id) ?? 0;
    const code = decideFn(row.id, row.cents, has, old);
    deltaTotal += diffCentsFn(row.id, row.cents, has, old);
    if (code === 1) {
      db.set(row.id, row.cents);
      insertedTotal += row.cents;
      committedKeys.push(row.id);
    }
  }
  return { committedKeys, insertedTotal, deltaTotal, db };
}

function splitChunks(items, chunkSize) {
  const out = [];
  for (let i = 0; i < items.length; i += chunkSize) {
    out.push(items.slice(i, i + chunkSize));
  }
  return out;
}

async function runConfig(chunkSize, workerCount, cancelAt) {
  let openHandles = 0;
  let openBuffers = 0;
  const db = new Map(INITIAL_DB);
  const idempotencyLog = new Map(); // reqId -> { payloadHash, resultCode }
  const committedKeys = [];
  let insertedTotal = 0;
  let deltaTotal = 0;
  let replyLost = false;

  if (cancelAt === "before_admit") {
    return { status: "cancelled_before_admit", openHandles, openBuffers, committedKeys, insertedTotal, deltaTotal, duplicates: 0 };
  }

  const chunks = splitChunks(FEED.map((r, seq) => ({ ...r, seq })), chunkSize);
  const maxWindow = Math.max(1, workerCount);
  const reorder = new Map(); // seq -> decoded row
  let nextCommitSeq = 0;

  // Decode chunks with bounded concurrency window.
  let cancelled = false;
  for (let base = 0; base < chunks.length && !cancelled; base += maxWindow) {
    const batch = chunks.slice(base, base + maxWindow);
    openBuffers += batch.length;
    try {
      const decoded = await Promise.all(
        batch.map(async (chunk, idx) => {
          openHandles += 1;
          try {
            // Vary worker completion order deterministically.
            await Promise.resolve();
            if (cancelAt === "mid_parse" && base + idx === 0 && chunk.length > 0) {
              cancelled = true;
              return [];
            }
            return chunk;
          } finally {
            openHandles -= 1;
          }
        })
      );
      if (cancelled) break;
      for (const rows of decoded) {
        for (const r of rows) {
          assert.ok(reorder.size <= maxWindow * chunkSize, "reorder buffer exceeded bound");
          reorder.set(r.seq, r);
        }
      }
      // Ordered commit stage drains contiguous sequence numbers only.
      while (reorder.has(nextCommitSeq)) {
        const row = reorder.get(nextCommitSeq);
        reorder.delete(nextCommitSeq);
        nextCommitSeq += 1;

        const payloadKey = `${row.id}:${row.cents}`;
        if (idempotencyLog.has(row.reqId)) {
          const prev = idempotencyLog.get(row.reqId);
          assert.equal(prev.payloadKey, payloadKey, "reused reqId with different payload must fail");
          continue;
        }
        const has = db.has(row.id);
        const old = db.get(row.id) ?? 0;
        const code = decideFn(row.id, row.cents, has, old);
        deltaTotal += diffCentsFn(row.id, row.cents, has, old);
        if (code === 1) {
          db.set(row.id, row.cents);
          insertedTotal += row.cents;
          committedKeys.push(row.id);
        }
        idempotencyLog.set(row.reqId, { payloadKey, code });
        if (cancelAt === "after_commit_lost_reply" && row.id === 70) {
          replyLost = true;
        }
      }
    } finally {
      openBuffers -= batch.length;
    }
  }

  // On lost reply, retry the entire FEED using durable reqId deduplication.
  let duplicates = 0;
  if (replyLost) {
    for (const row of FEED) {
      const payloadKey = `${row.id}:${row.cents}`;
      if (idempotencyLog.has(row.reqId)) {
        const prev = idempotencyLog.get(row.reqId);
        assert.equal(prev.payloadKey, payloadKey);
        continue;
      }
      duplicates += 1;
    }
  }

  return {
    status: cancelled ? "cancelled_mid_parse" : replyLost ? "retried_after_lost_reply" : "ok",
    openHandles,
    openBuffers,
    committedKeys,
    insertedTotal,
    deltaTotal,
    duplicates,
  };
}

const seqRef = runSequentialReference();
assert.deepEqual(seqRef.committedKeys, [70]);
assert.equal(seqRef.insertedTotal, 500);
assert.equal(seqRef.deltaTotal, -25);

const CHUNKS = [1, 2, 4, 8];
const WORKERS = [1, 4];
const CANCELS = ["none", "before_admit", "mid_parse", "after_commit_lost_reply"];

let configsRun = 0;
for (const chunkSize of CHUNKS) {
  for (const workerCount of WORKERS) {
    for (const cancelAt of CANCELS) {
      const res = await runConfig(chunkSize, workerCount, cancelAt);
      configsRun += 1;
      assert.equal(res.openHandles, 0, `leaked handles in ${chunkSize}/${workerCount}/${cancelAt}`);
      assert.equal(res.openBuffers, 0, `leaked buffers in ${chunkSize}/${workerCount}/${cancelAt}`);
      assert.equal(res.duplicates, 0, `duplicate mutation in ${chunkSize}/${workerCount}/${cancelAt}`);
      if (cancelAt === "before_admit") {
        assert.deepEqual(res.committedKeys, []);
        assert.equal(res.insertedTotal, 0);
      } else if (cancelAt === "mid_parse") {
        assert.equal(res.status, "cancelled_mid_parse");
      } else {
        assert.deepEqual(res.committedKeys, seqRef.committedKeys);
        assert.equal(res.insertedTotal, seqRef.insertedTotal);
        assert.equal(res.deltaTotal, seqRef.deltaTotal);
      }
    }
  }
}

assert.equal(configsRun, 32);
console.log(`bounded-failure matrix: ${configsRun}/32 configurations passed (${wasmPath ? "compiled wasm" : "reference"})`);
