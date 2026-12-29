#!/usr/bin/env node
// Side B for contract 05: validates and decodes an SLMREC02 frame to its canonical logical envelope.
import fs from "node:fs";

const MAGIC = Buffer.from("SLMREC02", "ascii");
const VERSION = 2;
const KINDS = new Map([
  [1, "CapCall"], [2, "FsMetaRef"], [3, "Cancel"], [4, "RequestStart"], [5, "TxPrestate"],
  [6, "TxCommitIntent"], [7, "TxOutcome"], [8, "ResponseSent"], [9, "ClientDisconnect"],
  [10, "RecordGap"], [11, "HandleOpen"], [12, "HandleClose"], [16, "ChanSend"],
  [17, "ChanRecv"], [18, "LockAcquire"], [19, "LockRelease"], [20, "AtomicLoad"],
  [21, "AtomicStore"], [22, "ChanClose"], [23, "ChanTrySend"], [24, "ChanWait"],
  [25, "ChanWake"], [26, "ChanTimeout"], [27, "ChanCancel"], [28, "TaskPark"], [29, "TaskResume"],
]);
const FIDELITY = ["exact", "local_fast_math", "boundary_tainted"];

function canon(v) {
  if (v === null || typeof v === "boolean" || typeof v === "number" || typeof v === "string") {
    return JSON.stringify(v);
  }
  if (Array.isArray(v)) return "[" + v.map(canon).join(",") + "]";
  const keys = Object.keys(v).sort();
  return "{" + keys.map((k) => JSON.stringify(k) + ":" + canon(v[k])).join(",") + "}";
}

function fail(code, message) {
  fs.writeSync(1, canon({error: {code, message}}));
  process.exit(2);
}

function fnv1a64(buf) {
  let h = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = (1n << 64n) - 1n;
  for (const byte of buf) {
    h ^= BigInt(byte);
    h = (h * prime) & mask;
  }
  return h;
}

class Cursor {
  constructor(buf) {
    this.buf = buf;
    this.pos = 0;
  }
  take(n) {
    if (n < 0 || this.pos + n > this.buf.length) {
      fail("E_RECORD_STRUCTURE", "truncated record payload");
    }
    const out = this.buf.subarray(this.pos, this.pos + n);
    this.pos += n;
    return out;
  }
  u8() { return this.take(1)[0]; }
  u16() { const v = this.take(2).readUInt16LE(0); return v; }
  u32() { return this.take(4).readUInt32LE(0); }
  u64() { return this.take(8).readBigUInt64LE(0); }
  str() {
    const len = this.u32();
    const raw = this.take(len);
    try {
      return new TextDecoder("utf-8", {fatal: true}).decode(raw);
    } catch (exc) {
      fail("E_RECORD_STRUCTURE", "invalid UTF-8 in record string");
    }
  }
}

function checkJsonValue(value, what) {
  if (value === null || typeof value === "boolean" || typeof value === "string") return;
  if (typeof value === "number") {
    if (!Number.isSafeInteger(value)) {
      fail("E_RECORD_PAYLOAD", `${what}: payload numbers must be exact integers (no floats)`);
    }
    return;
  }
  if (Array.isArray(value)) {
    value.forEach((item, idx) => checkJsonValue(item, `${what}[${idx}]`));
    return;
  }
  if (typeof value === "object") {
    for (const [key, item] of Object.entries(value)) checkJsonValue(item, `${what}.${key}`);
    return;
  }
  fail("E_RECORD_PAYLOAD", `${what}: unsupported JSON value`);
}

function parseCanonicalObject(raw, what) {
  const text = new TextDecoder("utf-8", {fatal: true}).decode(raw);
  let obj;
  try {
    obj = JSON.parse(text);
  } catch (exc) {
    fail("E_RECORD_PAYLOAD", `${what}: invalid JSON payload: ${exc.message}`);
  }
  if (canon(obj) !== text) fail("E_RECORD_PAYLOAD", `${what}: payload is not canonical JSON`);
  if (obj === null || typeof obj !== "object" || Array.isArray(obj)) {
    fail("E_RECORD_PAYLOAD", `${what}: payload must be an object`);
  }
  checkJsonValue(obj, what);
  return obj;
}

function main() {
  const wire = fs.readFileSync(0);
  if (wire.length < 24) fail("E_CONTRACT_TRUNCATED", "frame shorter than 24 bytes");
  if (!wire.subarray(0, 8).equals(MAGIC)) fail("E_CONTRACT_ID", "bad SLMREC02 magic");
  const version = wire.readUInt16LE(8);
  if (version !== VERSION) fail("E_CONTRACT_VERSION", `unsupported version ${version}; expected ${VERSION}`);
  const flags = wire.readUInt16LE(10);
  if (flags !== 0) fail("E_CONTRACT_ENCODING", `unsupported frame flags ${flags}`);
  const payloadLen = wire.readUInt32LE(12);
  if (wire.length !== 16 + payloadLen + 8) {
    fail("E_CONTRACT_TRUNCATED", `frame length ${wire.length} does not match payload length ${payloadLen}`);
  }
  const stored = wire.readBigUInt64LE(16 + payloadLen);
  const computed = fnv1a64(wire.subarray(0, 16 + payloadLen));
  if (stored !== computed) fail("E_CONTRACT_CHECKSUM", "frame checksum mismatch");

  const cur = new Cursor(wire.subarray(16, 16 + payloadLen));
  const id = cur.str();
  if (id.length === 0) fail("E_RECORD_STRUCTURE", "run.id must be non-empty");
  const fidelityByte = cur.u8();
  if (fidelityByte >= FIDELITY.length) fail("E_RECORD_STRUCTURE", `unknown fidelity ${fidelityByte}`);
  const profile = cur.str();
  if (profile.length === 0) fail("E_RECORD_STRUCTURE", "run.profile must be non-empty");
  const count = cur.u32();
  if (count > 1000000) fail("E_RECORD_STRUCTURE", "event count exceeds stub limit");
  const events = [];
  let previousTick = -1n;
  for (let idx = 0; idx < count; idx++) {
    const seq = cur.u64();
    const tick = cur.u64();
    const task = cur.u64();
    const kindId = cur.u16();
    const payloadLenEvent = cur.u32();
    const rawPayload = cur.take(payloadLenEvent);
    if (seq !== BigInt(idx + 1)) {
      fail("E_RECORD_SEQUENCE", `event ${idx}: seq ${seq} must equal ${idx + 1}`);
    }
    if (previousTick >= 0n && tick < previousTick) {
      fail("E_RECORD_SEQUENCE", `event ${idx}: tick went backwards`);
    }
    previousTick = tick;
    if (task < 1n) fail("E_RECORD_STRUCTURE", `event ${idx}: task must be >= 1`);
    const kind = KINDS.get(kindId);
    if (!kind) fail("E_RECORD_KIND", `event ${idx}: unknown kind id ${kindId}`);
    const payload = parseCanonicalObject(rawPayload, `event ${idx}`);
    events.push({
      seq: Number(seq),
      tick: Number(tick),
      task: Number(task),
      kind,
      payload,
    });
    for (const [name, value] of [["seq", seq], ["tick", tick], ["task", task]]) {
      if (value > 9007199254740991n) fail("E_RECORD_STRUCTURE", `${name} exceeds exact JSON integer range`);
    }
  }
  if (cur.pos !== payloadLen) fail("E_RECORD_STRUCTURE", "trailing bytes inside record payload");
  fs.writeSync(1, canon({
    contract: "slime.record",
    encoding: "binary",
    version: 2,
    payload: {
      run: {id, fidelity: FIDELITY[fidelityByte], profile},
      events,
    },
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
