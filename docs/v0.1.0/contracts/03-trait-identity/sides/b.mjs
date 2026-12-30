#!/usr/bin/env node
// Side B for contract 03: recomputes trait/impl identities, checks coherence and resolves use sites.
import crypto from "node:crypto";
import fs from "node:fs";

const TOKEN = /[A-Za-z_][A-Za-z0-9_]*/g;
const PARAM = /^\$[0-9]+$/;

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

function checkKeys(obj, keys, code, what) {
  if (!isObj(obj)) fail(code, `${what} must be an object`);
  const actual = Object.keys(obj).sort();
  const want = [...keys].sort();
  if (JSON.stringify(actual) !== JSON.stringify(want)) {
    fail(code, `${what} keys must be ${want.join(", ")}`);
  }
}

function sha256Hex(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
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
  if (obj.contract !== "slime.traits") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function checkMethods(methods, params, code, what) {
  if (!Array.isArray(methods)) fail(code, `${what}: methods must be a list`);
  let previous = null;
  const names = new Set();
  for (const [idx, method] of methods.entries()) {
    checkKeys(method, ["name", "params", "ret"], code, `${what}.methods[${idx}]`);
    if (typeof method.name !== "string" || !method.name) fail(code, `${what}: method name required`);
    if (names.has(method.name)) fail(code, `${what}: duplicate method ${method.name}`);
    names.add(method.name);
    if (previous !== null && previous >= method.name) fail("E_TRAIT_STRUCTURE", `${what}: methods not sorted by name`);
    previous = method.name;
    if (!Array.isArray(method.params) || typeof method.ret !== "string" || !method.ret) {
      fail(code, `${what}: method ${method.name} needs params and ret`);
    }
    const strings = [...method.params, method.ret];
    for (const text of strings) {
      if (typeof text !== "string" || !text) fail(code, `${what}: method ${method.name} has empty type`);
      for (const m of text.matchAll(/\$([0-9]+)/g)) {
        const index = Number(m[1]);
        if (index >= params.length) fail(code, `${what}: method ${method.name} references undeclared $${index}`);
      }
    }
  }
  return names;
}

function normalizeParams(params, code, what) {
  if (!Array.isArray(params)) fail(code, `${what}: params must be a list`);
  params.forEach((p, i) => {
    if (typeof p !== "string" || p !== `$${i}`) {
      fail(code, `${what}: params must be normalized to $0..$n-1`);
    }
  });
}

function substitute(text, args) {
  return text.replace(/\$([0-9]+)/g, (whole, digits) => {
    const idx = Number(digits);
    return idx < args.length ? args[idx] : whole;
  });
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["impls", "query", "trait"], "E_TRAIT_STRUCTURE", "payload");
  const tr = payload.trait;
  checkKeys(tr, ["id", "key"], "E_TRAIT_STRUCTURE", "payload.trait");
  const tk = tr.key;
  checkKeys(tk, ["kind", "methods", "module", "name", "package", "params", "where_clauses"], "E_TRAIT_STRUCTURE", "trait.key");
  if (tk.kind !== "trait") fail("E_TRAIT_STRUCTURE", "trait.key.kind must be trait");
  for (const field of ["package", "module", "name"]) {
    if (typeof tk[field] !== "string" || !tk[field]) fail("E_TRAIT_STRUCTURE", `trait.key.${field} required`);
  }
  normalizeParams(tk.params, "E_TRAIT_STRUCTURE", "trait.key");
  if (!Array.isArray(tk.where_clauses) || tk.where_clauses.some((c) => typeof c !== "string")) {
    fail("E_TRAIT_STRUCTURE", "trait.key.where_clauses must be strings");
  }
  const traitMethods = checkMethods(tk.methods, tk.params, "E_TRAIT_STRUCTURE", "trait.key");
  const expectedTraitId = "trait:" + sha256Hex(canon(tk));
  if (tr.id !== expectedTraitId) {
    fail("E_TRAIT_ID", `trait id ${tr.id} does not match canonical key (${expectedTraitId})`);
  }

  if (!Array.isArray(payload.impls)) fail("E_TRAIT_STRUCTURE", "impls must be a list");
  const seenIds = new Set();
  const coherence = new Map();
  let previousImplId = null;
  let verifiedImpls = [];
  for (const [idx, item] of payload.impls.entries()) {
    checkKeys(item, ["id", "key"], "E_TRAIT_STRUCTURE", `impls[${idx}]`);
    const key = item.key;
    checkKeys(key, ["kind", "methods", "module", "package", "params", "self_type", "trait_args", "trait_id", "where_clauses"],
      "E_TRAIT_STRUCTURE", `impls[${idx}].key`);
    if (key.kind !== "impl") fail("E_TRAIT_STRUCTURE", `impls[${idx}]: kind must be impl`);
    if (key.trait_id !== expectedTraitId) fail("E_TRAIT_UNRESOLVED", `impls[${idx}] targets an undeclared trait id`);
    for (const field of ["package", "module"]) {
      if (typeof key[field] !== "string" || !key[field]) fail("E_TRAIT_STRUCTURE", `impls[${idx}].${field} required`);
    }
    if (typeof key.self_type !== "string" || !key.self_type) fail("E_TRAIT_STRUCTURE", `impls[${idx}].self_type required`);
    if (!Array.isArray(key.trait_args) || key.trait_args.length !== tk.params.length ||
        key.trait_args.some((x) => typeof x !== "string" || !x)) {
      fail("E_TRAIT_STRUCTURE", `impls[${idx}]: trait_args do not match trait arity`);
    }
    normalizeParams(key.params, "E_TRAIT_STRUCTURE", `impls[${idx}]`);
    if (!Array.isArray(key.where_clauses) || key.where_clauses.some((c) => typeof c !== "string")) {
      fail("E_TRAIT_STRUCTURE", `impls[${idx}]: where_clauses must be strings`);
    }
    const implMethods = checkMethods(key.methods, key.params, "E_TRAIT_STRUCTURE", `impls[${idx}]`);
    const expectedId = "impl:" + sha256Hex(canon(key));
    if (item.id !== expectedId) fail("E_TRAIT_ID", `impls[${idx}] id does not match canonical key`);
    if (seenIds.has(item.id)) fail("E_TRAIT_COHERENCE", `duplicate impl id ${item.id}`);
    seenIds.add(item.id);
    if (previousImplId !== null && previousImplId >= item.id) {
      fail("E_TRAIT_STRUCTURE", "impls must be sorted by id");
    }
    previousImplId = item.id;
    const coKey = canon([expectedTraitId, key.trait_args, key.self_type]);
    if (coherence.has(coKey)) fail("E_TRAIT_COHERENCE", `overlapping impl for ${key.self_type}`);
    coherence.set(coKey, item.id);

    // Every trait method must be implemented with the substituted signature, no extras.
    const byName = new Map(key.methods.map((m) => [m.name, m]));
    for (const tm of tk.methods) {
      const im = byName.get(tm.name);
      if (!im) fail("E_TRAIT_SIGNATURE", `impl for ${key.self_type} is missing method ${tm.name}`);
      const wantParams = tm.params.map((p) => substitute(p, key.trait_args));
      const wantRet = substitute(tm.ret, key.trait_args);
      if (JSON.stringify(im.params) !== JSON.stringify(wantParams) || im.ret !== wantRet) {
        fail("E_TRAIT_SIGNATURE", `impl for ${key.self_type} method ${tm.name} does not match the trait signature`);
      }
    }
    for (const im of key.methods) {
      if (!traitMethods.has(im.name)) {
        fail("E_TRAIT_SIGNATURE", `impl for ${key.self_type} adds method ${im.name}`);
      }
    }
    verifiedImpls.push(item);
  }

  const q = payload.query;
  checkKeys(q, ["method", "self_type", "trait", "trait_args"], "E_TRAIT_STRUCTURE", "query");
  checkKeys(q.trait, ["module", "name", "package"], "E_TRAIT_STRUCTURE", "query.trait");
  if (q.trait.package !== tk.package || q.trait.module !== tk.module || q.trait.name !== tk.name) {
    fail("E_TRAIT_UNRESOLVED", "query targets a different trait");
  }
  if (!Array.isArray(q.trait_args) || q.trait_args.length !== tk.params.length) {
    fail("E_TRAIT_STRUCTURE", "query trait_args do not match trait arity");
  }
  const wanted = verifiedImpls.find(
    (item) => canon(item.key.trait_args) === canon(q.trait_args) && item.key.self_type === q.self_type
  );
  if (!wanted) fail("E_TRAIT_UNRESOLVED", `no impl for ${q.self_type} with requested trait arguments`);
  const method = wanted.key.methods.find((m) => m.name === q.method);
  if (!method) fail("E_TRAIT_UNRESOLVED", `method ${q.method} is not in resolved impl`);

  fs.writeSync(1, canon({
    trait_id: expectedTraitId,
    impl_id: wanted.id,
    method: method.name,
    self_type: wanted.key.self_type,
    signature: {params: method.params, ret: method.ret},
    resolved_sig: `(${method.params.join(", ")}) -> ${method.ret}`,
    coherent: true,
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
