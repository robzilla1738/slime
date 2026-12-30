#!/usr/bin/env node
// Side B for contract 06: validates and restores an SLMSNP01 canonical snapshot.
import fs from "node:fs";

const MAGIC = Buffer.from("SLMSNP01", "ascii");
const VERSION = 1;
const MAX_DEPTH = 256;
const COL_TYPES = ["i32", "i64", "u32", "u64", "f32", "f64", "bool"];
const SCALAR_KINDS = new Set(COL_TYPES);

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

function hex8(v) {
  return "0x" + v.toString(16).padStart(8, "0");
}

function hex16(v) {
  return "0x" + v.toString(16).padStart(16, "0");
}

class Cursor {
  constructor(buf) {
    this.buf = buf;
    this.pos = 0;
  }
  take(n) {
    if (n < 0 || this.pos + n > this.buf.length) fail("E_SNAPSHOT_STRUCTURE", "truncated snapshot payload");
    const out = this.buf.subarray(this.pos, this.pos + n);
    this.pos += n;
    return out;
  }
  u8() { return this.take(1)[0]; }
  u32() { return this.take(4).readUInt32LE(0); }
  str() {
    const len = this.u32();
    if (len > this.buf.length - this.pos) fail("E_SNAPSHOT_STRUCTURE", "string length exceeds payload");
    const raw = this.take(len);
    try {
      return new TextDecoder("utf-8", {fatal: true}).decode(raw);
    } catch (exc) {
      fail("E_SNAPSHOT_STRUCTURE", "invalid UTF-8 in snapshot string");
    }
  }
}

function readValue(cur, depth) {
  if (depth > MAX_DEPTH) fail("E_SNAPSHOT_STRUCTURE", "snapshot nesting exceeds depth limit");
  const tag = cur.u8();
  switch (tag) {
    case 0:
      return {kind: "unit"};
    case 1: {
      const raw = cur.u8();
      if (raw > 1) fail("E_SNAPSHOT_RANGE", "bool byte must be 0 or 1");
      return {kind: "bool", value: raw === 1};
    }
    case 2:
      return {kind: "i32", value: cur.take(4).readInt32LE(0)};
    case 3:
      return {kind: "i64", value: cur.take(8).readBigInt64LE(0).toString()};
    case 4:
      return {kind: "u32", value: cur.take(4).readUInt32LE(0)};
    case 5:
      return {kind: "u64", value: cur.take(8).readBigUInt64LE(0).toString()};
    case 6:
      return {kind: "f32", bits: hex8(cur.take(4).readUInt32LE(0))};
    case 7:
      return {kind: "f64", bits: hex16(cur.take(8).readBigUInt64LE(0))};
    case 8:
      return {kind: "string", value: cur.str()};
    case 9:
    case 10:
    case 11:
    case 12: {
      const kind = {9: "vec2", 10: "vec3", 11: "vec4", 12: "mat4"}[tag];
      const count = {vec2: 2, vec3: 3, vec4: 4, mat4: 16}[kind];
      const bits = [];
      for (let i = 0; i < count; i++) bits.push(hex8(cur.take(4).readUInt32LE(0)));
      return {kind, bits};
    }
    case 13: {
      const count = cur.u32();
      if (count > 1000000) fail("E_SNAPSHOT_STRUCTURE", "array too long");
      const items = [];
      for (let i = 0; i < count; i++) items.push(readValue(cur, depth + 1));
      return {kind: "array", items};
    }
    case 14: {
      const count = cur.u32();
      if (count > 1000000) fail("E_SNAPSHOT_STRUCTURE", "struct too large");
      const fields = [];
      let previous = null;
      for (let i = 0; i < count; i++) {
        const name = cur.str();
        if (!name) fail("E_SNAPSHOT_STRUCTURE", "struct field name required");
        if (previous !== null && previous >= name) {
          fail("E_SNAPSHOT_CANONICAL", "struct fields must be sorted and unique by name");
        }
        previous = name;
        fields.push({name, value: readValue(cur, depth + 1)});
      }
      return {kind: "struct", fields};
    }
    default:
      fail("E_SNAPSHOT_STRUCTURE", `unknown snapshot value tag ${tag}`);
  }
}

function checkU32List(list, code, what) {
  for (const [idx, v] of list.entries()) {
    if (!Number.isInteger(v) || v < 0 || v > 0xffffffff) fail(code, `${what}[${idx}] out of u32 range`);
  }
}

function main() {
  const wire = fs.readFileSync(0);
  if (wire.length < 24) fail("E_CONTRACT_TRUNCATED", "frame shorter than 24 bytes");
  if (!wire.subarray(0, 8).equals(MAGIC)) fail("E_CONTRACT_ID", "bad SLMSNP01 magic");
  const version = wire.readUInt16LE(8);
  if (version !== VERSION) fail("E_CONTRACT_VERSION", `unsupported version ${version}; expected ${VERSION}`);
  const flags = wire.readUInt16LE(10);
  if (flags !== 0) fail("E_CONTRACT_ENCODING", `unsupported frame flags ${flags}`);
  const payloadLen = wire.readUInt32LE(12);
  if (wire.length !== 16 + payloadLen + 8) {
    fail("E_CONTRACT_TRUNCATED", `frame length ${wire.length} does not match payload length ${payloadLen}`);
  }
  if (wire.readBigUInt64LE(16 + payloadLen) !== fnv1a64(wire.subarray(0, 16 + payloadLen))) {
    fail("E_CONTRACT_CHECKSUM", "frame checksum mismatch");
  }
  const cur = new Cursor(wire.subarray(16, 16 + payloadLen));
  const worldType = cur.str();
  if (!worldType) fail("E_SNAPSHOT_STRUCTURE", "world_type required");
  const value = readValue(cur, 0);
  const tableCount = cur.u32();
  if (tableCount > 100000) fail("E_SNAPSHOT_STRUCTURE", "too many tables");
  const tables = [];
  let previousTable = null;
  for (let t = 0; t < tableCount; t++) {
    const name = cur.str();
    if (!name) fail("E_SNAPSHOT_STRUCTURE", "table name required");
    if (previousTable !== null && previousTable >= name) {
      fail("E_SNAPSHOT_CANONICAL", "tables must be sorted and unique by name");
    }
    previousTable = name;
    const colCount = cur.u32();
    if (colCount === 0) fail("E_SNAPSHOT_TABLE", `table ${name}: columns required`);
    if (colCount > 10000) fail("E_SNAPSHOT_STRUCTURE", "too many table columns");
    const columns = [];
    let cellCount = null;
    let previousCol = null;
    for (let c = 0; c < colCount; c++) {
      const cname = cur.str();
      if (!cname) fail("E_SNAPSHOT_STRUCTURE", "column name required");
      if (previousCol !== null && previousCol >= cname) {
        fail("E_SNAPSHOT_CANONICAL", `table ${name}: columns must be sorted and unique by name`);
      }
      previousCol = cname;
      const code = cur.u8();
      if (code >= COL_TYPES.length) fail("E_SNAPSHOT_TABLE", `table ${name}: unknown column type code ${code}`);
      const ty = COL_TYPES[code];
      const count = cur.u32();
      if (cellCount === null) cellCount = count;
      else if (count !== cellCount) fail("E_SNAPSHOT_TABLE", `table ${name}: columns have different cell counts`);
      if (count > 1000000) fail("E_SNAPSHOT_STRUCTURE", "column too long");
      const cells = [];
      for (let i = 0; i < count; i++) {
        const cell = readValue(cur, 1);
        if (!SCALAR_KINDS.has(cell.kind)) fail("E_SNAPSHOT_TABLE", `table ${name}: column cell must be scalar`);
        if (cell.kind !== ty) fail("E_SNAPSHOT_TABLE", `table ${name}: cell kind ${cell.kind} != column ${ty}`);
        cells.push(cell);
      }
      columns.push({name: cname, ty, cells});
    }
    const genCount = cur.u32();
    if (genCount > 1000000) fail("E_SNAPSHOT_STRUCTURE", "too many generations");
    const generations = [];
    for (let i = 0; i < genCount; i++) generations.push(cur.take(4).readUInt32LE(0));
    checkU32List(generations, "E_SNAPSHOT_RANGE", "generations");
    const freeCount = cur.u32();
    if (freeCount > 1000000) fail("E_SNAPSHOT_STRUCTURE", "free list too long");
    const freeList = [];
    for (let i = 0; i < freeCount; i++) freeList.push(cur.take(4).readUInt32LE(0));
    checkU32List(freeList, "E_SNAPSHOT_RANGE", "free_list");
    for (let i = 0; i + 1 < freeList.length; i++) {
      if (freeList[i] >= freeList[i + 1]) fail("E_SNAPSHOT_TABLE", `table ${name}: free_list must be strictly increasing`);
    }
    if (freeList.some((slot) => slot >= generations.length)) {
      fail("E_SNAPSHOT_TABLE", `table ${name}: free_list entry outside generations`);
    }
    if (generations.length !== cellCount + freeList.length) {
      fail("E_SNAPSHOT_TABLE", `table ${name}: generations must equal cells + free slots`);
    }
    tables.push({name, columns, generations, free_list: freeList});
  }
  if (cur.pos !== payloadLen) fail("E_SNAPSHOT_STRUCTURE", "trailing bytes in snapshot payload");
  fs.writeSync(1, canon({
    contract: "slime.snapshot",
    encoding: "binary",
    version: 1,
    payload: {world_type: worldType, value, tables},
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
