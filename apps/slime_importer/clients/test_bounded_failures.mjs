#!/usr/bin/env node
/**
 * 32-configuration bounded-failure & lost-reply idempotency fixture (Roadmap §4 Ticket 02 & §7).
 *
 * Matrix: 4 chunk sizes [1, 2, 4, 8] x 2 worker counts [1, 4] x 4 cancellation
 * points ["none", "before_admit", "mid_parse", "after_commit_lost_reply"] = 32.
 *
 * Modes:
 *   --compiled --wasm <path>   Strict compiled-WASM mode (required by CI). Fails loudly
 *                              if the module is missing, unreadable, malformed, or lacks
 *                              expected exports. Computes and prints SHA-256 identity.
 *   --reference                Explicit standalone JS reference mirror mode (never used
 *                              implicitly when --wasm is omitted).
 *   --test-negative            Run negative verification suite proving missing/malformed
 *                              WASM, missing exports, and deliberately wrong policies fail.
 *   --verbose                  Print per-configuration backend and status lines.
 *   --json                     Emit machine-readable JSON summary to stdout.
 */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const selfPath = fileURLToPath(import.meta.url);
const here = path.dirname(selfPath);
const hostPath = path.resolve(here, "../../../runtime/slime-rt-web/slime_host.mjs");
const { loadSlimeWasm } = await import(hostPath);

const REQUIRED_EXPORTS = Object.freeze([
  "order_policy_decide_code",
  "order_policy_diff_cents",
]);

const CHUNKS = Object.freeze([1, 2, 4, 8]);
const WORKERS = Object.freeze([1, 4]);
const CANCELS = Object.freeze(["none", "before_admit", "mid_parse", "after_commit_lost_reply"]);

// Canonical 4-order Section 6 feed exercising all four Decision variants:
//   70 -> Insert(1), 71 -> ReviewConflict(4, delta -25), 72 -> Unchanged(2), 73 -> RejectNegative(3).
const FEED = Object.freeze([
  Object.freeze({ reqId: "req-70", id: 70, cents: 500 }),
  Object.freeze({ reqId: "req-71", id: 71, cents: 1275 }),
  Object.freeze({ reqId: "req-72", id: 72, cents: 900 }),
  Object.freeze({ reqId: "req-73", id: 73, cents: -50 }),
]);

const INITIAL_DB_ENTRIES = Object.freeze([
  Object.freeze([71, 1250]),
  Object.freeze([72, 900]),
]);

// Independent expected-results probe table (statically authored from specification,
// never derived from the policy function under test).
const EXPECTED_POLICY_PROBES = Object.freeze([
  Object.freeze({ label: "id70-insert", id: 70, cents: 500, hasExisting: false, existingCents: 0, code: 1, diffCents: 0 }),
  Object.freeze({ label: "id71-review-conflict-up", id: 71, cents: 1275, hasExisting: true, existingCents: 1250, code: 4, diffCents: -25 }),
  Object.freeze({ label: "id72-unchanged", id: 72, cents: 900, hasExisting: true, existingCents: 900, code: 2, diffCents: 0 }),
  Object.freeze({ label: "id73-reject-negative-new", id: 73, cents: -50, hasExisting: false, existingCents: 0, code: 3, diffCents: 0 }),
  Object.freeze({ label: "edge-zero-cents-insert", id: 74, cents: 0, hasExisting: false, existingCents: 0, code: 1, diffCents: 0 }),
  Object.freeze({ label: "edge-negative-existing", id: 75, cents: -1, hasExisting: true, existingCents: 100, code: 3, diffCents: 0 }),
  Object.freeze({ label: "edge-conflict-lower-price", id: 76, cents: 400, hasExisting: true, existingCents: 500, code: 4, diffCents: 100 }),
]);

// Independent expected-results oracle covering all 32 configurations.
// Never computed by calling the policy under test, so a broken policy cannot validate itself.
const EXPECTED_FULL_TRACE = Object.freeze([
  Object.freeze([70, 1, 0]),
  Object.freeze([71, 4, -25]),
  Object.freeze([72, 2, 0]),
  Object.freeze([73, 3, 0]),
]);

const EXPECTED_FULL_DB = Object.freeze([
  Object.freeze([70, 500]),
  Object.freeze([71, 1250]),
  Object.freeze([72, 900]),
]);

const EXPECTED_INITIAL_DB = Object.freeze([
  Object.freeze([71, 1250]),
  Object.freeze([72, 900]),
]);

function configKey(chunkSize, workerCount, cancelAt) {
  return `chunk=${chunkSize}/workers=${workerCount}/cancel=${cancelAt}`;
}

function buildIndependentConfigOracle() {
  const table = {};
  for (const chunkSize of CHUNKS) {
    for (const workerCount of WORKERS) {
      table[configKey(chunkSize, workerCount, "none")] = Object.freeze({
        status: "ok",
        openHandles: 0,
        openBuffers: 0,
        duplicates: 0,
        committedKeys: Object.freeze([70]),
        insertedTotal: 500,
        deltaTotal: -25,
        decisionTrace: EXPECTED_FULL_TRACE,
        finalDbEntries: EXPECTED_FULL_DB,
        minPolicyCalls: 8,
      });
      table[configKey(chunkSize, workerCount, "before_admit")] = Object.freeze({
        status: "cancelled_before_admit",
        openHandles: 0,
        openBuffers: 0,
        duplicates: 0,
        committedKeys: Object.freeze([]),
        insertedTotal: 0,
        deltaTotal: 0,
        decisionTrace: Object.freeze([]),
        finalDbEntries: EXPECTED_INITIAL_DB,
        minPolicyCalls: 0,
      });
      table[configKey(chunkSize, workerCount, "mid_parse")] = Object.freeze({
        status: "cancelled_mid_parse",
        openHandles: 0,
        openBuffers: 0,
        duplicates: 0,
        committedKeys: Object.freeze([]),
        insertedTotal: 0,
        deltaTotal: 0,
        decisionTrace: Object.freeze([]),
        finalDbEntries: EXPECTED_INITIAL_DB,
        minPolicyCalls: 0,
      });
      table[configKey(chunkSize, workerCount, "after_commit_lost_reply")] = Object.freeze({
        status: "retried_after_lost_reply",
        openHandles: 0,
        openBuffers: 0,
        duplicates: 0,
        committedKeys: Object.freeze([70]),
        insertedTotal: 500,
        deltaTotal: -25,
        decisionTrace: EXPECTED_FULL_TRACE,
        finalDbEntries: EXPECTED_FULL_DB,
        minPolicyCalls: 8,
      });
    }
  }
  return Object.freeze(table);
}

const EXPECTED_CONFIG_ORACLE = buildIndependentConfigOracle();
assert.equal(Object.keys(EXPECTED_CONFIG_ORACLE).length, 32, "oracle must define all 32 configurations");

function printUsage(stream = process.stdout) {
  stream.write(
    [
      "Usage: node apps/slime_importer/clients/test_bounded_failures.mjs [options]",
      "",
      "Options:",
      "  --compiled            Require compiled order_policy.wasm (default; requires --wasm)",
      "  --wasm <path>         Path to compiled order_policy.wasm module",
      "  --reference           Explicitly run standalone JS reference mirror (mutually exclusive with --compiled/--wasm)",
      "  --test-negative       Run negative verification suite (missing/malformed/wrong-policy WASM must fail)",
      "  --verbose             Print each of the 32 configuration results with backend tag",
      "  --json                Print structured JSON summary to stdout",
      "  -h, --help            Show this help message",
      "",
    ].join("\n")
  );
}

function parseArgs(argv) {
  const opts = {
    compiled: false,
    reference: false,
    wasmPath: null,
    testNegative: false,
    verbose: false,
    json: false,
    help: false,
  };
  const positional = [];

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      opts.help = true;
    } else if (arg === "--compiled") {
      opts.compiled = true;
    } else if (arg === "--reference") {
      opts.reference = true;
    } else if (arg === "--test-negative") {
      opts.testNegative = true;
    } else if (arg === "--verbose") {
      opts.verbose = true;
    } else if (arg === "--json") {
      opts.json = true;
    } else if (arg === "--wasm") {
      const next = argv[i + 1];
      if (!next || next.startsWith("--")) {
        throw new Error("--wasm requires a file path argument");
      }
      opts.wasmPath = next;
      i += 1;
    } else if (arg.startsWith("--wasm=")) {
      const value = arg.slice("--wasm=".length);
      if (!value) {
        throw new Error("--wasm= requires a non-empty file path");
      }
      opts.wasmPath = value;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option: ${arg}`);
    } else {
      positional.push(arg);
    }
  }

  if (positional.length > 1) {
    throw new Error(`unexpected extra positional arguments: ${positional.slice(1).join(" ")}`);
  }
  if (positional.length === 1) {
    if (opts.wasmPath !== null) {
      throw new Error("cannot specify both --wasm and a positional WASM path");
    }
    opts.wasmPath = positional[0];
  }

  if (opts.reference && (opts.compiled || opts.wasmPath !== null)) {
    throw new Error("--reference cannot be combined with --compiled or --wasm");
  }
  if (opts.reference && opts.testNegative) {
    throw new Error("--reference cannot be combined with --test-negative");
  }
  if (opts.wasmPath !== null) {
    opts.compiled = true;
  }

  return opts;
}

async function loadCompiledPolicy(wasmPath) {
  if (!wasmPath || typeof wasmPath !== "string") {
    throw new Error("compiled mode requires --wasm <path> pointing to order_policy.wasm");
  }

  let stat;
  try {
    stat = fs.statSync(wasmPath);
  } catch (err) {
    throw new Error(`cannot access WASM module at "${wasmPath}": ${err.message}`);
  }
  if (!stat.isFile()) {
    throw new Error(`WASM path "${wasmPath}" is not a regular file`);
  }

  const rawBytes = fs.readFileSync(wasmPath);
  if (
    rawBytes.byteLength < 8 ||
    rawBytes[0] !== 0x00 ||
    rawBytes[1] !== 0x61 ||
    rawBytes[2] !== 0x73 ||
    rawBytes[3] !== 0x6d ||
    rawBytes[4] !== 0x01 ||
    rawBytes[5] !== 0x00 ||
    rawBytes[6] !== 0x00 ||
    rawBytes[7] !== 0x00
  ) {
    throw new Error(`file "${wasmPath}" is not a valid WebAssembly v1 binary (bad magic/header, ${rawBytes.byteLength} B)`);
  }

  const sha256 = crypto.createHash("sha256").update(rawBytes).digest("hex");

  let host;
  try {
    host = await loadSlimeWasm(rawBytes);
  } catch (err) {
    throw new Error(`failed to compile/instantiate WASM module "${wasmPath}" (sha256=${sha256}): ${err.message}`);
  }

  for (const name of REQUIRED_EXPORTS) {
    if (typeof host.exports[name] !== "function") {
      throw new Error(
        `WASM module "${wasmPath}" (sha256=${sha256}) is missing required function export "${name}"`
      );
    }
  }

  let callCount = 0;
  return {
    backend: "compiled-wasm",
    wasmPath: path.resolve(wasmPath),
    wasmBytes: rawBytes.byteLength,
    sha256,
    decideFn(id, cents, hasExisting, existingCents) {
      callCount += 1;
      const raw = host.exports.order_policy_decide_code(
        BigInt(id),
        BigInt(cents),
        hasExisting ? 1 : 0,
        BigInt(existingCents)
      );
      if (typeof raw !== "number" || !Number.isInteger(raw)) {
        throw new Error(`order_policy_decide_code returned non-integer value: ${String(raw)}`);
      }
      return raw >>> 0;
    },
    diffCentsFn(id, cents, hasExisting, existingCents) {
      callCount += 1;
      const raw = host.exports.order_policy_diff_cents(
        BigInt(id),
        BigInt(cents),
        hasExisting ? 1 : 0,
        BigInt(existingCents)
      );
      if (typeof raw === "bigint") {
        if (raw < BigInt(Number.MIN_SAFE_INTEGER) || raw > BigInt(Number.MAX_SAFE_INTEGER)) {
          throw new Error(`order_policy_diff_cents returned out-of-range bigint: ${raw}`);
        }
        return Number(raw);
      }
      if (typeof raw === "number" && Number.isSafeInteger(raw)) {
        return raw;
      }
      throw new Error(`order_policy_diff_cents returned invalid value: ${String(raw)}`);
    },
    getCallCount() {
      return callCount;
    },
  };
}

function createReferencePolicy() {
  let callCount = 0;
  return {
    backend: "js-reference",
    wasmPath: null,
    wasmBytes: 0,
    sha256: "none",
    decideFn(_id, cents, hasExisting, existingCents) {
      callCount += 1;
      if (cents < 0) return 3;
      if (!hasExisting) return 1;
      return existingCents === cents ? 2 : 4;
    },
    diffCentsFn(_id, cents, hasExisting, existingCents) {
      callCount += 1;
      if (cents < 0 || !hasExisting || existingCents === cents) return 0;
      return -(cents - existingCents);
    },
    getCallCount() {
      return callCount;
    },
  };
}

function splitChunks(items, chunkSize) {
  const out = [];
  for (let i = 0; i < items.length; i += chunkSize) {
    out.push(items.slice(i, i + chunkSize));
  }
  return out;
}

function sortedDbEntries(db) {
  return [...db.entries()].sort((a, b) => a[0] - b[0]);
}

function verifyDirectProbes(policy) {
  for (const probe of EXPECTED_POLICY_PROBES) {
    const actualCode = policy.decideFn(probe.id, probe.cents, probe.hasExisting, probe.existingCents);
    assert.equal(
      actualCode,
      probe.code,
      `policy probe "${probe.label}" (${policy.backend}): expected decide_code=${probe.code}, got ${actualCode}`
    );
    const actualDiff = policy.diffCentsFn(probe.id, probe.cents, probe.hasExisting, probe.existingCents);
    assert.equal(
      actualDiff,
      probe.diffCents,
      `policy probe "${probe.label}" (${policy.backend}): expected diff_cents=${probe.diffCents}, got ${actualDiff}`
    );
  }
  return EXPECTED_POLICY_PROBES.length;
}

function runSequentialReference(policy) {
  const db = new Map(INITIAL_DB_ENTRIES);
  let insertedTotal = 0;
  let deltaTotal = 0;
  const committedKeys = [];
  const decisionTrace = [];
  for (const row of FEED) {
    const has = db.has(row.id);
    const old = db.get(row.id) ?? 0;
    const code = policy.decideFn(row.id, row.cents, has, old);
    const diff = policy.diffCentsFn(row.id, row.cents, has, old);
    decisionTrace.push([row.id, code, diff]);
    deltaTotal += diff;
    if (code === 1) {
      db.set(row.id, row.cents);
      insertedTotal += row.cents;
      committedKeys.push(row.id);
    }
  }
  return {
    backend: policy.backend,
    moduleSha256: policy.sha256,
    committedKeys,
    insertedTotal,
    deltaTotal,
    decisionTrace,
    finalDbEntries: sortedDbEntries(db),
  };
}

async function runConfig(policy, chunkSize, workerCount, cancelAt) {
  const callsBefore = policy.getCallCount();
  let openHandles = 0;
  let openBuffers = 0;
  const db = new Map(INITIAL_DB_ENTRIES);
  const idempotencyLog = new Map(); // reqId -> { payloadKey, code }
  const committedKeys = [];
  const decisionTrace = [];
  let insertedTotal = 0;
  let deltaTotal = 0;
  let replyLost = false;

  if (cancelAt === "before_admit") {
    return {
      chunkSize,
      workerCount,
      cancelAt,
      backend: policy.backend,
      moduleSha256: policy.sha256,
      status: "cancelled_before_admit",
      openHandles,
      openBuffers,
      committedKeys,
      insertedTotal,
      deltaTotal,
      decisionTrace,
      finalDbEntries: sortedDbEntries(db),
      duplicates: 0,
      policyCalls: policy.getCallCount() - callsBefore,
    };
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
        const code = policy.decideFn(row.id, row.cents, has, old);
        const diff = policy.diffCentsFn(row.id, row.cents, has, old);
        decisionTrace.push([row.id, code, diff]);
        deltaTotal += diff;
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
    chunkSize,
    workerCount,
    cancelAt,
    backend: policy.backend,
    moduleSha256: policy.sha256,
    status: cancelled ? "cancelled_mid_parse" : replyLost ? "retried_after_lost_reply" : "ok",
    openHandles,
    openBuffers,
    committedKeys,
    insertedTotal,
    deltaTotal,
    decisionTrace,
    finalDbEntries: sortedDbEntries(db),
    duplicates,
    policyCalls: policy.getCallCount() - callsBefore,
  };
}

async function runMatrixSuite(policy, { verbose = false, json = false } = {}) {
  const probesPassed = verifyDirectProbes(policy);

  // Check sequential run directly against the independent static oracle (never self-referential).
  const seqRef = runSequentialReference(policy);
  assert.equal(seqRef.backend, policy.backend);
  assert.deepEqual(seqRef.committedKeys, [70], "sequential committedKeys mismatch vs oracle");
  assert.equal(seqRef.insertedTotal, 500, "sequential insertedTotal mismatch vs oracle");
  assert.equal(seqRef.deltaTotal, -25, "sequential deltaTotal mismatch vs oracle");
  assert.deepEqual(seqRef.decisionTrace, EXPECTED_FULL_TRACE, "sequential decisionTrace mismatch vs oracle");
  assert.deepEqual(seqRef.finalDbEntries, EXPECTED_FULL_DB, "sequential finalDb mismatch vs oracle");

  const configResults = [];
  let backendVerifiedCount = 0;

  for (const chunkSize of CHUNKS) {
    for (const workerCount of WORKERS) {
      for (const cancelAt of CANCELS) {
        const key = configKey(chunkSize, workerCount, cancelAt);
        const expected = EXPECTED_CONFIG_ORACLE[key];
        assert.ok(expected, `missing oracle entry for ${key}`);

        const res = await runConfig(policy, chunkSize, workerCount, cancelAt);
        assert.equal(res.backend, policy.backend, `backend mismatch in ${key}`);
        assert.equal(res.moduleSha256, policy.sha256, `module SHA-256 mismatch in ${key}`);
        backendVerifiedCount += 1;

        assert.equal(res.status, expected.status, `status mismatch in ${key}`);
        assert.equal(res.openHandles, expected.openHandles, `leaked handles in ${key}`);
        assert.equal(res.openBuffers, expected.openBuffers, `leaked buffers in ${key}`);
        assert.equal(res.duplicates, expected.duplicates, `duplicate mutation in ${key}`);
        assert.deepEqual(res.committedKeys, expected.committedKeys, `committedKeys mismatch in ${key}`);
        assert.equal(res.insertedTotal, expected.insertedTotal, `insertedTotal mismatch in ${key}`);
        assert.equal(res.deltaTotal, expected.deltaTotal, `deltaTotal mismatch in ${key}`);
        assert.deepEqual(res.decisionTrace, expected.decisionTrace, `decisionTrace mismatch in ${key}`);
        assert.deepEqual(res.finalDbEntries, expected.finalDbEntries, `finalDb mismatch in ${key}`);
        assert.ok(
          res.policyCalls >= expected.minPolicyCalls,
          `expected >= ${expected.minPolicyCalls} policy calls in ${key}, observed ${res.policyCalls}`
        );

        if (cancelAt === "none" || cancelAt === "after_commit_lost_reply") {
          assert.deepEqual(res.committedKeys, seqRef.committedKeys, `seq parity committedKeys in ${key}`);
          assert.equal(res.insertedTotal, seqRef.insertedTotal, `seq parity insertedTotal in ${key}`);
          assert.equal(res.deltaTotal, seqRef.deltaTotal, `seq parity deltaTotal in ${key}`);
          assert.deepEqual(res.decisionTrace, seqRef.decisionTrace, `seq parity decisionTrace in ${key}`);
        }

        configResults.push(res);
        if (verbose) {
          const line = `  [${String(configResults.length).padStart(2, "0")}/32] ${key} backend=${res.backend} status=${res.status} committed=[${res.committedKeys.join(",")}] inserted=${res.insertedTotal} delta=${res.deltaTotal} policy_calls=${res.policyCalls}`;
          if (json) {
            console.error(line);
          } else {
            console.log(line);
          }
        }
      }
    }
  }

  assert.equal(configResults.length, 32, "expected exactly 32 matrix configurations");
  assert.equal(backendVerifiedCount, 32, "all 32 configurations must report verified backend");
  assert.ok(policy.getCallCount() > 0, "policy backend was never called");

  return {
    backend: policy.backend,
    wasmPath: policy.wasmPath,
    wasmBytes: policy.wasmBytes,
    sha256: policy.sha256,
    probesPassed,
    probesTotal: EXPECTED_POLICY_PROBES.length,
    configsPassed: configResults.length,
    configsTotal: 32,
    backendVerifiedCount,
    totalPolicyCalls: policy.getCallCount(),
    configs: configResults,
  };
}

// --- Tiny WebAssembly binary builder for negative tests ---

function encodeUleb128(value) {
  const out = [];
  let v = value >>> 0;
  do {
    let byte = v & 0x7f;
    v >>>= 7;
    if (v !== 0) byte |= 0x80;
    out.push(byte);
  } while (v !== 0);
  return out;
}

function encodeSection(id, payload) {
  return [id, ...encodeUleb128(payload.length), ...payload];
}

function encodeStr(str) {
  const bytes = [...Buffer.from(str, "utf8")];
  return [...encodeUleb128(bytes.length), ...bytes];
}

function buildSyntheticPolicyWasm(decideBody, diffBody) {
  const magic = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
  // Type 0: (i64, i64, i32, i64) -> i32
  // Type 1: (i64, i64, i32, i64) -> i64
  const typeSection = encodeSection(1, [
    2,
    0x60, 4, 0x7e, 0x7e, 0x7f, 0x7e, 1, 0x7f,
    0x60, 4, 0x7e, 0x7e, 0x7f, 0x7e, 1, 0x7e,
  ]);
  const funcSection = encodeSection(3, [2, 0, 1]);
  const exportSection = encodeSection(7, [
    2,
    ...encodeStr("order_policy_decide_code"), 0x00, 0,
    ...encodeStr("order_policy_diff_cents"), 0x00, 1,
  ]);
  const body0 = [0x00, ...decideBody, 0x0b];
  const body1 = [0x00, ...diffBody, 0x0b];
  const codeSection = encodeSection(10, [
    2,
    ...encodeUleb128(body0.length), ...body0,
    ...encodeUleb128(body1.length), ...body1,
  ]);
  return Uint8Array.from([...magic, ...typeSection, ...funcSection, ...exportSection, ...codeSection]);
}

function runSelfSubprocess(args) {
  return spawnSync(process.execPath, [selfPath, ...args], {
    encoding: "utf8",
  });
}

async function runNegativeSelfTests(optionalValidWasmPath) {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-t02-neg-"));
  const checks = [];
  const record = (name, detail) => checks.push({ name, detail });

  try {
    // 1. Omitting all arguments must fail (no silent fallback to JS reference).
    {
      const r = runSelfSubprocess([]);
      assert.notEqual(r.status, 0, "expected no-args invocation to fail loudly");
      assert.match(r.stderr, /--wasm|--reference/i);
      record("no-args-refuses-silent-fallback", `exit=${r.status}`);
    }

    // 2. --compiled without --wasm must fail.
    {
      const r = runSelfSubprocess(["--compiled"]);
      assert.notEqual(r.status, 0, "expected --compiled without --wasm to fail");
      record("compiled-without-wasm", `exit=${r.status}`);
    }

    // 3. Conflicting flags --compiled --reference must fail.
    {
      const r = runSelfSubprocess(["--compiled", "--reference"]);
      assert.notEqual(r.status, 0, "expected --compiled --reference to fail");
      record("conflicting-compiled-and-reference", `exit=${r.status}`);
    }

    // 4. Missing WASM file must fail.
    {
      const missingPath = path.join(tmpDir, "does_not_exist.wasm");
      const r = runSelfSubprocess(["--compiled", "--wasm", missingPath]);
      assert.notEqual(r.status, 0, "expected missing WASM file to fail");
      assert.match(r.stderr, /cannot access|not found|ENOENT/i);
      record("missing-wasm-file", `exit=${r.status}`);
    }

    // 5. Malformed non-WASM bytes must fail.
    {
      const malformedPath = path.join(tmpDir, "malformed.wasm");
      fs.writeFileSync(malformedPath, "NOT_A_WASM_MODULE_PAYLOAD");
      const r = runSelfSubprocess(["--compiled", "--wasm", malformedPath]);
      assert.notEqual(r.status, 0, "expected malformed WASM file to fail");
      assert.match(r.stderr, /not a valid WebAssembly|bad magic/i);
      record("malformed-wasm-bytes", `exit=${r.status}`);
    }

    // 6. Valid minimal WASM lacking required exports must fail.
    {
      const emptyWasmPath = path.join(tmpDir, "no_exports.wasm");
      fs.writeFileSync(emptyWasmPath, Uint8Array.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]));
      const r = runSelfSubprocess(["--compiled", "--wasm", emptyWasmPath]);
      assert.notEqual(r.status, 0, "expected WASM without exports to fail");
      assert.match(r.stderr, /missing required function export.*order_policy_decide_code/);
      record("wasm-missing-required-exports", `exit=${r.status}`);
    }

    // 7. Compiled WASM with deliberately wrong decide_code (always returns Insert=1) must fail oracle.
    {
      const wrongDecidePath = path.join(tmpDir, "wrong_decide.wasm");
      const wasm = buildSyntheticPolicyWasm(
        [0x41, 0x01], // i32.const 1 (always Insert)
        [0x42, 0x00]  // i64.const 0
      );
      fs.writeFileSync(wrongDecidePath, wasm);
      const r = runSelfSubprocess(["--compiled", "--wasm", wrongDecidePath]);
      assert.notEqual(r.status, 0, "expected deliberately wrong decide_code WASM to fail oracle");
      assert.match(r.stderr, /expected decide_code=4, got 1|mismatch/i);
      record("compiled-wasm-wrong-decide-fails-oracle", `exit=${r.status}`);
    }

    // 8. Compiled WASM with exact right decide_code but deliberately wrong diff_cents (always 0) must fail oracle.
    {
      const wrongDiffPath = path.join(tmpDir, "wrong_diff.wasm");
      const correctDecideBody = [
        // if cents < 0 return 3
        0x20, 0x01, 0x42, 0x00, 0x53, 0x04, 0x40, 0x41, 0x03, 0x0f, 0x0b,
        // if !has_existing return 1
        0x20, 0x02, 0x45, 0x04, 0x40, 0x41, 0x01, 0x0f, 0x0b,
        // if existing_cents == cents return 2 else 4
        0x20, 0x03, 0x20, 0x01, 0x51, 0x04, 0x7f, 0x41, 0x02, 0x05, 0x41, 0x04, 0x0b,
      ];
      const wasm = buildSyntheticPolicyWasm(
        correctDecideBody,
        [0x42, 0x00] // i64.const 0 (wrong for ReviewConflict)
      );
      fs.writeFileSync(wrongDiffPath, wasm);
      const r = runSelfSubprocess(["--compiled", "--wasm", wrongDiffPath]);
      assert.notEqual(r.status, 0, "expected deliberately wrong diff_cents WASM to fail oracle");
      assert.match(r.stderr, /expected diff_cents=-25, got 0|mismatch/i);
      record("compiled-wasm-wrong-diff-fails-oracle", `exit=${r.status}`);
    }

    // 9. Mutated policy whose committedKeys/totals/deltas match, but maps RejectNegative(3) -> Unchanged(2),
    //    must STILL fail the independent oracle (proving a faulty policy cannot self-validate).
    {
      const ref = createReferencePolicy();
      let calls = 0;
      const subtleBugPolicy = {
        backend: "mutated-negative-check",
        wasmPath: null,
        wasmBytes: 0,
        sha256: "mutated",
        decideFn(id, cents, hasExisting, existingCents) {
          calls += 1;
          const code = ref.decideFn(id, cents, hasExisting, existingCents);
          return code === 3 ? 2 : code; // subtle bug: misclassifies RejectNegative as Unchanged
        },
        diffCentsFn(id, cents, hasExisting, existingCents) {
          calls += 1;
          return ref.diffCentsFn(id, cents, hasExisting, existingCents);
        },
        getCallCount() {
          return calls;
        },
      };
      let rejected = false;
      try {
        await runMatrixSuite(subtleBugPolicy);
      } catch (err) {
        rejected = true;
        assert.match(String(err.message), /expected decide_code=3, got 2|decisionTrace/i);
      }
      assert.ok(rejected, "mutated RejectNegative->Unchanged policy must fail independent oracle");
      record("subtle-mutated-decision-code-fails-oracle", "rejected=true");
    }

    // 10. Optional: if a valid compiled WASM path was also provided, verify truncation fails while original passes.
    if (optionalValidWasmPath) {
      const validBytes = fs.readFileSync(optionalValidWasmPath);
      const truncPath = path.join(tmpDir, "truncated.wasm");
      fs.writeFileSync(truncPath, validBytes.subarray(0, Math.min(16, validBytes.byteLength - 1)));
      const rTrunc = runSelfSubprocess(["--compiled", "--wasm", truncPath]);
      assert.notEqual(rTrunc.status, 0, "expected truncated compiled WASM to fail");
      record("truncated-compiled-wasm", `exit=${rTrunc.status}`);
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  return checks;
}

async function main() {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (err) {
    console.error(`ERROR: ${err.message}`);
    printUsage(process.stderr);
    process.exit(2);
  }

  if (opts.help) {
    printUsage(process.stdout);
    return;
  }

  if (opts.testNegative) {
    let positiveSummary = null;
    if (opts.wasmPath !== null) {
      const policy = await loadCompiledPolicy(opts.wasmPath);
      positiveSummary = await runMatrixSuite(policy, { verbose: opts.verbose, json: opts.json });
    }
    const checks = await runNegativeSelfTests(opts.wasmPath);
    if (opts.json) {
      console.log(JSON.stringify({ negativeChecksPassed: checks.length, checks, positiveSummary }, null, 2));
    } else {
      console.log(
        `bounded-failure negative self-test: ${checks.length}/${checks.length} negative checks rejected as expected (${checks.map((c) => c.name).join(", ")})`
      );
      if (positiveSummary) {
        console.log(
          `bounded-failure matrix: ${positiveSummary.configsPassed}/${positiveSummary.configsTotal} configurations passed | backend=${positiveSummary.backend} | configs_backend=${positiveSummary.backendVerifiedCount}/32 | sha256=${positiveSummary.sha256} | wasm_bytes=${positiveSummary.wasmBytes}`
        );
      }
    }
    return;
  }

  let policy;
  if (opts.reference) {
    policy = createReferencePolicy();
  } else {
    if (!opts.wasmPath) {
      console.error(
        "ERROR: compiled mode requires --wasm <path>; refusing silent JS fallback (pass --reference explicitly for standalone JS reference mode)."
      );
      printUsage(process.stderr);
      process.exit(2);
    }
    policy = await loadCompiledPolicy(opts.wasmPath);
  }

  const summary = await runMatrixSuite(policy, { verbose: opts.verbose, json: opts.json });
  if (opts.json) {
    console.log(JSON.stringify(summary, null, 2));
  } else {
    console.log(
      `bounded-failure matrix: ${summary.configsPassed}/${summary.configsTotal} configurations passed | probes=${summary.probesPassed}/${summary.probesTotal} | backend=${summary.backend} | configs_backend=${summary.backendVerifiedCount}/32 | sha256=${summary.sha256} | wasm_bytes=${summary.wasmBytes} | policy_calls=${summary.totalPolicyCalls}`
    );
  }
}

try {
  await main();
} catch (err) {
  console.error(`FAIL: ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
}
