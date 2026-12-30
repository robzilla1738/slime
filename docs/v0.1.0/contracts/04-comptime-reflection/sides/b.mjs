#!/usr/bin/env node
// Side B for contract 04: validates reflection descriptors and answers a bounded comptime query.
import fs from "node:fs";

const FUEL_CAP = 1024;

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

function isObj(v) {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

function isInt(v) {
  return typeof v === "number" && Number.isInteger(v) && v >= 0;
}

function checkKeys(obj, keys, code, what) {
  if (!isObj(obj)) fail(code, `${what} must be an object`);
  const actual = Object.keys(obj).sort();
  const want = [...keys].sort();
  if (JSON.stringify(actual) !== JSON.stringify(want)) {
    fail(code, `${what} keys must be ${want.join(", ")}`);
  }
}

function parseWire(bytes) {
  const text = bytes.toString("utf8");
  let obj;
  try {
    obj = JSON.parse(text);
  } catch (exc) {
    fail("E_CONTRACT_MALFORMED", `invalid JSON: ${exc.message}`);
  }
  if (canon(obj) !== text) fail("E_CONTRACT_NONCANONICAL", "wire bytes are not canonical JSON");
  checkKeys(obj, ["contract", "encoding", "payload", "version"], "E_CONTRACT_MALFORMED", "envelope");
  if (obj.contract !== "slime.reflect") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function checkStruct(desc, what) {
  checkKeys(desc, ["fields", "kind", "name"], "E_REFLECT_STRUCTURE", what);
  if (typeof desc.name !== "string" || !desc.name) fail("E_REFLECT_STRUCTURE", `${what}: name required`);
  if (!Array.isArray(desc.fields)) fail("E_REFLECT_STRUCTURE", `${what}: fields must be a list`);
  if (desc.fields.length > FUEL_CAP) fail("E_REFLECT_FUEL", `${what}: exceeds 1024-field cap`);
  const names = new Set();
  let previousOffset = -1;
  desc.fields.forEach((field, idx) => {
    checkKeys(field, ["name", "offset", "ty", "visibility"], "E_REFLECT_STRUCTURE", `${what}.fields[${idx}]`);
    if (typeof field.name !== "string" || !field.name || names.has(field.name)) {
      fail("E_REFLECT_STRUCTURE", `${what}: field names must be unique strings`);
    }
    names.add(field.name);
    if (typeof field.ty !== "string" || !field.ty) fail("E_REFLECT_STRUCTURE", `${what}: field type required`);
    if (!isInt(field.offset) || field.offset <= previousOffset) {
      fail("E_REFLECT_STRUCTURE", `${what}: field offsets must strictly increase`);
    }
    previousOffset = field.offset;
    if (!["pub", "private"].includes(field.visibility)) fail("E_REFLECT_STRUCTURE", `${what}: bad visibility`);
  });
}

function checkEnum(desc, what) {
  checkKeys(desc, ["kind", "name", "variants"], "E_REFLECT_STRUCTURE", what);
  if (typeof desc.name !== "string" || !desc.name) fail("E_REFLECT_STRUCTURE", `${what}: name required`);
  if (!Array.isArray(desc.variants)) fail("E_REFLECT_STRUCTURE", `${what}: variants must be a list`);
  if (desc.variants.length > FUEL_CAP) fail("E_REFLECT_FUEL", `${what}: exceeds 1024-variant cap`);
  const names = new Set();
  desc.variants.forEach((variant, idx) => {
    checkKeys(variant, ["name", "payload", "tag"], "E_REFLECT_STRUCTURE", `${what}.variants[${idx}]`);
    if (typeof variant.name !== "string" || !variant.name || names.has(variant.name)) {
      fail("E_REFLECT_STRUCTURE", `${what}: variant names must be unique strings`);
    }
    names.add(variant.name);
    if (variant.tag !== idx) fail("E_REFLECT_STRUCTURE", `${what}: variant tags must be dense 0..n-1`);
    if (!Array.isArray(variant.payload) || variant.payload.some((p) => typeof p !== "string" || !p)) {
      fail("E_REFLECT_STRUCTURE", `${what}: variant payload types required`);
    }
  });
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["package", "request", "types"], "E_REFLECT_STRUCTURE", "payload");
  if (typeof payload.package !== "string" || !payload.package) fail("E_REFLECT_STRUCTURE", "package required");
  if (!Array.isArray(payload.types)) fail("E_REFLECT_STRUCTURE", "types must be a list");
  const seen = new Set();
  let previousName = null;
  for (const [idx, desc] of payload.types.entries()) {
    if (!isObj(desc) || typeof desc.kind !== "string") fail("E_REFLECT_STRUCTURE", `types[${idx}] malformed`);
    if (desc.kind === "struct") checkStruct(desc, `types[${idx}]`);
    else if (desc.kind === "enum") checkEnum(desc, `types[${idx}]`);
    else fail("E_REFLECT_STRUCTURE", `types[${idx}]: unknown kind ${desc.kind}`);
    if (typeof desc.name !== "string" || !desc.name) fail("E_REFLECT_STRUCTURE", "type name required");
    if (seen.has(desc.name)) fail("E_REFLECT_STRUCTURE", `duplicate type name ${desc.name}`);
    if (previousName !== null && previousName >= desc.name) fail("E_REFLECT_STRUCTURE", "types must be sorted by name");
    seen.add(desc.name);
    previousName = desc.name;
  }

  const request = payload.request;
  checkKeys(request, ["fuel_limit", "query", "type"], "E_REFLECT_STRUCTURE", "request");
  if (typeof request.type !== "string" || !request.type) fail("E_REFLECT_STRUCTURE", "request.type required");
  if (!["fields", "variants"].includes(request.query)) fail("E_REFLECT_STRUCTURE", "request.query must be fields or variants");
  if (!isInt(request.fuel_limit)) fail("E_REFLECT_STRUCTURE", "request.fuel_limit must be non-negative integer");
  const limit = Math.min(request.fuel_limit, FUEL_CAP);

  const desc = payload.types.find((item) => item.name === request.type);
  if (!desc) fail("E_REFLECT_UNKNOWN_TYPE", `unknown reflected type ${request.type}`);
  let kind;
  let rawItems;
  if (request.query === "fields") {
    if (desc.kind !== "struct") fail("E_REFLECT_KIND", `cannot reflect fields of ${desc.kind} ${desc.name}`);
    kind = "struct";
    rawItems = desc.fields;
  } else {
    if (desc.kind !== "enum") fail("E_REFLECT_KIND", `cannot reflect variants of ${desc.kind} ${desc.name}`);
    kind = "enum";
    rawItems = desc.variants;
  }
  if (rawItems.length > limit) {
    fail("E_REFLECT_FUEL", `reflection needs ${rawItems.length} fuel but limit is ${limit}`);
  }
  const items = rawItems.map((item) => ({...item}));
  fs.writeSync(1, canon({
    type: desc.name,
    query: request.query,
    kind,
    count: items.length,
    fuel_used: items.length,
    limit,
    items,
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
