// Independent Side B for 02-effect-rows (slime.effects v1): provider resolver.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const TARGETS = new Set(["native", "web", "wasm", "vm", "replay"]);
const KINDS = new Set(["host", "pure", "simulated"]);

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

function cmpStringList(a, b) {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const c = cmpCodePoints(a[i], b[i]);
    if (c !== 0) return c;
  }
  if (a.length === b.length) return 0;
  return a.length < b.length ? -1 : 1;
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
  if (env.contract !== "slime.effects") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function validateAtom(atom, what) {
  hasExactKeys(atom, ["namespace", "name", "args"], "E_EFFECT_STRUCTURE", what);
  if (typeof atom.namespace !== "string" || atom.namespace.length === 0) {
    fail("E_EFFECT_STRUCTURE", `${what}: bad namespace`);
  }
  if (typeof atom.name !== "string" || atom.name.length === 0) {
    fail("E_EFFECT_STRUCTURE", `${what}: bad name`);
  }
  if (!Array.isArray(atom.args) || !atom.args.every((a) => typeof a === "string" && a.length > 0)) {
    fail("E_EFFECT_STRUCTURE", `${what}: bad args`);
  }
  for (let i = 0; i < atom.args.length; i++) {
    if (i > 0) {
      const c = cmpCodePoints(atom.args[i - 1], atom.args[i]);
      if (c >= 0) fail("E_EFFECT_NONCANONICAL", `${what}: args must be sorted and unique`);
    }
  }
  return atom;
}

function cmpAtom(a, b) {
  let c = cmpCodePoints(a.namespace, b.namespace);
  if (c !== 0) return c;
  c = cmpCodePoints(a.name, b.name);
  if (c !== 0) return c;
  return cmpStringList(a.args, b.args);
}

function validateCanonicalAtomList(list, what) {
  if (!Array.isArray(list)) fail("E_EFFECT_STRUCTURE", `${what}: must be an array`);
  for (const atom of list) validateAtom(atom, what);
  for (let i = 1; i < list.length; i++) {
    if (cmpAtom(list[i - 1], list[i]) >= 0) {
      fail("E_EFFECT_NONCANONICAL", `${what}: atoms must be sorted and unique`);
    }
  }
  return list;
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["target", "entry", "row", "providers"], "E_EFFECT_STRUCTURE", "payload");
  if (typeof payload.target !== "string" || !TARGETS.has(payload.target)) {
    fail("E_EFFECT_STRUCTURE", "bad target");
  }
  if (typeof payload.entry !== "string" || payload.entry.length === 0) {
    fail("E_EFFECT_STRUCTURE", "bad entry");
  }
  hasExactKeys(payload.row, ["effects", "open"], "E_EFFECT_STRUCTURE", "row");
  if (typeof payload.row.open !== "boolean") fail("E_EFFECT_STRUCTURE", "row.open must be boolean");
  const effects = validateCanonicalAtomList(payload.row.effects, "row.effects");

  if (!Array.isArray(payload.providers)) fail("E_EFFECT_STRUCTURE", "providers must be an array");
  const providers = payload.providers;
  const seenIds = new Set();
  for (let i = 0; i < providers.length; i++) {
    const prov = providers[i];
    const what = `provider ${i}`;
    hasExactKeys(prov, ["id", "kind", "target", "handles", "deterministic"], "E_EFFECT_PROVIDER", what);
    if (typeof prov.id !== "string" || prov.id.length === 0) fail("E_EFFECT_PROVIDER", `${what}: bad id`);
    if (typeof prov.kind !== "string" || !KINDS.has(prov.kind)) {
      fail("E_EFFECT_PROVIDER", `${what}: bad kind`);
    }
    if (typeof prov.target !== "string" || !TARGETS.has(prov.target)) {
      fail("E_EFFECT_PROVIDER", `${what}: bad target`);
    }
    if (typeof prov.deterministic !== "boolean") {
      fail("E_EFFECT_PROVIDER", `${what}: deterministic must be boolean`);
    }
    validateCanonicalAtomList(prov.handles, `${what}.handles`);
    if (seenIds.has(prov.id)) fail("E_EFFECT_PROVIDER", `${what}: duplicate provider id`);
    seenIds.add(prov.id);
    if (i > 0 && cmpCodePoints(providers[i - 1].id, prov.id) >= 0) {
      if (providers[i - 1].id !== prov.id) {
        fail("E_EFFECT_NONCANONICAL", "providers must be sorted by id");
      }
    }
    if (prov.target !== payload.target) {
      fail("E_EFFECT_PROVIDER_TARGET", `${what}: provider target differs from scope target`);
    }
  }

  const handleKeys = new Map();
  for (const prov of providers) {
    const set = new Set(prov.handles.map((h) => canon(h)));
    handleKeys.set(prov.id, set);
  }

  const residual = [];
  const bindings = [];
  for (const effect of effects) {
    const key = canon(effect);
    let matched = null;
    for (const prov of providers) {
      if (handleKeys.get(prov.id).has(key)) {
        matched = prov;
        break;
      }
    }
    if (matched) {
      bindings.push({ effect, provider: matched.id });
    } else if (payload.row.open) {
      residual.push(effect);
    } else {
      fail("E_EFFECT_UNHANDLED", `closed row has unhandled effect ${effect.namespace}.${effect.name}`);
    }
  }

  const result = {
    entry: payload.entry,
    complete: residual.length === 0,
    residual,
    bindings,
  };
  process.stdout.write(canon(result));
}

main();
