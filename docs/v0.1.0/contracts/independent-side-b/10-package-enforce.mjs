// Independent Side B for 10-package-grants (slime.package v1): grant enforcer.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const CATALOG = new Set(["Fs", "Net", "Db", "Clock", "Env", "Input", "Gpu", "Random", "Stdio"]);
const SOURCE_KINDS = new Set(["path", "vendor", "git", "registry"]);
const VERSION_RE = /^[0-9]+\.[0-9]+\.[0-9]+$/;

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

function isInt(v, min = null, max = null) {
  if (typeof v !== "number" || !Number.isInteger(v)) return false;
  if (min !== null && v < min) return false;
  if (max !== null && v > max) return false;
  return true;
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
  if (env.contract !== "slime.package") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function checkCapabilityList(list, what) {
  if (!Array.isArray(list)) fail("E_PACKAGE_STRUCTURE", `${what}: must be an array`);
  for (let i = 0; i < list.length; i++) {
    if (typeof list[i] !== "string") fail("E_PACKAGE_STRUCTURE", `${what}: capabilities must be strings`);
    if (!CATALOG.has(list[i])) fail("E_PACKAGE_CAPABILITY_UNKNOWN", `${what}: unknown capability ${list[i]}`);
    if (i > 0 && cmpCodePoints(list[i - 1], list[i]) >= 0) {
      fail("E_PACKAGE_NONCANONICAL", `${what}: capabilities must be sorted and unique`);
    }
  }
  return list;
}

function checkGrant(g, what) {
  if (!isObj(g)) fail("E_PACKAGE_GRANT", `${what}: grant must be an object`);
  if (typeof g.capability !== "string") fail("E_PACKAGE_GRANT", `${what}: grant needs capability`);
  if (!CATALOG.has(g.capability)) {
    fail("E_PACKAGE_CAPABILITY_UNKNOWN", `${what}: unknown capability ${g.capability}`);
  }
  switch (g.capability) {
    case "Fs": {
      hasExactKeys(g, ["capability", "root", "readonly"], "E_PACKAGE_GRANT", what);
      if (typeof g.root !== "string" || g.root.length === 0) fail("E_PACKAGE_GRANT", `${what}: bad root`);
      if (typeof g.readonly !== "boolean") fail("E_PACKAGE_GRANT", `${what}: readonly must be boolean`);
      return g;
    }
    case "Net": {
      hasExactKeys(g, ["capability", "host", "mode", "port"], "E_PACKAGE_GRANT", what);
      if (typeof g.host !== "string" || g.host.length === 0) fail("E_PACKAGE_GRANT", `${what}: bad host`);
      if (g.mode !== "connect" && g.mode !== "listen") fail("E_PACKAGE_GRANT", `${what}: bad mode`);
      if (!isInt(g.port, 1, 65535)) fail("E_PACKAGE_GRANT", `${what}: bad port`);
      return g;
    }
    case "Db": {
      hasExactKeys(g, ["capability", "path"], "E_PACKAGE_GRANT", what);
      if (typeof g.path !== "string" || g.path.length === 0) fail("E_PACKAGE_GRANT", `${what}: bad path`);
      return g;
    }
    case "Env": {
      hasExactKeys(g, ["capability", "names"], "E_PACKAGE_GRANT", what);
      if (!Array.isArray(g.names)) fail("E_PACKAGE_GRANT", `${what}: names must be an array`);
      for (let i = 0; i < g.names.length; i++) {
        if (typeof g.names[i] !== "string" || g.names[i].length === 0) {
          fail("E_PACKAGE_GRANT", `${what}: env names must be non-empty strings`);
        }
        if (i > 0 && cmpCodePoints(g.names[i - 1], g.names[i]) >= 0) {
          fail("E_PACKAGE_NONCANONICAL", `${what}: env names must be sorted and unique`);
        }
      }
      return g;
    }
    default: {
      hasExactKeys(g, ["capability"], "E_PACKAGE_GRANT", what);
      return g;
    }
  }
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["root", "packages", "edges"], "E_PACKAGE_STRUCTURE", "payload");
  if (typeof payload.root !== "string" || payload.root.length === 0) {
    fail("E_PACKAGE_STRUCTURE", "root must be non-empty");
  }
  if (!Array.isArray(payload.packages)) fail("E_PACKAGE_STRUCTURE", "packages must be an array");
  if (!Array.isArray(payload.edges)) fail("E_PACKAGE_STRUCTURE", "edges must be an array");

  const packages = new Map();
  for (let i = 0; i < payload.packages.length; i++) {
    const p = payload.packages[i];
    const what = `package ${i}`;
    hasExactKeys(p, ["name", "version", "edition", "trusted", "requires"], "E_PACKAGE_STRUCTURE", what);
    if (typeof p.name !== "string" || p.name.length === 0) fail("E_PACKAGE_STRUCTURE", `${what}: bad name`);
    if (typeof p.version !== "string" || !VERSION_RE.test(p.version)) {
      fail("E_PACKAGE_STRUCTURE", `${what}: bad version`);
    }
    if (p.edition !== "0.4" && p.edition !== "0.5") fail("E_PACKAGE_STRUCTURE", `${what}: bad edition`);
    if (typeof p.trusted !== "boolean") fail("E_PACKAGE_STRUCTURE", `${what}: trusted must be boolean`);
    checkCapabilityList(p.requires, `${what}.requires`);
    if (packages.has(p.name)) fail("E_PACKAGE_NONCANONICAL", `${what}: duplicate package name`);
    if (i > 0 && cmpCodePoints(payload.packages[i - 1].name, p.name) >= 0) {
      fail("E_PACKAGE_NONCANONICAL", "packages must be strictly sorted by unique name");
    }
    packages.set(p.name, {
      name: p.name,
      version: p.version,
      edition: p.edition,
      trusted: p.trusted,
      requires: p.requires,
    });
  }

  const edges = [];
  for (let i = 0; i < payload.edges.length; i++) {
    const e = payload.edges[i];
    const what = `edge ${i}`;
    hasExactKeys(
      e,
      ["parent", "alias", "child", "source", "capabilities", "grants", "allow_trusted"],
      "E_PACKAGE_STRUCTURE",
      what
    );
    for (const field of ["parent", "alias", "child"]) {
      if (typeof e[field] !== "string" || e[field].length === 0) {
        fail("E_PACKAGE_STRUCTURE", `${what}: bad ${field}`);
      }
    }
    hasExactKeys(e.source, ["kind", "value"], "E_PACKAGE_STRUCTURE", `${what}.source`);
    if (!SOURCE_KINDS.has(e.source.kind)) fail("E_PACKAGE_STRUCTURE", `${what}: bad source kind`);
    if (typeof e.source.value !== "string" || e.source.value.length === 0) {
      fail("E_PACKAGE_STRUCTURE", `${what}: bad source value`);
    }
    if (typeof e.allow_trusted !== "boolean") {
      fail("E_PACKAGE_STRUCTURE", `${what}: allow_trusted must be boolean`);
    }
    checkCapabilityList(e.capabilities, `${what}.capabilities`);
    if (!Array.isArray(e.grants)) fail("E_PACKAGE_GRANT", `${what}: grants must be an array`);
    const grantKeys = [];
    for (let gi = 0; gi < e.grants.length; gi++) {
      checkGrant(e.grants[gi], `${what}.grants[${gi}]`);
      const gk = canon(e.grants[gi]);
      if (gi > 0 && cmpCodePoints(grantKeys[gi - 1], gk) >= 0) {
        fail("E_PACKAGE_NONCANONICAL", `${what}: grants must be sorted by canonical JSON and unique`);
      }
      grantKeys.push(gk);
    }
    if (i > 0) {
      const prev = payload.edges[i - 1];
      const cmp = cmpCodePoints(prev.parent, e.parent) || cmpCodePoints(prev.alias, e.alias);
      if (cmp >= 0) fail("E_PACKAGE_NONCANONICAL", "edges must be strictly sorted by (parent, alias)");
    }
    edges.push({
      parent: e.parent,
      alias: e.alias,
      child: e.child,
      source: e.source,
      capabilities: e.capabilities,
      grants: e.grants,
      allow_trusted: e.allow_trusted,
    });
  }

  if (!packages.has(payload.root)) fail("E_PACKAGE_UNKNOWN", "root package is missing");
  for (const e of edges) {
    if (!packages.has(e.parent)) fail("E_PACKAGE_UNKNOWN", `unknown parent package ${e.parent}`);
    if (!packages.has(e.child)) fail("E_PACKAGE_UNKNOWN", `unknown child package ${e.child}`);
  }

  // Whole-graph cycle check (including unreachable packages).
  const outgoing = new Map();
  for (const name of packages.keys()) outgoing.set(name, []);
  for (const e of edges) outgoing.get(e.parent).push(e.child);
  const color = new Map();
  const visit = (name) => {
    color.set(name, 1);
    for (const child of outgoing.get(name)) {
      const c = color.get(child) || 0;
      if (c === 1) fail("E_PACKAGE_CYCLE", "package dependency graph has a cycle");
      if (c === 0) visit(child);
    }
    color.set(name, 2);
  };
  for (const name of packages.keys()) {
    if ((color.get(name) || 0) === 0) visit(name);
  }

  const requiredMemo = new Map();
  const required = (name) => {
    if (requiredMemo.has(name)) return requiredMemo.get(name);
    const out = new Set(packages.get(name).requires);
    for (const child of outgoing.get(name)) {
      for (const cap of required(child)) out.add(cap);
    }
    requiredMemo.set(name, out);
    return out;
  };

  const trustedMemo = new Map();
  const trustedClosure = (name) => {
    if (trustedMemo.has(name)) return trustedMemo.get(name);
    const out = new Set();
    if (packages.get(name).trusted) out.add(name);
    for (const child of outgoing.get(name)) {
      for (const t of trustedClosure(child)) out.add(t);
    }
    trustedMemo.set(name, out);
    return out;
  };

  for (const e of edges) {
    const granted = new Set([...e.capabilities, ...e.grants.map((g) => g.capability)]);
    for (const cap of required(e.child)) {
      if (!granted.has(cap)) {
        fail("E_PACKAGE_CAPABILITY", `edge ${e.parent}->${e.alias} does not grant ${cap} for ${e.child}`);
      }
    }
    if (trustedClosure(e.child).size > 0 && !e.allow_trusted) {
      fail("E_PACKAGE_TRUSTED", `edge ${e.parent}->${e.alias} reaches trusted code without allow_trusted`);
    }
  }

  // Reachable closure from root.
  const reachable = new Set();
  const stack = [payload.root];
  while (stack.length > 0) {
    const cur = stack.pop();
    if (reachable.has(cur)) continue;
    reachable.add(cur);
    for (const child of outgoing.get(cur)) stack.push(child);
  }
  const closure = [...reachable].sort(cmpCodePoints);

  const edgeGrants = {};
  const grantEntries = [];
  for (const e of edges) {
    const key = `${e.parent}->${e.alias}`;
    const caps = new Set([...e.capabilities, ...e.grants.map((g) => g.capability)]);
    edgeGrants[key] = [...caps].sort(cmpCodePoints);
    for (const g of e.grants) grantEntries.push({ edge: key, grant: g });
  }
  grantEntries.sort((a, b) => cmpCodePoints(a.edge, b.edge) || cmpCodePoints(canon(a.grant), canon(b.grant)));

  const result = {
    admitted: true,
    root: payload.root,
    closure,
    edge_grants: edgeGrants,
    grants: grantEntries,
  };
  process.stdout.write(canon(result));
}

main();
