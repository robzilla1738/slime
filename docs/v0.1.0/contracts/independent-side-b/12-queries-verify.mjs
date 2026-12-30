// Independent Side B for 12-compiler-queries (slime.queries v1): consumer/LSP verifier.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";
import crypto from "node:crypto";

const QUERY_KINDS = new Set(["definition_fingerprints", "diagnostics", "affected", "hover"]);
const SEVERITIES = new Set(["error", "warning", "note", "help"]);
const CODE_RE = /^E[0-9]{4}$/;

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
  if (env.contract !== "slime.queries") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function sha256Hex(s) {
  return crypto.createHash("sha256").update(Buffer.from(s, "utf8")).digest("hex");
}

function fingerprint(def) {
  return {
    id: def.id,
    signature_hash: sha256Hex(def.signature),
    body_hash: sha256Hex(def.body),
  };
}

function cmpDiagnostic(a, b) {
  let c = cmpCodePoints(a.code, b.code);
  if (c !== 0) return c;
  c = cmpCodePoints(a.def_id, b.def_id);
  if (c !== 0) return c;
  c = cmpCodePoints(a.message, b.message);
  if (c !== 0) return c;
  return cmpCodePoints(a.severity, b.severity);
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["revisions", "queries", "responses"], "E_QUERY_STRUCTURE", "payload");
  if (!Array.isArray(payload.revisions) || payload.revisions.length === 0) {
    fail("E_QUERY_STRUCTURE", "revisions must be a non-empty array");
  }
  if (!Array.isArray(payload.queries) || payload.queries.length === 0) {
    fail("E_QUERY_STRUCTURE", "queries must be a non-empty array");
  }
  if (!Array.isArray(payload.responses)) fail("E_QUERY_STRUCTURE", "responses must be an array");

  const revisionsByNum = new Map();
  const normalizedRevisions = [];
  for (let ri = 0; ri < payload.revisions.length; ri++) {
    const rev = payload.revisions[ri];
    const what = `revision entry ${ri}`;
    hasExactKeys(rev, ["revision", "definitions", "tests", "diagnostics"], "E_QUERY_STRUCTURE", what);
    if (!isInt(rev.revision, 1)) fail("E_QUERY_STRUCTURE", `${what}: revision must be positive`);
    if (ri > 0 && payload.revisions[ri - 1].revision >= rev.revision) {
      fail("E_QUERY_STRUCTURE", "revisions must strictly increase");
    }
    if (revisionsByNum.has(rev.revision)) fail("E_QUERY_STRUCTURE", "duplicate revision number");

    if (!Array.isArray(rev.definitions)) fail("E_QUERY_STRUCTURE", `${what}: definitions must be an array`);
    const defMap = new Map();
    for (let di = 0; di < rev.definitions.length; di++) {
      const def = rev.definitions[di];
      const dwhat = `${what} definition ${di}`;
      hasExactKeys(def, ["id", "signature", "body"], "E_QUERY_STRUCTURE", dwhat);
      if (typeof def.id !== "string" || def.id.length === 0) {
        fail("E_QUERY_STRUCTURE", `${dwhat}: bad id`);
      }
      if (typeof def.signature !== "string" || def.signature.length === 0) {
        fail("E_QUERY_STRUCTURE", `${dwhat}: signature must be non-empty`);
      }
      if (typeof def.body !== "string") fail("E_QUERY_STRUCTURE", `${dwhat}: body must be string`);
      if (defMap.has(def.id)) fail("E_QUERY_STRUCTURE", `${dwhat}: duplicate definition id`);
      if (di > 0 && cmpCodePoints(rev.definitions[di - 1].id, def.id) >= 0) {
        fail("E_QUERY_STRUCTURE", "definitions must be sorted by unique id");
      }
      defMap.set(def.id, { id: def.id, signature: def.signature, body: def.body });
    }

    if (!Array.isArray(rev.tests)) fail("E_QUERY_STRUCTURE", `${what}: tests must be an array`);
    for (let ti = 0; ti < rev.tests.length; ti++) {
      const test = rev.tests[ti];
      const twhat = `${what} test ${ti}`;
      hasExactKeys(test, ["name", "uses"], "E_QUERY_STRUCTURE", twhat);
      if (typeof test.name !== "string" || test.name.length === 0) {
        fail("E_QUERY_STRUCTURE", `${twhat}: bad name`);
      }
      if (!Array.isArray(test.uses)) fail("E_QUERY_STRUCTURE", `${twhat}: uses must be array`);
      for (let ui = 0; ui < test.uses.length; ui++) {
        if (typeof test.uses[ui] !== "string" || test.uses[ui].length === 0) {
          fail("E_QUERY_STRUCTURE", `${twhat}: uses must be non-empty strings`);
        }
        if (!defMap.has(test.uses[ui])) {
          fail("E_QUERY_UNKNOWN_DEF", `${twhat}: uses unknown definition ${test.uses[ui]}`);
        }
        if (ui > 0 && cmpCodePoints(test.uses[ui - 1], test.uses[ui]) >= 0) {
          fail("E_QUERY_STRUCTURE", `${twhat}: uses must be sorted and unique`);
        }
      }
      if (ti > 0 && cmpCodePoints(rev.tests[ti - 1].name, test.name) >= 0) {
        fail("E_QUERY_STRUCTURE", "tests must be sorted by unique name");
      }
    }

    if (!Array.isArray(rev.diagnostics)) fail("E_QUERY_STRUCTURE", `${what}: diagnostics must be an array`);
    for (let di = 0; di < rev.diagnostics.length; di++) {
      const diag = rev.diagnostics[di];
      const dwhat = `${what} diagnostic ${di}`;
      hasExactKeys(diag, ["code", "severity", "message", "def_id"], "E_QUERY_STRUCTURE", dwhat);
      if (typeof diag.code !== "string" || !CODE_RE.test(diag.code)) {
        fail("E_QUERY_STRUCTURE", `${dwhat}: bad code`);
      }
      if (!SEVERITIES.has(diag.severity)) fail("E_QUERY_STRUCTURE", `${dwhat}: bad severity`);
      if (typeof diag.message !== "string" || diag.message.length === 0) {
        fail("E_QUERY_STRUCTURE", `${dwhat}: message must be non-empty`);
      }
      if (typeof diag.def_id !== "string" || diag.def_id.length === 0) {
        fail("E_QUERY_STRUCTURE", `${dwhat}: bad def_id`);
      }
      if (!defMap.has(diag.def_id)) {
        fail("E_QUERY_UNKNOWN_DEF", `${dwhat}: unknown definition ${diag.def_id}`);
      }
      if (di > 0 && cmpDiagnostic(rev.diagnostics[di - 1], diag) > 0) {
        fail("E_QUERY_STRUCTURE", "diagnostics must be sorted");
      }
    }

    const origTest = payload.revisions[ri].tests;
    const normalized = {
      revision: rev.revision,
      definitions: payload.revisions[ri].definitions,
      tests: origTest,
      diagnostics: rev.diagnostics,
    };
    normalizedRevisions.push(normalized);
    revisionsByNum.set(rev.revision, normalized);
  }

  // Fingerprints and invalidation against r-1 (or empty when absent).
  const fingerprintsByRev = new Map();
  const invalidationByRev = new Map();
  const defsByRev = new Map();
  for (const rev of normalizedRevisions) {
    const fps = [];
    const fpMap = new Map();
    const dmap = new Map();
    for (const def of rev.definitions) {
      const fp = fingerprint(def);
      fps.push(fp);
      fpMap.set(fp.id, fp);
      dmap.set(def.id, def);
    }
    fingerprintsByRev.set(rev.revision, fps);
    defsByRev.set(rev.revision, dmap);

    const prevRev = revisionsByNum.get(rev.revision - 1);
    const changedSigs = [];
    const changedBodies = [];
    if (prevRev) {
      const prevDefs = defsByRev.get(prevRev.revision);
      for (const def of rev.definitions) {
        const fp = fpMap.get(def.id);
        const pdef = prevDefs.get(def.id);
        if (!pdef) {
          changedSigs.push(def.id);
          changedBodies.push(def.id);
        } else {
          const pfp = fingerprint(pdef);
          if (pfp.signature_hash !== fp.signature_hash) changedSigs.push(def.id);
          if (pfp.body_hash !== fp.body_hash) changedBodies.push(def.id);
        }
      }
    } else {
      for (const def of rev.definitions) {
        changedSigs.push(def.id);
        changedBodies.push(def.id);
      }
    }
    const recheckedSet = new Set([...changedSigs, ...changedBodies]);
    const rechecked = [...recheckedSet].sort(cmpCodePoints);
    invalidationByRev.set(rev.revision, {
      changed_sigs: changedSigs,
      changed_bodies: changedBodies,
      rechecked_defs: rechecked,
    });
  }

  const affectedFor = (revNum) => {
    const rev = revisionsByNum.get(revNum);
    const rechecked = new Set(invalidationByRev.get(revNum).rechecked_defs);
    const names = [];
    for (const test of rev.tests) {
      if (test.uses.some((u) => rechecked.has(u))) names.push(test.name);
    }
    return { affected_tests: names };
  };

  const queries = payload.queries;
  for (let qi = 0; qi < queries.length; qi++) {
    const q = queries[qi];
    const what = `query ${qi}`;
    if (!isObj(q) || typeof q.kind !== "string") fail("E_QUERY_STRUCTURE", `${what}: malformed`);
    if (!QUERY_KINDS.has(q.kind)) fail("E_QUERY_STRUCTURE", `${what}: unknown kind`);
    if (q.kind === "hover") {
      hasExactKeys(q, ["seq", "revision", "kind", "def_id"], "E_QUERY_STRUCTURE", what);
      if (typeof q.def_id !== "string" || q.def_id.length === 0) {
        fail("E_QUERY_STRUCTURE", `${what}: bad def_id`);
      }
    } else {
      hasExactKeys(q, ["seq", "revision", "kind"], "E_QUERY_STRUCTURE", what);
    }
    if (!isInt(q.seq, 1) || q.seq !== qi + 1) {
      fail("E_QUERY_STRUCTURE", `${what}: query seq must be dense from 1`);
    }
    if (!isInt(q.revision, 1) || !revisionsByNum.has(q.revision)) {
      fail("E_QUERY_STRUCTURE", `${what}: unknown revision`);
    }
    if (q.kind === "hover" && !defsByRev.get(q.revision).has(q.def_id)) {
      fail("E_QUERY_UNKNOWN_DEF", `${what}: hover on unknown definition ${q.def_id}`);
    }
  }

  if (payload.responses.length !== queries.length) {
    fail("E_QUERY_STRUCTURE", "responses count must equal query count");
  }

  const seenCache = new Set();
  for (let qi = 0; qi < queries.length; qi++) {
    const q = queries[qi];
    const resp = payload.responses[qi];
    const what = `response ${qi}`;
    hasExactKeys(
      resp,
      [
        "seq", "revision", "kind", "cache_hit",
        "changed_sigs", "changed_bodies", "rechecked_defs", "result",
      ],
      "E_QUERY_STRUCTURE",
      what
    );
    if (resp.seq !== q.seq || resp.revision !== q.revision || resp.kind !== q.kind) {
      fail("E_QUERY_STRUCTURE", `${what}: does not match its query`);
    }
    const defKey = q.kind === "hover" ? q.def_id : "";
    const cacheKey = `${q.revision}\u0000${q.kind}\u0000${defKey}`;
    const expectedCacheHit = seenCache.has(cacheKey);
    seenCache.add(cacheKey);
    if (typeof resp.cache_hit !== "boolean" || resp.cache_hit !== expectedCacheHit) {
      fail("E_QUERY_CACHE", `${what}: wrong cache_hit decision`);
    }

    const inval = invalidationByRev.get(q.revision);
    if (canon(resp.changed_sigs) !== canon(inval.changed_sigs)) {
      fail("E_QUERY_INVALIDATION", `${what}: changed_sigs mismatch`);
    }
    if (canon(resp.changed_bodies) !== canon(inval.changed_bodies)) {
      fail("E_QUERY_INVALIDATION", `${what}: changed_bodies mismatch`);
    }
    if (canon(resp.rechecked_defs) !== canon(inval.rechecked_defs)) {
      fail("E_QUERY_INVALIDATION", `${what}: rechecked_defs mismatch`);
    }

    if (q.kind === "definition_fingerprints") {
      const expected = fingerprintsByRev.get(q.revision);
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_HASH", `${what}: fingerprint result mismatch`);
      }
    } else if (q.kind === "hover") {
      const def = defsByRev.get(q.revision).get(q.def_id);
      const fp = fingerprint(def);
      const expected = {
        id: def.id,
        signature: def.signature,
        signature_hash: fp.signature_hash,
        body_hash: fp.body_hash,
      };
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_HASH", `${what}: hover result mismatch`);
      }
    } else if (q.kind === "diagnostics") {
      const expected = revisionsByNum.get(q.revision).diagnostics;
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_DIAGNOSTICS", `${what}: diagnostics result mismatch`);
      }
    } else if (q.kind === "affected") {
      const expected = affectedFor(q.revision);
      if (canon(resp.result) !== canon(expected)) {
        fail("E_QUERY_AFFECTED", `${what}: affected result mismatch`);
      }
    }
  }

  const latest = normalizedRevisions[normalizedRevisions.length - 1];
  const latestFingerprints = fingerprintsByRev.get(latest.revision);
  const latestInvalidation = invalidationByRev.get(latest.revision);
  const cacheHitSeqs = [];
  for (const resp of payload.responses) {
    if (resp.cache_hit === true) cacheHitSeqs.push(resp.seq);
  }
  const result = {
    valid: true,
    query_count: payload.responses.length,
    latest_revision: latest.revision,
    latest_fingerprints: latestFingerprints,
    cache_hit_seqs: cacheHitSeqs,
    changed_bodies_at_latest: latestInvalidation.changed_bodies,
    latest_affected_tests: affectedFor(latest.revision).affected_tests,
    latest_diagnostics: latest.diagnostics,
  };
  process.stdout.write(canon(result));
}

main();
