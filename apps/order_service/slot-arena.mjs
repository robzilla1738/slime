// Pre-allocated SharedArrayBuffer arena for zero-clone IPC between the HTTP
// isolate and the SQLite writer worker. Batch ownership strictly alternates:
// HTTP owns slots while waiting/reading replies; writer owns dispatched slots
// from postMessage(count) until it replies with count.
import { Problem } from "./importer.mjs";

export const OP_IMPORT = 0;
export const OP_GET_ORDER = 1;
export const OP_GET_REQUEST = 2;

const SLOT_STRIDE = 8192;
const OFF_CANCELLED = 0;
const OFF_OP = 4;
const OFF_DEADLINE = 8;
const OFF_KEY_LEN = 16;
const OFF_ROW_COUNT = 20;
const OFF_STATUS = 24;
const OFF_REPLY_LEN = 28;
const OFF_KEY = 32;        // 64 B: req_id (<=64 ASCII) or order_id (<=20 ASCII digits)
const OFF_HASH = 96;       // 64 B: lowercase SHA-256 hex
const OFF_ROWS = 160;      // 256 * 16 B = 4096 B: (id: u64, cents: i64)
const OFF_REPLY = 4256;    // 3936 B: UTF-8 JSON reply body
export const MAX_REPLY_BYTES = SLOT_STRIDE - OFF_REPLY;

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8");

export function createSlotBuffer(capacity) {
  if (!Number.isSafeInteger(capacity) || capacity < 1) {
    throw new RangeError("invalid queue capacity");
  }
  const ringBytes = Math.ceil((capacity * 4) / 8) * 8;
  return new SharedArrayBuffer(ringBytes + capacity * SLOT_STRIDE);
}

export function attachSlotArena(sab, capacity) {
  const ringBytes = Math.ceil((capacity * 4) / 8) * 8;
  const ring = new Int32Array(sab, 0, capacity);
  const bytes = new Uint8Array(sab);
  const view = new DataView(sab);
  const i32 = new Int32Array(sab);
  const slotBase = slot => ringBytes + slot * SLOT_STRIDE;

  function writeAscii(offset, maxLen, text) {
    if (text.length > maxLen) throw new RangeError("slot field overflow");
    for (let i = 0; i < text.length; i++) bytes[offset + i] = text.charCodeAt(i);
    return text.length;
  }

  function readAscii(offset, length) {
    let text = "";
    for (let i = 0; i < length; i++) text += String.fromCharCode(bytes[offset + i]);
    return text;
  }

  return {
    sab,
    capacity,
    ring,
    resetCancel(slot) {
      Atomics.store(i32, (slotBase(slot) + OFF_CANCELLED) >> 2, 0);
    },
    cancel(slot) {
      Atomics.store(i32, (slotBase(slot) + OFF_CANCELLED) >> 2, 1);
    },
    isCancelled(slot) {
      return Atomics.load(i32, (slotBase(slot) + OFF_CANCELLED) >> 2) !== 0;
    },
    cancelledWord(slot) {
      return { i32, index: (slotBase(slot) + OFF_CANCELLED) >> 2 };
    },
    writeLookup(slot, op, key, deadline) {
      const base = slotBase(slot);
      view.setUint32(base + OFF_OP, op, true);
      view.setFloat64(base + OFF_DEADLINE, deadline, true);
      view.setUint32(base + OFF_KEY_LEN, writeAscii(base + OFF_KEY, 64, key), true);
      view.setUint32(base + OFF_ROW_COUNT, 0, true);
    },
    beginImport(slot, reqId, deadline) {
      const base = slotBase(slot);
      view.setUint32(base + OFF_OP, OP_IMPORT, true);
      view.setFloat64(base + OFF_DEADLINE, deadline, true);
      view.setUint32(base + OFF_KEY_LEN, writeAscii(base + OFF_KEY, 64, reqId), true);
    },
    writeRow(slot, index, id, cents) {
      const off = slotBase(slot) + OFF_ROWS + index * 16;
      view.setBigUint64(off, id, true);
      view.setBigInt64(off + 8, cents, true);
    },
    finishImport(slot, rowCount, hashHex) {
      const base = slotBase(slot);
      view.setUint32(base + OFF_ROW_COUNT, rowCount, true);
      writeAscii(base + OFF_HASH, 64, hashHex);
    },
    readJobHeaderInto(slot, out) {
      const base = slotBase(slot);
      const op = view.getUint32(base + OFF_OP, true);
      const keyLen = view.getUint32(base + OFF_KEY_LEN, true);
      out.op = op;
      out.deadline = view.getFloat64(base + OFF_DEADLINE, true);
      out.key = readAscii(base + OFF_KEY, keyLen);
      out.base = base;
      if (op !== OP_IMPORT) {
        out.hash = "";
        out.rowCount = 0;
      } else {
        out.rowCount = view.getUint32(base + OFF_ROW_COUNT, true);
        out.hash = readAscii(base + OFF_HASH, 64);
      }
      return out;
    },
    rowId(base, index) {
      return view.getBigUint64(base + OFF_ROWS + index * 16, true);
    },
    rowCents(base, index) {
      return view.getBigInt64(base + OFF_ROWS + index * 16 + 8, true);
    },
    writeReply(slot, status, text) {
      const base = slotBase(slot);
      const offset = base + OFF_REPLY;
      const len = text.length;
      if (len > MAX_REPLY_BYTES) throw new Problem(500, "internal");
      let written = len;
      for (let i = 0; i < len; i++) {
        const code = text.charCodeAt(i);
        if (code >= 128) {
          const result = encoder.encodeInto(text, bytes.subarray(offset, offset + MAX_REPLY_BYTES));
          if (result.read < len) throw new Problem(500, "internal");
          written = result.written;
          break;
        }
        bytes[offset + i] = code;
      }
      view.setInt32(base + OFF_STATUS, status, true);
      view.setUint32(base + OFF_REPLY_LEN, written, true);
    },
    readReply(slot) {
      const base = slotBase(slot);
      const status = view.getInt32(base + OFF_STATUS, true);
      const len = view.getUint32(base + OFF_REPLY_LEN, true);
      const body = decoder.decode(bytes.subarray(base + OFF_REPLY, base + OFF_REPLY + len));
      return { status, body };
    },
  };
}
