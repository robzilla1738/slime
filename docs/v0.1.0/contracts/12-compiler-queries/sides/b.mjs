#!/usr/bin/env node
// Side B for contract 12: independently verifies hashes, invalidation, cache hits and results.
import crypto from "node:crypto";
import fs from "node:fs";

const KINDS = new Set(["definition_fingerprints", "diagnostics", "affected", "hover"]);
const SEVERITIES = new Set(["error", "warning", "note", "help"]);
const CODE = /^E[0-9]{4}$/;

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
  return typeof v === "number" && Number.isInteger(v) && v >= 1;
}

function checkKeys(obj, keys, code, what) {
  if (!isObj(obj)) fail(code, `${what} must be an object`);
  const actual = Object.keys(obj).sort();
  const want = [...keys].sort();
  if (JSON.stringify(actual) !== JSON.stringify(want)) {
    fail(code, `${what} keys must be ${want.join(", ")}`);
  }
}

function sha(text) {
  return crypto.createHash("sha256").update(Buffer.from(text, "utf8")).digest("hex");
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
  if (obj.contract !== "slime.queries") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function sortedUniqueStrings(list, code, what) {
  if (!Array.isArray(list) || list.some((x) => typeof x !== "string")) fail(code, `${what} must be strings`);
  const sorted = [...new Set(list)].sort();
  if (JSON.stringify(sorted) !== JSON.stringify(list)) fail("E_QUERY_STRUCTURE", `${what} must be sorted and unique`);
}

function fingerprintsOf(rev) {
  return rev.definitions.map((d) => ({
    id: d.id,
    signature_hash: sha(d.signature),
    body_hash: sha(d.body),
  }));
}

function invalidationOf(revisions, rev) {
  const current = new Map(rev.definitions.map((d) => [d.id, d]));
  const prev = revisions.find((r) => r.revision === rev.revision - 1);
  const previous = prev ? new Map(prev.definitions.map((d) => [d.id, d])) : new Map();
  const changedSigs = [];
  const changedBodies = [];
  for (const id of [...current.keys()].sort()) {
    const d = current.get(id);
    const p = previous.get(id);
    if (!p || sha(p.signature) !== sha(d.signature)) changedSigs.push(id);
    if (!p || sha(p.body) !== sha(d.body)) changedBodies.push(id);
  }
  const rechecked = [...new Set([...changedSigs, ...changedBodies])].sort();
  return {changedSigs, changedBodies, rechecked};
}

function affectedOf(rev, rechecked) {
  const set = new Set(rechecked);
  return rev.tests.filter((t) => t.uses.some((u) => set.has(u))).map((t) => t.name).sort();
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["queries", "responses", "revisions"], "E_QUERY_STRUCTURE", "payload");
  if (!Array.isArray(payload.revisions) || payload.revisions.length === 0) fail("E_QUERY_STRUCTURE", "revisions required");
  if (!Array.isArray(payload.queries) || payload.queries.length === 0) fail("E_QUERY_STRUCTURE", "queries required");
  if (!Array.isArray(payload.responses)) fail("E_QUERY_STRUCTURE", "responses required");

  const revisions = [];
  let previousRev = 0;
  for (const [idx, rev] of payload.revisions.entries()) {
    checkKeys(rev, ["definitions", "diagnostics", "revision", "tests"], "E_QUERY_STRUCTURE", `revisions[${idx}]`);
    if (!isInt(rev.revision) || rev.revision <= previousRev) {
      fail("E_QUERY_STRUCTURE", "revisions must strictly increase");
    }
    previousRev = rev.revision;
    if (!Array.isArray(rev.definitions) || !Array.isArray(rev.tests) || !Array.isArray(rev.diagnostics)) {
      fail("E_QUERY_STRUCTURE", `revision ${rev.revision}: lists required`);
    }
    const defs = new Map();
    let prevDef = null;
    for (const [di, d] of rev.definitions.entries()) {
      checkKeys(d, ["body", "id", "signature"], "E_QUERY_STRUCTURE", `revision ${rev.revision} definition ${di}`);
      if (typeof d.id !== "string" || !d.id || typeof d.signature !== "string" || !d.signature || typeof d.body !== "string") {
        fail("E_QUERY_STRUCTURE", `revision ${rev.revision}: definition malformed`);
      }
      if (defs.has(d.id)) fail("E_QUERY_STRUCTURE", `duplicate definition ${d.id}`);
      if (prevDef !== null && prevDef >= d.id) fail("E_QUERY_STRUCTURE", "definitions must be sorted by id");
      prevDef = d.id;
      defs.set(d.id, d);
    }
    const tests = [];
    let prevTest = null;
    for (const [ti, t] of rev.tests.entries()) {
      checkKeys(t, ["name", "uses"], "E_QUERY_STRUCTURE", `revision ${rev.revision} test ${ti}`);
      if (typeof t.name !== "string" || !t.name) fail("E_QUERY_STRUCTURE", "test name required");
      if (prevTest !== null && prevTest >= t.name) fail("E_QUERY_STRUCTURE", "tests must be sorted by name");
      prevTest = t.name;
      sortedUniqueStrings(t.uses, "E_QUERY_STRUCTURE", `revision ${rev.revision} test ${t.name}.uses`);
      if (t.uses.some((u) => !defs.has(u))) fail("E_QUERY_UNKNOWN_DEF", `test ${t.name} references unknown definition`);
      tests.push(t);
    }
    const diagnostics = [];
    let prevDiag = null;
    for (const [di, d] of rev.diagnostics.entries()) {
      checkKeys(d, ["code", "def_id", "message", "severity"], "E_QUERY_STRUCTURE", `revision ${rev.revision} diagnostic ${di}`);
      if (typeof d.code !== "string" || !CODE.test(d.code) || !SEVERITIES.has(d.severity) ||
          typeof d.message !== "string" || !d.message || !defs.has(d.def_id)) {
        fail("E_QUERY_STRUCTURE", `revision ${rev.revision}: diagnostic malformed`);
      }
      const key = JSON.stringify([d.code, d.def_id, d.message, d.severity]);
      if (prevDiag !== null && prevDiag > key) fail("E_QUERY_STRUCTURE", "diagnostics must be sorted canonically");
      prevDiag = key;
      diagnostics.push(d);
    }
    revisions.push({revision: rev.revision, definitions: rev.definitions, tests, diagnostics});
  }
  const revById = new Map(revisions.map((r) => [r.revision, r]));

  if (payload.queries.length !== payload.responses.length) {
    fail("E_QUERY_STRUCTURE", "responses must match queries one-to-one");
  }
  const seenCache = new Set();
  let cacheHitSeqs = [];
  for (const [idx, query] of payload.queries.entries()) {
    const what = `queries[${idx}]`;
    if (!isObj(query) || query.seq !== idx + 1) fail("E_QUERY_STRUCTURE", `${what}: seq must equal ${idx + 1}`);
    if (!KINDS.has(query.kind)) fail("E_QUERY_STRUCTURE", `${what}: unknown kind`);
    if (query.kind === "hover") {
      checkKeys(query, ["def_id", "kind", "revision", "seq"], "E_QUERY_STRUCTURE", what);
      if (typeof query.def_id !== "string" || !query.def_id) fail("E_QUERY_STRUCTURE", `${what}: hover needs def_id`);
    } else {
      checkKeys(query, ["kind", "revision", "seq"], "E_QUERY_STRUCTURE", what);
    }
    const rev = revById.get(query.revision);
    if (!rev) fail("E_QUERY_STRUCTURE", `${what}: unknown revision`);
    if (query.kind === "hover" && !rev.definitions.some((d) => d.id === query.def_id)) {
      fail("E_QUERY_UNKNOWN_DEF", `${what}: hover on unknown definition`);
    }
    if (!isInt(query.revision)) fail("E_QUERY_STRUCTURE", `${what}: revision must be positive integer`);

    const resp = payload.responses[idx];
    checkKeys(resp, ["cache_hit", "changed_bodies", "changed_sigs", "kind", "rechecked_defs", "revision", "result", "seq"],
      "E_QUERY_STRUCTURE", `responses[${idx}]`);
    if (resp.seq !== query.seq || resp.revision !== query.revision || resp.kind !== query.kind) {
      fail("E_QUERY_STRUCTURE", `responses[${idx}] does not match its query`);
    }
    sortedUniqueStrings(resp.changed_sigs, "E_QUERY_STRUCTURE", `responses[${idx}].changed_sigs`);
    sortedUniqueStrings(resp.changed_bodies, "E_QUERY_STRUCTURE", `responses[${idx}].changed_bodies`);
    sortedUniqueStrings(resp.rechecked_defs, "E_QUERY_STRUCTURE", `responses[${idx}].rechecked_defs`);
    if (typeof resp.cache_hit !== "boolean") fail("E_QUERY_STRUCTURE", `responses[${idx}].cache_hit must be bool`);

    const inv = invalidationOf(revisions, rev);
    if (canon(resp.changed_sigs) !== canon(inv.changedSigs) ||
        canon(resp.changed_bodies) !== canon(inv.changedBodies) ||
        canon(resp.rechecked_defs) !== canon(inv.rechecked)) {
      fail("E_QUERY_INVALIDATION", `responses[${idx}] invalidation does not match revision ${rev.revision}`);
    }
    const cacheKey = canon([query.revision, query.kind, query.def_id || ""]);
    const expectedCacheHit = seenCache.has(cacheKey);
    seenCache.add(cacheKey);
    if (resp.cache_hit !== expectedCacheHit) {
      fail("E_QUERY_CACHE", `responses[${idx}]: expected cache_hit ${expectedCacheHit}`);
    }
    if (expectedCacheHit) cacheHitSeqs.push(query.seq);

    if (query.kind === "definition_fingerprints") {
      const expected = fingerprintsOf(rev);
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_HASH", `responses[${idx}]: fingerprint result mismatch`);
      }
    } else if (query.kind === "diagnostics") {
      if (canon(resp.result) !== canon(rev.diagnostics)) {
        fail("E_QUERY_DIAGNOSTICS", `responses[${idx}]: diagnostics result mismatch`);
      }
    } else if (query.kind === "affected") {
      const expected = {affected_tests: affectedOf(rev, inv.rechecked)};
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_AFFECTED", `responses[${idx}]: affected result mismatch`);
      }
    } else {
      const d = rev.definitions.find((item) => item.id === query.def_id);
      const expected = {
        id: d.id,
        signature: d.signature,
        signature_hash: sha(d.signature),
        body_hash: sha(d.body),
      };
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_HASH", `responses[${idx}]: hover result mismatch`);
      }
    }
  }

  const latest = revisions[revisions.length - 1];
  const latestInv = invalidationOf(revisions, latest);
  fs.writeSync(1, canon({
    valid: true,
    query_count: payload.queries.length,
    latest_revision: latest.revision,
    latest_fingerprints: fingerprintsOf(latest),
    cache_hit_seqs: cacheHitSeqs,
    changed_bodies_at_latest: latestInv.changedBodies,
    latest_affected_tests: affectedOf(latest, latestInv.rechecked),
    latest_diagnostics: latest.diagnostics,
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
