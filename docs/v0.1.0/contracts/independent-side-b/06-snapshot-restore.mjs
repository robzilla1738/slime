// Independent Side B for 06-snapshot-format (slime.snapshot v1): restorer.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const MAGIC = Buffer.from("SLMSNP01", "ascii");
const COL_TYPES = ["i32", "i64", "u32", "u64", "f32", "f64", "bool"];
const MAX_COUNT = 1000000;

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

function fnv1a64(buf, end) {
  let h = 14695981039346656037n;
  const mask = (1n << 64n) - 1n;
  for (let i = 0; i < end; i++) {
    h ^= BigInt(buf[i]);
    h = (h * 1099511628211n) & mask;
  }
  return h;
}

function parseFrame(raw) {
  if (raw.length < 16) fail("E_CONTRACT_TRUNCATED", "binary frame shorter than header");
  const payloadLen = raw.readUInt32LE(12);
  if (raw.length !== 24 + payloadLen) {
    fail("E_CONTRACT_TRUNCATED", "binary frame length does not match payload length");
  }
  if (!raw.subarray(0, 8).equals(MAGIC)) fail("E_CONTRACT_ID", "bad binary magic");
  const version = raw.readUInt16LE(8);
  if (version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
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
    if (n < 0 || pos + n > buf.length) fail("E_SNAPSHOT_STRUCTURE", "payload truncated");
  };
  return {
    u8() {
      need(1);
      const v = buf[pos];
      pos += 1;
      return v;
    },
    u32() {
      need(4);
      const v = buf.readUInt32LE(pos);
      pos += 4;
      return v;
    },
    i32() {
      need(4);
      const v = buf.readInt32LE(pos);
      pos += 4;
      return v;
    },
    u64() {
      need(8);
      const v = buf.readBigUInt64LE(pos);
      pos += 8;
      return v;
    },
    i64() {
      need(8);
      const v = buf.readBigInt64LE(pos);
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
      try {
        return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      } catch {
        fail("E_SNAPSHOT_STRUCTURE", `${what}: invalid UTF-8`);
      }
    },
    remaining() {
      return buf.length - pos;
    },
  };
}

function bits32(v) {
  return "0x" + (v >>> 0).toString(16).padStart(8, "0");
}

function bits64(v) {
  return "0x" + v.toString(16).padStart(16, "0");
}

function readValue(r, depth) {
  if (depth > 256) fail("E_SNAPSHOT_STRUCTURE", "value nesting exceeds 256");
  const tag = r.u8();
  switch (tag) {
    case 0:
      return { kind: "unit" };
    case 1: {
      const b = r.u8();
      if (b !== 0 && b !== 1) fail("E_SNAPSHOT_RANGE", "bool byte must be 0 or 1");
      return { kind: "bool", value: b === 1 };
    }
    case 2:
      return { kind: "i32", value: r.i32() };
    case 3:
      return { kind: "i64", value: r.i64().toString() };
    case 4:
      return { kind: "u32", value: r.u32() };
    case 5:
      return { kind: "u64", value: r.u64().toString() };
    case 6:
      return { kind: "f32", bits: bits32(r.u32()) };
    case 7:
      return { kind: "f64", bits: bits64(r.u64()) };
    case 8:
      return { kind: "string", value: r.str("string value") };
    case 9:
    case 10:
    case 11:
    case 12: {
      const sizes = { 9: ["vec2", 2], 10: ["vec3", 3], 11: ["vec4", 4], 12: ["mat4", 16] };
      const [name, n] = sizes[tag];
      const bits = [];
      for (let i = 0; i < n; i++) bits.push(bits32(r.u32()));
      return { kind: name, bits };
    }
    case 13: {
      const count = r.u32();
      if (count > MAX_COUNT) fail("E_SNAPSHOT_STRUCTURE", "array count too large");
      const items = [];
      for (let i = 0; i < count; i++) items.push(readValue(r, depth + 1));
      return { kind: "array", items };
    }
    case 14: {
      const count = r.u32();
      if (count > MAX_COUNT) fail("E_SNAPSHOT_STRUCTURE", "struct field count too large");
      const fields = [];
      for (let i = 0; i < count; i++) {
        const name = r.str("struct field name");
        if (name.length === 0) fail("E_SNAPSHOT_STRUCTURE", "struct field name must be non-empty");
        const value = readValue(r, depth + 1);
        fields.push({ name, value });
      }
      return { kind: "struct", fields };
    }
    default:
      fail("E_SNAPSHOT_STRUCTURE", `unknown value tag ${tag}`);
  }
}

function validateValueCanonical(v) {
  if (v.kind === "struct") {
    for (let i = 1; i < v.fields.length; i++) {
      if (cmpCodePoints(v.fields[i - 1].name, v.fields[i].name) >= 0) {
        fail("E_SNAPSHOT_CANONICAL", "struct fields must be strictly sorted by unique name");
      }
    }
    for (const f of v.fields) validateValueCanonical(f.value);
  } else if (v.kind === "array") {
    for (const item of v.items) validateValueCanonical(item);
  }
}

function main() {
  const raw = fs.readFileSync(0);
  const payloadBytes = parseFrame(raw);
  const r = makeReader(payloadBytes);

  const worldType = r.str("world_type");
  if (worldType.length === 0) fail("E_SNAPSHOT_STRUCTURE", "world_type must be non-empty");
  const value = readValue(r, 0);
  validateValueCanonical(value);

  const tableCount = r.u32();
  if (tableCount > MAX_COUNT) fail("E_SNAPSHOT_STRUCTURE", "table count too large");
  const tables = [];
  for (let ti = 0; ti < tableCount; ti++) {
    const name = r.str("table name");
    if (name.length === 0) fail("E_SNAPSHOT_STRUCTURE", "table name must be non-empty");
    const colCount = r.u32();
    if (colCount === 0 || colCount > MAX_COUNT) {
      fail("E_SNAPSHOT_STRUCTURE", "table must have at least one column");
    }
    const columns = [];
    for (let ci = 0; ci < colCount; ci++) {
      const cname = r.str("column name");
      if (cname.length === 0) fail("E_SNAPSHOT_STRUCTURE", "column name must be non-empty");
      const typeCode = r.u8();
      if (typeCode >= COL_TYPES.length) fail("E_SNAPSHOT_STRUCTURE", "unknown column type code");
      const ty = COL_TYPES[typeCode];
      const cellCount = r.u32();
      if (cellCount > MAX_COUNT) fail("E_SNAPSHOT_STRUCTURE", "cell count too large");
      const cells = [];
      for (let i = 0; i < cellCount; i++) cells.push(readValue(r, 0));
      columns.push({ name: cname, ty, cells });
    }
    const genCount = r.u32();
    if (genCount > MAX_COUNT) fail("E_SNAPSHOT_STRUCTURE", "generation count too large");
    const generations = [];
    for (let i = 0; i < genCount; i++) generations.push(r.u32());
    const freeCount = r.u32();
    if (freeCount > MAX_COUNT) fail("E_SNAPSHOT_STRUCTURE", "free-list count too large");
    const freeList = [];
    for (let i = 0; i < freeCount; i++) freeList.push(r.u32());
    tables.push({ name, columns, generations, free_list: freeList });
  }
  if (r.remaining() !== 0) fail("E_SNAPSHOT_STRUCTURE", "trailing bytes in snapshot payload");

  // Canonical ordering: tables and columns strictly sorted by unique name.
  for (let i = 1; i < tables.length; i++) {
    if (cmpCodePoints(tables[i - 1].name, tables[i].name) >= 0) {
      fail("E_SNAPSHOT_CANONICAL", "tables must be strictly sorted by unique name");
    }
  }
  for (const table of tables) {
    for (let i = 1; i < table.columns.length; i++) {
      if (cmpCodePoints(table.columns[i - 1].name, table.columns[i].name) >= 0) {
        fail("E_SNAPSHOT_CANONICAL", "columns must be strictly sorted by unique name");
      }
    }
    const cellCount = table.columns[0].cells.length;
    for (const col of table.columns) {
      if (col.cells.length !== cellCount) {
        fail("E_SNAPSHOT_TABLE", "columns in a table must have the same cell count");
      }
      for (const cell of col.cells) {
        if (cell.kind !== col.ty) {
          fail("E_SNAPSHOT_TABLE", "cell kind must match its column type");
        }
      }
    }
    if (table.generations.length !== cellCount + table.free_list.length) {
      fail("E_SNAPSHOT_TABLE", "generation count must equal cells plus free-list length");
    }
    for (let i = 0; i < table.free_list.length; i++) {
      if (i > 0 && table.free_list[i] <= table.free_list[i - 1]) {
        fail("E_SNAPSHOT_TABLE", "free_list must be strictly increasing");
      }
      if (table.free_list[i] >= table.generations.length) {
        fail("E_SNAPSHOT_TABLE", "free_list index out of range");
      }
    }
  }

  const envelope = {
    contract: "slime.snapshot",
    encoding: "binary",
    version: 1,
    payload: { world_type: worldType, value, tables },
  };
  process.stdout.write(canon(envelope));
}

main();
