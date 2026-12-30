// Independent Side B for 03-trait-identity (slime.traits v1): coherence + resolver.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";
import crypto from "node:crypto";

const PARAM_RE = /^\$[0-9]+$/;
const TRAIT_ID_RE = /^trait:[0-9a-f]{64}$/;
const IMPL_ID_RE = /^impl:[0-9a-f]{64}$/;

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
  if (env.contract !== "slime.traits") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function sha256Hex(s) {
  return crypto.createHash("sha256").update(Buffer.from(s, "utf8")).digest("hex");
}

function checkMethodArray(methods, what) {
  if (!Array.isArray(methods)) fail("E_TRAIT_STRUCTURE", `${what}: methods must be an array`);
  for (let i = 0; i < methods.length; i++) {
    const m = methods[i];
    hasExactKeys(m, ["name", "params", "ret"], "E_TRAIT_STRUCTURE", `${what} method ${i}`);
    if (typeof m.name !== "string" || m.name.length === 0) {
      fail("E_TRAIT_STRUCTURE", `${what}: method name must be non-empty`);
    }
    if (!Array.isArray(m.params) || !m.params.every((p) => typeof p === "string" && p.length > 0)) {
      fail("E_TRAIT_STRUCTURE", `${what}: method params must be non-empty strings`);
    }
    if (typeof m.ret !== "string" || m.ret.length === 0) {
      fail("E_TRAIT_STRUCTURE", `${what}: method ret must be non-empty`);
    }
    if (i > 0) {
      if (cmpCodePoints(methods[i - 1].name, m.name) >= 0) {
        fail("E_TRAIT_STRUCTURE", `${what}: methods must be sorted by unique name`);
      }
    }
  }
  return methods;
}

function checkClauses(clauses, what) {
  if (!Array.isArray(clauses) || !clauses.every((c) => typeof c === "string")) {
    fail("E_TRAIT_STRUCTURE", `${what}: where_clauses must be strings`);
  }
  for (let i = 1; i < clauses.length; i++) {
    if (cmpCodePoints(clauses[i - 1], clauses[i]) >= 0) {
      fail("E_TRAIT_STRUCTURE", `${what}: where_clauses must be sorted and unique`);
    }
  }
  return clauses;
}

function checkDenseParams(params, what) {
  if (!Array.isArray(params)) fail("E_TRAIT_STRUCTURE", `${what}: params must be an array`);
  for (let i = 0; i < params.length; i++) {
    if (typeof params[i] !== "string" || !PARAM_RE.test(params[i]) || params[i] !== `$${i}`) {
      fail("E_TRAIT_STRUCTURE", `${what}: params must be $0..$n-1`);
    }
  }
  return params;
}

function checkStrings(arr, what) {
  if (!Array.isArray(arr) || !arr.every((s) => typeof s === "string" && s.length > 0)) {
    fail("E_TRAIT_STRUCTURE", `${what}: expected array of non-empty strings`);
  }
  return arr;
}

function substituteParams(text, args, what) {
  return text.replace(/\$([0-9]+)(?![A-Za-z0-9_])/g, (_m, digits) => {
    const idx = Number(digits);
    if (idx >= args.length) fail("E_TRAIT_STRUCTURE", `${what}: type parameter index out of range`);
    return args[idx];
  });
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["trait", "impls", "query"], "E_TRAIT_STRUCTURE", "payload");

  hasExactKeys(payload.trait, ["id", "key"], "E_TRAIT_STRUCTURE", "trait");
  if (typeof payload.trait.id !== "string" || !TRAIT_ID_RE.test(payload.trait.id)) {
    fail("E_TRAIT_ID", "malformed trait id");
  }
  const tk = payload.trait.key;
  hasExactKeys(
    tk,
    ["kind", "package", "module", "name", "params", "where_clauses", "methods"],
    "E_TRAIT_STRUCTURE",
    "trait.key"
  );
  if (tk.kind !== "trait") fail("E_TRAIT_STRUCTURE", "trait key kind must be trait");
  for (const field of ["package", "module", "name"]) {
    if (typeof tk[field] !== "string" || tk[field].length === 0) {
      fail("E_TRAIT_STRUCTURE", `trait key ${field} must be non-empty`);
    }
  }
  checkDenseParams(tk.params, "trait params");
  checkClauses(tk.where_clauses, "trait where_clauses");
  checkMethodArray(tk.methods, "trait");
  const traitHash = `trait:${sha256Hex(canon(tk))}`;
  if (payload.trait.id !== traitHash) fail("E_TRAIT_ID", "trait id does not match canonical key hash");

  if (!Array.isArray(payload.impls)) fail("E_TRAIT_STRUCTURE", "impls must be an array");
  const impls = payload.impls;
  const coherenceKeys = new Set();
  const validatedImpls = [];
  for (let i = 0; i < impls.length; i++) {
    const entry = impls[i];
    const what = `impl ${i}`;
    hasExactKeys(entry, ["id", "key"], "E_TRAIT_STRUCTURE", what);
    if (typeof entry.id !== "string" || !IMPL_ID_RE.test(entry.id)) {
      fail("E_TRAIT_ID", `${what}: malformed impl id`);
    }
    const ik = entry.key;
    hasExactKeys(
      ik,
      [
        "kind", "package", "module", "trait_id", "trait_args",
        "self_type", "params", "where_clauses", "methods",
      ],
      "E_TRAIT_STRUCTURE",
      `${what}.key`
    );
    if (ik.kind !== "impl") fail("E_TRAIT_STRUCTURE", `${what}: impl key kind must be impl`);
    for (const field of ["package", "module"]) {
      if (typeof ik[field] !== "string" || ik[field].length === 0) {
        fail("E_TRAIT_STRUCTURE", `${what}: bad ${field}`);
      }
    }
    if (typeof ik.trait_id !== "string" || !TRAIT_ID_RE.test(ik.trait_id)) {
      fail("E_TRAIT_STRUCTURE", `${what}: bad trait_id reference`);
    }
    checkStrings(ik.trait_args, `${what}.trait_args`);
    if (typeof ik.self_type !== "string" || ik.self_type.length === 0) {
      fail("E_TRAIT_STRUCTURE", `${what}: bad self_type`);
    }
    checkDenseParams(ik.params, `${what}.params`);
    checkClauses(ik.where_clauses, `${what}.where_clauses`);
    checkMethodArray(ik.methods, what);

    const implHash = `impl:${sha256Hex(canon(ik))}`;
    if (entry.id !== implHash) fail("E_TRAIT_ID", `${what}: impl id does not match canonical key hash`);
    if (i > 0 && cmpCodePoints(impls[i - 1].id, entry.id) >= 0) {
      fail("E_TRAIT_STRUCTURE", "impls must be sorted by unique id");
    }
    if (ik.trait_id !== payload.trait.id) {
      fail("E_TRAIT_UNRESOLVED", `${what}: refers to a trait not present in the message`);
    }
    if (ik.trait_args.length !== tk.params.length) {
      fail("E_TRAIT_STRUCTURE", `${what}: trait_args arity mismatch`);
    }
    const ckey = canon([ik.trait_id, ik.trait_args, ik.self_type]);
    if (coherenceKeys.has(ckey)) fail("E_TRAIT_COHERENCE", `${what}: duplicate coherence key`);
    coherenceKeys.add(ckey);

    // Method conformance against the substituted trait methods.
    const expected = new Map();
    for (const m of tk.methods) {
      expected.set(m.name, {
        params: m.params.map((p) => substituteParams(p, ik.trait_args, what)),
        ret: substituteParams(m.ret, ik.trait_args, what),
      });
    }
    if (ik.methods.length !== expected.size) {
      fail("E_TRAIT_SIGNATURE", `${what}: impl methods do not match trait methods`);
    }
    for (const m of ik.methods) {
      if (!expected.has(m.name)) fail("E_TRAIT_SIGNATURE", `${what}: extra method ${m.name}`);
      const exp = expected.get(m.name);
      if (m.params.length !== exp.params.length || m.params.some((p, j) => p !== exp.params[j])) {
        fail("E_TRAIT_SIGNATURE", `${what}: method ${m.name} params mismatch`);
      }
      if (m.ret !== exp.ret) fail("E_TRAIT_SIGNATURE", `${what}: method ${m.name} return mismatch`);
    }
    validatedImpls.push({ id: entry.id, key: ik });
  }

  const q = payload.query;
  hasExactKeys(q, ["trait", "trait_args", "self_type", "method"], "E_TRAIT_STRUCTURE", "query");
  hasExactKeys(q.trait, ["package", "module", "name"], "E_TRAIT_STRUCTURE", "query.trait");
  for (const field of ["package", "module", "name"]) {
    if (typeof q.trait[field] !== "string" || q.trait[field].length === 0) {
      fail("E_TRAIT_STRUCTURE", `query.trait.${field} must be non-empty`);
    }
  }
  checkStrings(q.trait_args, "query.trait_args");
  if (typeof q.self_type !== "string" || q.self_type.length === 0) {
    fail("E_TRAIT_STRUCTURE", "query.self_type must be non-empty");
  }
  if (typeof q.method !== "string" || q.method.length === 0) {
    fail("E_TRAIT_STRUCTURE", "query.method must be non-empty");
  }
  if (q.trait.package !== tk.package || q.trait.module !== tk.module || q.trait.name !== tk.name) {
    fail("E_TRAIT_UNRESOLVED", "query references an undeclared trait");
  }
  if (q.trait_args.length !== tk.params.length) {
    fail("E_TRAIT_STRUCTURE", "query trait_args arity mismatch");
  }
  let matched = null;
  for (const impl of validatedImpls) {
    const ik = impl.key;
    if (
      ik.trait_args.length === q.trait_args.length &&
      ik.trait_args.every((a, idx) => a === q.trait_args[idx]) &&
      ik.self_type === q.self_type
    ) {
      matched = impl;
      break;
    }
  }
  if (!matched) fail("E_TRAIT_UNRESOLVED", "no coherent impl matches the query");
  const method = matched.key.methods.find((m) => m.name === q.method);
  if (!method) fail("E_TRAIT_UNRESOLVED", "matched impl has no requested method");

  const result = {
    trait_id: payload.trait.id,
    impl_id: matched.id,
    method: q.method,
    self_type: q.self_type,
    signature: { params: method.params, ret: method.ret },
    resolved_sig: `(${method.params.join(", ")}) -> ${method.ret}`,
    coherent: true,
  };
  process.stdout.write(canon(result));
}

main();
