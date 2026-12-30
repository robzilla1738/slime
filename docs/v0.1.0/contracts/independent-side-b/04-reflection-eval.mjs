// Independent Side B for 04-comptime-reflection (slime.reflect v1): query evaluator.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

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
  if (typeof v === "number") return JSON.stringify(v);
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

function hasExactKeys(obj, keys, code, what) {
  if (!isObj(obj)) fail(code, `${what} must be an object`);
  const have = Object.keys(obj).sort();
  const want = [...keys].sort();
  if (have.length !== want.length || have.some((k, i) => k !== want[i])) {
    fail(code, `${what} has wrong fields`);
  }
}

function isInt(v, min = null) {
  return typeof v === "number" && Number.isInteger(v) && (min === null || v >= min);
}

function readWire() {
  const raw = fs.readFileSync(0);
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(raw);
  } catch {
    fail("E_CONTRACT_MALFORMED", "wire is not valid UTF-8");
  }
  let obj;
  try {
    obj = JSON.parse(text);
  } catch {
    fail("E_CONTRACT_MALFORMED", "wire is not valid JSON");
  }
  let re;
  try {
    re = Buffer.from(canon(obj), "utf8");
  } catch {
    fail("E_CONTRACT_MALFORMED", "wire contains unsupported JSON values");
  }
  if (re.compare(raw) !== 0) fail("E_CONTRACT_NONCANONICAL", "wire is not canonical JSON");
  if (!isObj(obj)) fail("E_CONTRACT_MALFORMED", "wire must be a JSON object");
  return obj;
}

function checkEnvelope(env) {
  hasExactKeys(env, ["contract", "encoding", "version", "payload"], "E_CONTRACT_MALFORMED", "envelope");
  if (env.contract !== "slime.reflect") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["package", "types", "request"], "E_REFLECT_STRUCTURE", "payload");
  if (typeof payload.package !== "string" || payload.package.length === 0) {
    fail("E_REFLECT_STRUCTURE", "package must be non-empty");
  }
  if (!Array.isArray(payload.types)) fail("E_REFLECT_STRUCTURE", "types must be an array");

  const types = payload.types;
  for (let i = 0; i < types.length; i++) {
    const desc = types[i];
    const what = `type ${i}`;
    if (!isObj(desc) || typeof desc.kind !== "string") fail("E_REFLECT_STRUCTURE", `${what}: malformed`);
    if (desc.kind === "struct") {
      hasExactKeys(desc, ["kind", "name", "fields"], "E_REFLECT_STRUCTURE", what);
      if (typeof desc.name !== "string" || desc.name.length === 0) {
        fail("E_REFLECT_STRUCTURE", `${what}: bad name`);
      }
      if (!Array.isArray(desc.fields)) fail("E_REFLECT_STRUCTURE", `${what}: fields must be an array`);
      const seen = new Set();
      let prevOffset = null;
      for (let j = 0; j < desc.fields.length; j++) {
        const f = desc.fields[j];
        const fwhat = `${what}.fields[${j}]`;
        hasExactKeys(f, ["name", "ty", "offset", "visibility"], "E_REFLECT_STRUCTURE", fwhat);
        if (typeof f.name !== "string" || f.name.length === 0) {
          fail("E_REFLECT_STRUCTURE", `${fwhat}: bad name`);
        }
        if (seen.has(f.name)) fail("E_REFLECT_STRUCTURE", `${fwhat}: duplicate field name`);
        seen.add(f.name);
        if (typeof f.ty !== "string" || f.ty.length === 0) {
          fail("E_REFLECT_STRUCTURE", `${fwhat}: bad type string`);
        }
        if (!isInt(f.offset, 0)) fail("E_REFLECT_STRUCTURE", `${fwhat}: bad offset`);
        if (prevOffset !== null && f.offset <= prevOffset) {
          fail("E_REFLECT_STRUCTURE", `${fwhat}: offsets must strictly increase`);
        }
        prevOffset = f.offset;
        if (f.visibility !== "pub" && f.visibility !== "private") {
          fail("E_REFLECT_STRUCTURE", `${fwhat}: bad visibility`);
        }
      }
      if (desc.fields.length > 1024) fail("E_REFLECT_FUEL", `${what}: more than 1024 fields`);
    } else if (desc.kind === "enum") {
      hasExactKeys(desc, ["kind", "name", "variants"], "E_REFLECT_STRUCTURE", what);
      if (typeof desc.name !== "string" || desc.name.length === 0) {
        fail("E_REFLECT_STRUCTURE", `${what}: bad name`);
      }
      if (!Array.isArray(desc.variants)) {
        fail("E_REFLECT_STRUCTURE", `${what}: variants must be an array`);
      }
      const seen = new Set();
      for (let j = 0; j < desc.variants.length; j++) {
        const v = desc.variants[j];
        const vwhat = `${what}.variants[${j}]`;
        hasExactKeys(v, ["name", "tag", "payload"], "E_REFLECT_STRUCTURE", vwhat);
        if (typeof v.name !== "string" || v.name.length === 0) {
          fail("E_REFLECT_STRUCTURE", `${vwhat}: bad name`);
        }
        if (seen.has(v.name)) fail("E_REFLECT_STRUCTURE", `${vwhat}: duplicate variant name`);
        seen.add(v.name);
        if (!isInt(v.tag, 0) || v.tag !== j) {
          fail("E_REFLECT_STRUCTURE", `${vwhat}: tags must be dense 0..n-1`);
        }
        if (!Array.isArray(v.payload) || !v.payload.every((p) => typeof p === "string" && p.length > 0)) {
          fail("E_REFLECT_STRUCTURE", `${vwhat}: bad payload types`);
        }
      }
      if (desc.variants.length > 1024) fail("E_REFLECT_FUEL", `${what}: more than 1024 variants`);
    } else {
      fail("E_REFLECT_STRUCTURE", `${what}: unknown type descriptor kind`);
    }
    if (i > 0 && cmpCodePoints(types[i - 1].name, desc.name) >= 0) {
      fail("E_REFLECT_STRUCTURE", "types must be sorted by unique name");
    }
  }

  const req = payload.request;
  hasExactKeys(req, ["type", "query", "fuel_limit"], "E_REFLECT_STRUCTURE", "request");
  if (typeof req.type !== "string" || req.type.length === 0) {
    fail("E_REFLECT_STRUCTURE", "request.type must be non-empty");
  }
  if (req.query !== "fields" && req.query !== "variants") {
    fail("E_REFLECT_STRUCTURE", "request.query must be fields or variants");
  }
  if (!isInt(req.fuel_limit, 0)) fail("E_REFLECT_STRUCTURE", "request.fuel_limit must be u32");

  const target = types.find((t) => t.name === req.type);
  if (!target) fail("E_REFLECT_UNKNOWN_TYPE", `unknown type ${req.type}`);
  const wantKind = req.query === "fields" ? "struct" : "enum";
  if (target.kind !== wantKind) fail("E_REFLECT_KIND", `query ${req.query} does not match ${target.kind}`);

  const items = wantKind === "struct" ? target.fields : target.variants;
  const limit = Math.min(req.fuel_limit, 1024);
  if (items.length > limit) fail("E_REFLECT_FUEL", "query exceeds effective reflection fuel limit");

  const result = {
    type: req.type,
    query: req.query,
    kind: target.kind,
    count: items.length,
    fuel_used: items.length,
    limit,
    items,
  };
  process.stdout.write(canon(result));
}

main();
