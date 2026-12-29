#!/usr/bin/env node
// Side B for contract 10: validates the manifest graph and enforces capability/trusted grants.
import fs from "node:fs";

const CATALOG = new Set(["Fs", "Net", "Db", "Clock", "Env", "Input", "Gpu", "Random", "Stdio"]);
const SEMVER = /^[0-9]+\.[0-9]+\.[0-9]+$/;
const SIMPLE = new Set(["Clock", "Input", "Gpu", "Random", "Stdio"]);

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
  return typeof v === "number" && Number.isInteger(v);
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
  if (obj.contract !== "slime.package") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function checkCapList(list, what) {
  if (!Array.isArray(list) || list.some((c) => typeof c !== "string")) fail("E_PACKAGE_STRUCTURE", `${what}: capability list required`);
  for (const cap of list) if (!CATALOG.has(cap)) fail("E_PACKAGE_CAPABILITY_UNKNOWN", `${what}: unknown capability ${cap}`);
  const sorted = [...new Set(list)].sort();
  if (JSON.stringify(sorted) !== JSON.stringify(list)) fail("E_PACKAGE_NONCANONICAL", `${what}: capabilities must be sorted and unique`);
  return list;
}

function checkGrant(grant, what) {
  if (!isObj(grant) || typeof grant.capability !== "string" || !CATALOG.has(grant.capability)) {
    fail("E_PACKAGE_GRANT", `${what}: invalid grant`);
  }
  const cap = grant.capability;
  if (cap === "Fs") {
    checkKeys(grant, ["capability", "readonly", "root"], "E_PACKAGE_GRANT", what);
    if (typeof grant.root !== "string" || !grant.root || typeof grant.readonly !== "boolean") {
      fail("E_PACKAGE_GRANT", `${what}: Fs grant malformed`);
    }
  } else if (cap === "Net") {
    checkKeys(grant, ["capability", "host", "mode", "port"], "E_PACKAGE_GRANT", what);
    if (typeof grant.host !== "string" || !grant.host || !["connect", "listen"].includes(grant.mode) ||
        !isInt(grant.port) || grant.port < 1 || grant.port > 65535) {
      fail("E_PACKAGE_GRANT", `${what}: Net grant malformed`);
    }
  } else if (cap === "Db") {
    checkKeys(grant, ["capability", "path"], "E_PACKAGE_GRANT", what);
    if (typeof grant.path !== "string" || !grant.path) fail("E_PACKAGE_GRANT", `${what}: Db grant needs path`);
  } else if (cap === "Env") {
    checkKeys(grant, ["capability", "names"], "E_PACKAGE_GRANT", what);
    if (!Array.isArray(grant.names) || grant.names.some((n) => typeof n !== "string" || !n)) {
      fail("E_PACKAGE_GRANT", `${what}: Env names must be strings`);
    }
    const sorted = [...new Set(grant.names)].sort();
    if (JSON.stringify(sorted) !== JSON.stringify(grant.names)) {
      fail("E_PACKAGE_GRANT", `${what}: Env names must be sorted and unique`);
    }
  } else if (SIMPLE.has(cap)) {
    checkKeys(grant, ["capability"], "E_PACKAGE_GRANT", what);
  } else {
    fail("E_PACKAGE_GRANT", `${what}: grant capability cannot carry fields`);
  }
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["edges", "packages", "root"], "E_PACKAGE_STRUCTURE", "payload");
  if (typeof payload.root !== "string" || !payload.root) fail("E_PACKAGE_STRUCTURE", "root required");
  if (!Array.isArray(payload.packages) || payload.packages.length === 0) fail("E_PACKAGE_STRUCTURE", "packages required");
  if (!Array.isArray(payload.edges)) fail("E_PACKAGE_STRUCTURE", "edges must be a list");

  const packages = new Map();
  let previousPkg = null;
  for (const [idx, pkg] of payload.packages.entries()) {
    checkKeys(pkg, ["edition", "name", "requires", "trusted", "version"], "E_PACKAGE_STRUCTURE", `packages[${idx}]`);
    if (typeof pkg.name !== "string" || !pkg.name) fail("E_PACKAGE_STRUCTURE", "package name required");
    if (packages.has(pkg.name)) fail("E_PACKAGE_NONCANONICAL", `duplicate package ${pkg.name}`);
    if (previousPkg !== null && previousPkg >= pkg.name) fail("E_PACKAGE_NONCANONICAL", "packages must be sorted by name");
    previousPkg = pkg.name;
    if (typeof pkg.version !== "string" || !SEMVER.test(pkg.version)) fail("E_PACKAGE_STRUCTURE", `package ${pkg.name}: bad version`);
    if (!["0.4", "0.5"].includes(pkg.edition)) fail("E_PACKAGE_STRUCTURE", `package ${pkg.name}: bad edition`);
    if (typeof pkg.trusted !== "boolean") fail("E_PACKAGE_STRUCTURE", `package ${pkg.name}: trusted must be bool`);
    checkCapList(pkg.requires, `package ${pkg.name}`);
    packages.set(pkg.name, pkg);
  }
  if (!packages.has(payload.root)) fail("E_PACKAGE_UNKNOWN", `root package ${payload.root} missing`);

  const edges = [];
  const edgesByParent = new Map();
  let previousEdge = null;
  for (const [idx, edge] of payload.edges.entries()) {
    checkKeys(edge, ["alias", "allow_trusted", "capabilities", "child", "grants", "parent", "source"], "E_PACKAGE_STRUCTURE", `edges[${idx}]`);
    for (const field of ["parent", "alias", "child"]) {
      if (typeof edge[field] !== "string" || !edge[field]) fail("E_PACKAGE_STRUCTURE", `edges[${idx}].${field} required`);
    }
    if (!packages.has(edge.parent)) fail("E_PACKAGE_UNKNOWN", `edge ${edge.parent}->${edge.child}: unknown parent`);
    if (!packages.has(edge.child)) fail("E_PACKAGE_UNKNOWN", `edge ${edge.parent}->${edge.child}: unknown child`);
    checkKeys(edge.source, ["kind", "value"], "E_PACKAGE_STRUCTURE", `edges[${idx}].source`);
    if (!["path", "vendor", "git", "registry"].includes(edge.source.kind) ||
        typeof edge.source.value !== "string" || !edge.source.value) {
      fail("E_PACKAGE_STRUCTURE", `edges[${idx}].source malformed`);
    }
    checkCapList(edge.capabilities, `edge ${edge.parent}->${edge.child}`);
    if (typeof edge.allow_trusted !== "boolean") fail("E_PACKAGE_STRUCTURE", `edges[${idx}].allow_trusted must be bool`);
    if (!Array.isArray(edge.grants)) fail("E_PACKAGE_STRUCTURE", `edges[${idx}].grants must be a list`);
    const seenGrants = new Set();
    let previousGrant = null;
    for (const [gi, grant] of edge.grants.entries()) {
      checkGrant(grant, `edges[${idx}].grants[${gi}]`);
      const key = canon(grant);
      if (seenGrants.has(key)) fail("E_PACKAGE_NONCANONICAL", `edge ${edge.parent}->${edge.child}: duplicate grant`);
      if (previousGrant !== null && previousGrant >= key) fail("E_PACKAGE_NONCANONICAL", `edge ${edge.parent}->${edge.child}: grants not sorted`);
      seenGrants.add(key);
      previousGrant = key;
    }
    const edgeKey = `${edge.parent}\u0000${edge.alias}`;
    if (previousEdge !== null && previousEdge >= edgeKey) {
      fail("E_PACKAGE_NONCANONICAL", "edges must be sorted by (parent, alias) with unique aliases");
    }
    previousEdge = edgeKey;
    edges.push(edge);
    if (!edgesByParent.has(edge.parent)) edgesByParent.set(edge.parent, []);
    edgesByParent.get(edge.parent).push(edge);
  }

  // Cycle detection across the whole package graph.
  const color = new Map();
  const visit = (name) => {
    color.set(name, 1);
    for (const edge of edgesByParent.get(name) || []) {
      const c = color.get(edge.child) || 0;
      if (c === 1) fail("E_PACKAGE_CYCLE", `dependency cycle through ${edge.child}`);
      if (c === 0) visit(edge.child);
    }
    color.set(name, 2);
  };
  for (const name of [...packages.keys()].sort()) {
    if ((color.get(name) || 0) === 0) visit(name);
  }

  // Reachable closure.
  const closure = new Set();
  const gather = (name) => {
    if (closure.has(name)) return;
    closure.add(name);
    for (const edge of edgesByParent.get(name) || []) gather(edge.child);
  };
  gather(payload.root);

  // Transitive capability requirements and trusted closures.
  const reqMemo = new Map();
  const reqOf = (name) => {
    if (reqMemo.has(name)) return reqMemo.get(name);
    const set = new Set(packages.get(name).requires);
    for (const edge of edgesByParent.get(name) || []) {
      for (const cap of reqOf(edge.child)) set.add(cap);
    }
    const sorted = [...set].sort();
    reqMemo.set(name, sorted);
    return sorted;
  };
  const trustedMemo = new Map();
  const trustedOf = (name) => {
    if (trustedMemo.has(name)) return trustedMemo.get(name);
    const set = new Set();
    if (packages.get(name).trusted) set.add(name);
    for (const edge of edgesByParent.get(name) || []) {
      for (const trusted of trustedOf(edge.child)) set.add(trusted);
    }
    const sorted = [...set].sort();
    trustedMemo.set(name, sorted);
    return sorted;
  };

  const edgeGrants = {};
  const grantList = [];
  for (const edge of edges) {
    const allowed = new Set(edge.capabilities);
    for (const grant of edge.grants) allowed.add(grant.capability);
    const required = reqOf(edge.child);
    const missing = required.filter((cap) => !allowed.has(cap));
    if (missing.length > 0) {
      fail("E_PACKAGE_CAPABILITY", `edge ${edge.parent}->${edge.alias}: missing grants [${missing.join(", ")}]`);
    }
    const trusted = trustedOf(edge.child);
    if (trusted.length > 0 && !edge.allow_trusted) {
      fail("E_PACKAGE_TRUSTED", `edge ${edge.parent}->${edge.alias}: trusted closure [${trusted.join(", ")}] not allowed`);
    }
    const key = `${edge.parent}->${edge.alias}`;
    edgeGrants[key] = [...allowed].sort();
    for (const grant of edge.grants) {
      grantList.push({edge: key, grant});
    }
  }
  grantList.sort((a, b) => (a.edge < b.edge ? -1 : a.edge > b.edge ? 1 : canon(a.grant) < canon(b.grant) ? -1 : canon(a.grant) > canon(b.grant) ? 1 : 0));
  fs.writeSync(1, canon({
    admitted: true,
    root: payload.root,
    closure: [...closure].sort(),
    edge_grants: edgeGrants,
    grants: grantList,
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
