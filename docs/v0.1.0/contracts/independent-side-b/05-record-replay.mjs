// Independent Side B for 05-record-format-2 (slime.record v2): binary replayer.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const MAGIC = Buffer.from("SLMREC02", "ascii");
const FIDELITY = { 0: "exact", 1: "local_fast_math", 2: "boundary_tainted" };
const KIND_IDS = new Map([
  [1, "CapCall"], [2, "FsMetaRef"], [3, "Cancel"], [4, "RequestStart"],
  [5, "TxPrestate"], [6, "TxCommitIntent"], [7, "TxOutcome"], [8, "ResponseSent"],
  [9, "ClientDisconnect"], [10, "RecordGap"], [11, "HandleOpen"], [12, "HandleClose"],
  [16, "ChanSend"], [17, "ChanRecv"], [18, "LockAcquire"], [19, "LockRelease"],
  [20, "AtomicLoad"], [21, "AtomicStore"], [22, "ChanClose"], [23, "ChanTrySend"],
  [24, "ChanWait"], [25, "ChanWake"], [26, "ChanTimeout"], [27, "ChanCancel"],
  [28, "TaskPark"], [29, "TaskResume"],
]);
const SAFE_MAX = 9007199254740991;

function cmpCodePoints(a, b) {
  const ai = Array.from(a);
  const bi = Array.from(b);
  const n = Math.min(ai.length, bi.length);
  for (let i = 0; i < n; i++) {
    const x = ai[i].codePointAt(0);
    const y = bi[i].codePointAt(0);
    if (x !== y) return x < y ? -1 : 1;
  }
  return ai.length === bi.length ? 0 : ai.length < bi.length ? -1 : 1;
}

function canon(v) {
  if (v === null) return "null";
  if (typeof v === "bigint") return v.toString();
  if (typeof v === "number") {
    if (!Number.isFinite(v)) throw new Error("non-finite number");
    return JSON.stringify(v);
  }
  if (typeof v === "boolean") return v ? "true" : "false";
  if (typeof v === "string") return JSON.stringify(v);
  if (Array.isArray(v)) return "[" + v.map(canon).join(",") + "]";
  if (typeof v === "object") {
    const keys = Object.keys(v).filter((k) => v[k] !== undefined).sort(cmpCodePoints);
    return "{" + keys.map((k) => JSON.stringify(k) + ":" + canon(v[k])).join(",") + "}";
  }
  throw new Error("unsupported value");
}

function fail(code, message) {
  process.stdout.write(canon({ error: { code, message } }));
  process.exit(2);
}

function isObj(v) {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

function fnv1a64(buf, end) {
  let h = 14695981039346656037n;
  const mask = (1n << 64n) - 1n;
  for (let i = 0; i < end; i++) {
    h ^= BigInt(buf[i]);
    h = (h * 1099511628211n) & mask;
  }
  return h;
}

function decodeUtf8(buf, code, what) {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(buf);
  } catch {
    fail(code, `${what}: invalid UTF-8`);
  }
}

function parseFrame(raw) {
  if (raw.length < 16) fail("E_CONTRACT_TRUNCATED", "binary frame shorter than header");
  const payloadLen = raw.readUInt32LE(12);
  if (raw.length !== 24 + payloadLen) {
    fail("E_CONTRACT_TRUNCATED", "binary frame length does not match payload length");
  }
  if (!raw.subarray(0, 8).equals(MAGIC)) fail("E_CONTRACT_ID", "bad binary magic");
  const version = raw.readUInt16LE(8);
  if (version !== 2) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 2");
  const flags = raw.readUInt16LE(10);
  if (flags !== 0) fail("E_CONTRACT_ENCODING", "binary frame flags must be zero");
  const stored = raw.readBigUInt64LE(16 + payloadLen);
  const computed = fnv1a64(raw, 16 + payloadLen);
  if (stored !== computed) fail("E_CONTRACT_CHECKSUM", "binary checksum mismatch");
  return raw.subarray(16, 16 + payloadLen);
}

function makeReader(buf) {
  let pos = 0;
  const need = (n) => {
    if (n < 0 || pos + n > buf.length) fail("E_RECORD_STRUCTURE", "payload truncated");
  };
  return {
    u8() {
      need(1);
      const v = buf[pos];
      pos += 1;
      return v;
    },
    u16() {
      need(2);
      const v = buf.readUInt16LE(pos);
      pos += 2;
      return v;
    },
    u32() {
      need(4);
      const v = buf.readUInt32LE(pos);
      pos += 4;
      return v;
    },
    u64() {
      need(8);
      const v = buf.readBigUInt64LE(pos);
      pos += 8;
      return v;
    },
    bytes(n) {
      need(n);
      const v = buf.subarray(pos, pos + n);
      pos += n;
      return v;
    },
    str(what) {
      const len = this.u32();
      const bytes = this.bytes(len);
      return decodeUtf8(bytes, "E_RECORD_STRUCTURE", what);
    },
    remaining() {
      return buf.length - pos;
    },
  };
}

function checkJsonPayloadValue(v) {
  if (v === null) return;
  if (typeof v === "boolean" || typeof v === "string") return;
  if (typeof v === "number") {
    if (!Number.isInteger(v) || Math.abs(v) > SAFE_MAX) {
      fail("E_RECORD_PAYLOAD", "event payload numbers must be exact safe integers");
    }
    return;
  }
  if (Array.isArray(v)) {
    for (const item of v) checkJsonPayloadValue(item);
    return;
  }
  if (isObj(v)) {
    for (const key of Object.keys(v)) checkJsonPayloadValue(v[key]);
    return;
  }
  fail("E_RECORD_PAYLOAD", "unsupported event payload value");
}

function parseEventPayload(bytes) {
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    fail("E_RECORD_PAYLOAD", "event payload is not UTF-8");
  }
  let obj;
  try {
    obj = JSON.parse(text);
  } catch {
    fail("E_RECORD_PAYLOAD", "event payload is not JSON");
  }
  if (!isObj(obj)) fail("E_RECORD_PAYLOAD", "event payload must be a JSON object");
  let re;
  try {
    re = Buffer.from(canon(obj), "utf8");
  } catch {
    fail("E_RECORD_PAYLOAD", "event payload contains unsupported values");
  }
  if (re.compare(bytes) !== 0) {
    fail("E_RECORD_PAYLOAD", "event payload bytes are not canonical JSON");
  }
  checkJsonPayloadValue(obj);
  return obj;
}

function main() {
  const raw = fs.readFileSync(0);
  const payloadBytes = parseFrame(raw);
  const r = makeReader(payloadBytes);

  const runId = r.str("run.id");
  if (runId.length === 0) fail("E_RECORD_STRUCTURE", "run.id must be non-empty");
  const fid = r.u8();
  if (!(fid in FIDELITY)) fail("E_RECORD_STRUCTURE", "unknown fidelity code");
  const fidelity = FIDELITY[fid];
  const profile = r.str("profile");
  if (profile.length === 0) fail("E_RECORD_STRUCTURE", "profile must be non-empty");

  const eventCount = r.u32();
  if (eventCount > r.remaining() + 1) {
    // Each event needs at least 30 payload bytes; guard against absurd counts.
    if (eventCount > payloadBytes.length) fail("E_RECORD_STRUCTURE", "event count exceeds payload");
  }
  const events = [];
  let expectedSeq = 1n;
  let prevTick = null;
  for (let i = 0; i < eventCount; i++) {
    const seq = r.u64();
    const tick = r.u64();
    const task = r.u64();
    const kindId = r.u16();
    const plen = r.u32();
    const pbytes = r.bytes(plen);
    if (seq !== expectedSeq) fail("E_RECORD_SEQUENCE", "event seq must start at 1 and increase by 1");
    expectedSeq += 1n;
    if (prevTick !== null && tick < prevTick) fail("E_RECORD_SEQUENCE", "event tick must be non-decreasing");
    prevTick = tick;
    if (task < 1n) fail("E_RECORD_STRUCTURE", "event task must be >= 1");
    const kind = KIND_IDS.get(kindId);
    if (!kind) fail("E_RECORD_KIND", `unknown event kind ${kindId}`);
    const payload = parseEventPayload(pbytes);
    events.push({ seq, tick, task, kind, payload });
  }
  if (r.remaining() !== 0) fail("E_RECORD_STRUCTURE", "trailing bytes after last event");

  const envelope = {
    contract: "slime.record",
    encoding: "binary",
    version: 2,
    payload: {
      run: { id: runId, fidelity, profile },
      events,
    },
  };
  process.stdout.write(canon(envelope));
}

main();
