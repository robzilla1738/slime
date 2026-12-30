#!/usr/bin/env node
/**
 * Browser / Node consumer fixture for the compiled `order_policy.wasm` library.
 * Usage: node apps/slime_importer/clients/web_client.mjs <path-to-order_policy.wasm>
 */
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const hostPath = path.resolve(here, "../../../runtime/slime-rt-web/slime_host.mjs");
const { loadSlimeWasm } = await import(pathToFileURL(hostPath).href);

const wasmPath = process.argv[2];
if (!wasmPath) {
  console.error("usage: web_client.mjs <order_policy.wasm>");
  process.exit(2);
}

const rawBytes = fs.readFileSync(wasmPath);
const sha256 = crypto.createHash("sha256").update(rawBytes).digest("hex");
const host = await loadSlimeWasm(rawBytes);
assert.equal(typeof host.exports.order_policy_decide_code, "function");
assert.equal(typeof host.exports.order_policy_diff_cents, "function");

// ID 70: Insert (1), 0 delta
assert.equal(host.exports.order_policy_decide_code(70n, 500n, 0, 0n), 1);
assert.equal(host.exports.order_policy_diff_cents(70n, 500n, 0, 0n), 0n);
// ID 71: ReviewConflict (4), -25 delta vs legacy Replace
assert.equal(host.exports.order_policy_decide_code(71n, 1275n, 1, 1250n), 4);
assert.equal(host.exports.order_policy_diff_cents(71n, 1275n, 1, 1250n), -25n);
// ID 72: Unchanged (2), 0 delta
assert.equal(host.exports.order_policy_decide_code(72n, 900n, 1, 900n), 2);
assert.equal(host.exports.order_policy_diff_cents(72n, 900n, 1, 900n), 0n);
// ID 73: RejectNegative (3), 0 delta
assert.equal(host.exports.order_policy_decide_code(73n, -50n, 0, 0n), 3);
assert.equal(host.exports.order_policy_diff_cents(73n, -50n, 0, 0n), 0n);

console.log(
  `order_policy web client: ok (backend=compiled-wasm, ${host.rawBytes.byteLength} B raw, sha256=${sha256})`
);
