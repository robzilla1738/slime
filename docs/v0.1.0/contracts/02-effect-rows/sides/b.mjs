#!/usr/bin/env node
// Side B for contract 02: validates canonical effect rows and resolves providers.
import fs from "node:fs";

const TARGETS = new Set(["native", "web", "wasm", "vm", "replay"]);
const KINDS = new Set(["host", "pure", "simulated"]);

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
  if (obj.contract !== "slime.effects") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function atomKey(a) {
  return `${a.namespace}\u0000${a.name}\u0000${JSON.stringify(a.args)}`;
}

function checkAtom(atom, code, what) {
  checkKeys(atom, ["args", "name", "namespace"], code, what);
  if (typeof atom.namespace !== "string" || !atom.namespace || typeof atom.name !== "string" || !atom.name) {
    fail(code, `${what}: namespace and name must be non-empty strings`);
  }
  if (!Array.isArray(atom.args) || atom.args.some((x) => typeof x !== "string" || !x)) {
    fail(code, `${what}: args must be non-empty strings`);
  }
  const sorted = [...new Set(atom.args)].sort();
  if (JSON.stringify(sorted) !== JSON.stringify(atom.args)) {
    fail("E_EFFECT_NONCANONICAL", `${what}: args must be sorted and unique`);
  }
  return atom;
}

function checkAtomList(list, code, what) {
  if (!Array.isArray(list)) fail(code, `${what} must be an array`);
  let previous = null;
  const seen = new Set();
  for (const [idx, raw] of list.entries()) {
    const atom = checkAtom(raw, code, `${what}[${idx}]`);
    const key = atomKey(atom);
    if (seen.has(key)) fail("E_EFFECT_NONCANONICAL", `${what} has duplicate ${atom.namespace}.${atom.name}`);
    if (previous !== null && previous >= key) {
      fail("E_EFFECT_NONCANONICAL", `${what} is not sorted`);
    }
    previous = key;
    seen.add(key);
  }
  return seen;
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["entry", "providers", "row", "target"], "E_EFFECT_STRUCTURE", "payload");
  if (!TARGETS.has(payload.target)) fail("E_EFFECT_STRUCTURE", `unknown target ${payload.target}`);
  if (typeof payload.entry !== "string" || !payload.entry) fail("E_EFFECT_STRUCTURE", "entry required");
  checkKeys(payload.row, ["effects", "open"], "E_EFFECT_STRUCTURE", "row");
  if (typeof payload.row.open !== "boolean") fail("E_EFFECT_STRUCTURE", "row.open must be bool");
  checkAtomList(payload.row.effects, "E_EFFECT_STRUCTURE", "row.effects");

  if (!Array.isArray(payload.providers)) fail("E_EFFECT_STRUCTURE", "providers must be an array");
  const providerIds = new Set();
  let previousId = null;
  const handlers = [];
  for (const [idx, provider] of payload.providers.entries()) {
    checkKeys(provider, ["deterministic", "handles", "id", "kind", "target"], "E_EFFECT_STRUCTURE", `providers[${idx}]`);
    if (typeof provider.id !== "string" || !provider.id) fail("E_EFFECT_PROVIDER", `providers[${idx}]: id required`);
    if (providerIds.has(provider.id)) fail("E_EFFECT_PROVIDER", `duplicate provider id ${provider.id}`);
    if (previousId !== null && previousId >= provider.id) {
      fail("E_EFFECT_NONCANONICAL", "providers are not sorted by id");
    }
    providerIds.add(provider.id);
    previousId = provider.id;
    if (!KINDS.has(provider.kind)) fail("E_EFFECT_PROVIDER", `provider ${provider.id}: unknown kind`);
    if (!TARGETS.has(provider.target)) fail("E_EFFECT_PROVIDER", `provider ${provider.id}: unknown target`);
    if (provider.target !== payload.target) {
      fail("E_EFFECT_PROVIDER_TARGET", `provider ${provider.id} targets ${provider.target}, row targets ${payload.target}`);
    }
    if (typeof provider.deterministic !== "boolean") fail("E_EFFECT_PROVIDER", `provider ${provider.id}: deterministic bool required`);
    checkAtomList(provider.handles, "E_EFFECT_PROVIDER", `providers[${idx}].handles`);
    for (const atom of provider.handles) handlers.push({provider: provider.id, key: atomKey(atom)});
  }

  const bindings = [];
  const residual = [];
  for (const atom of payload.row.effects) {
    const key = atomKey(atom);
    const index = handlers.findIndex((entry) => entry !== null && entry.key === key);
    if (index >= 0) {
      const chosen = handlers[index];
      bindings.push({effect: atom, provider: chosen.provider});
      // First provider in sorted id order shadows later handlers.
      for (let i = 0; i < handlers.length; i++) {
        if (handlers[i] !== null && handlers[i].key === key) handlers[i] = null;
      }
    } else {
      residual.push(atom);
    }
  }
  if (!payload.row.open && residual.length > 0) {
    const first = residual[0];
    fail("E_EFFECT_UNHANDLED", `closed row leaves ${first.namespace}.${first.name} unhandled`);
  }
  fs.writeSync(1, canon({
    entry: payload.entry,
    complete: residual.length === 0,
    residual,
    bindings,
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
