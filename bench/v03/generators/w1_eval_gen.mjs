#!/usr/bin/env node
// Deterministic streaming W1 JSONL log generator for evaluation inputs.
// Uses xorshift32 from a nonzero u32 seed and constant memory regardless of size.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { xorshift32 } from "../oracles/oracles.mjs";

export const W1_DEFAULT_TARGET_BYTES = 1073741824; // 1 GiB
const LEVELS = ["DEBUG", "INFO", "WARN", "ERROR"];
const COMPONENTS = ["net", "auth", "db", "worker", "storage", "api"];
const MESSAGES = [
  "listener started",
  "token near expiry: café-α",
  "retry committed ✓",
  "keepalive ping",
  "rejected invalid signature",
  "queue watermark 80%",
  "short read at offset 4096 — 🚀",
  "batch flushed cleanly",
];
const MALFORMED = [
  '{"ts_ms": 1250, "level": "ERROR", "component": "db", "msg": "broken json',
  'not-json-at-all',
  '{"ts_ms": -5, "level": "WARN", "component": "bad", "msg": "negative timestamp"}',
  '{"ts_ms": 1000, "level": "BOGUS", "component": "net", "msg": "unknown level"}',
];

function nextLine(rngState, seq) {
  let rng = xorshift32(rngState);
  const bucket = rng % 100;
  let line;
  if (bucket < 2) {
    line = "";
  } else if (bucket < 7) {
    rng = xorshift32(rng);
    line = MALFORMED[rng % MALFORMED.length];
  } else {
    rng = xorshift32(rng);
    const level = LEVELS[rng % LEVELS.length];
    rng = xorshift32(rng);
    const component = COMPONENTS[rng % COMPONENTS.length];
    rng = xorshift32(rng);
    const msg = MESSAGES[rng % MESSAGES.length];
    rng = xorshift32(rng);
    const ts_ms = 1_700_000_000_000 + seq * 7 + (rng % 5);
    line = JSON.stringify({ ts_ms, level, component, msg });
  }
  const ending = seq % 11 === 0 ? "\r\n" : "\n";
  return { rng, text: line + ending };
}

/**
 * Generates exactly `targetBytes` of deterministic UTF-8 JSONL data into `onChunk(Buffer)`.
 * Keeps O(1) memory and ends cleanly with `\n` whenever `targetBytes >= 1`.
 */
export function generateW1EvalStream(seed, targetBytes, onChunk) {
  if (!Number.isInteger(seed) || seed <= 0 || seed >= 2 ** 32) {
    throw new Error(`W1 seed must be a nonzero u32, got ${seed}`);
  }
  if (!Number.isSafeInteger(targetBytes) || targetBytes < 1) {
    throw new Error(`W1 targetBytes must be a positive safe integer, got ${targetBytes}`);
  }
  const hash = crypto.createHash("sha256");
  const flushLimit = 64 * 1024;
  let parts = [];
  let buffered = 0;
  let written = 0;
  let seq = 0;
  let rng = seed >>> 0;

  const flush = () => {
    if (buffered === 0) return;
    const chunk = Buffer.concat(parts, buffered);
    hash.update(chunk);
    onChunk(chunk);
    parts = [];
    buffered = 0;
  };

  while (written < targetBytes) {
    const remaining = targetBytes - written;
    const generated = nextLine(rng, seq);
    rng = generated.rng;
    seq += 1;
    let buf = Buffer.from(generated.text, "utf8");
    if (buf.length > remaining) {
      // Finish with exact-length valid blank lines (or one padded valid record if large enough).
      const prefix = '{"ts_ms":1700000000000,"level":"DEBUG","component":"pad","msg":"';
      const suffix = '"}\n';
      const overhead = Buffer.byteLength(prefix + suffix, "utf8");
      buf = remaining >= overhead
        ? Buffer.from(prefix + "x".repeat(remaining - overhead) + suffix, "utf8")
        : Buffer.alloc(remaining, 0x0a);
    }
    parts.push(buf);
    buffered += buf.length;
    written += buf.length;
    if (buffered >= flushLimit) flush();
  }
  flush();
  return { seed: seed >>> 0, bytes: written, lines: seq, sha256: hash.digest("hex") };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [seedArg, outArg, bytesArg] = process.argv.slice(2);
  if (!seedArg || !outArg) {
    console.error("usage: node bench/v03/generators/w1_eval_gen.mjs <seed_u32> <out_path> [bytes]");
    process.exit(2);
  }
  const seed = Number(seedArg);
  const targetBytes = bytesArg ? Number(bytesArg) : W1_DEFAULT_TARGET_BYTES;
  const outPath = path.resolve(outArg);
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  const fd = fs.openSync(outPath, "wx");
  try {
    const meta = generateW1EvalStream(seed, targetBytes, (chunk) => {
      let off = 0;
      while (off < chunk.length) off += fs.writeSync(fd, chunk, off, chunk.length - off);
    });
    console.log(JSON.stringify(meta));
  } finally {
    fs.closeSync(fd);
  }
}
