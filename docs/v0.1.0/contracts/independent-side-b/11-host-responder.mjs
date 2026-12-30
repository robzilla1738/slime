// Independent Side B for 11-platform-host (slime.host v1): native host responder.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const OPS = new Set([
  "clock.monotonic_ns", "fs.open", "fs.read", "fs.write", "fs.close",
  "net.tcp_connect", "process.env", "desktop.clipboard.read", "desktop.clipboard.write",
]);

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
  if (env.contract !== "slime.host") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function safeRootPath(path) {
  if (path.length === 0) return false;
  if (path.startsWith("/") || path.startsWith("\\") || path.includes("\\")) return false;
  if (path.split("/").includes("..")) return false;
  return true;
}

function cmpRules(a, b) {
  return (
    cmpCodePoints(a.host, b.host) ||
    a.port - b.port ||
    cmpCodePoints(a.mode, b.mode)
  );
}

function validateSession(session) {
  hasExactKeys(session, ["id", "grants"], "E_HOST_STRUCTURE", "session");
  if (typeof session.id !== "string" || session.id.length === 0) {
    fail("E_HOST_STRUCTURE", "session.id must be non-empty");
  }
  const g = session.grants;
  hasExactKeys(g, ["clock", "fs", "net", "env", "desktop"], "E_HOST_STRUCTURE", "session.grants");
  if (typeof g.clock !== "boolean") fail("E_HOST_STRUCTURE", "grants.clock must be boolean");

  hasExactKeys(g.fs, ["roots", "open_limit"], "E_HOST_STRUCTURE", "grants.fs");
  if (!Array.isArray(g.fs.roots)) fail("E_HOST_STRUCTURE", "fs.roots must be an array");
  if (!isInt(g.fs.open_limit, 1)) fail("E_HOST_STRUCTURE", "fs.open_limit must be >= 1");
  for (let i = 0; i < g.fs.roots.length; i++) {
    const r = g.fs.roots[i];
    hasExactKeys(r, ["path", "readonly"], "E_HOST_STRUCTURE", `fs.roots[${i}]`);
    if (typeof r.path !== "string" || !safeRootPath(r.path)) {
      fail("E_HOST_STRUCTURE", "fs root path must be a safe relative path");
    }
    if (typeof r.readonly !== "boolean") fail("E_HOST_STRUCTURE", "fs root readonly must be boolean");
    if (i > 0 && cmpCodePoints(g.fs.roots[i - 1].path, r.path) >= 0) {
      fail("E_HOST_STRUCTURE", "fs.roots must be sorted by unique path");
    }
  }

  hasExactKeys(g.net, ["rules"], "E_HOST_STRUCTURE", "grants.net");
  if (!Array.isArray(g.net.rules)) fail("E_HOST_STRUCTURE", "net.rules must be an array");
  for (let i = 0; i < g.net.rules.length; i++) {
    const r = g.net.rules[i];
    hasExactKeys(r, ["host", "port", "mode"], "E_HOST_STRUCTURE", `net.rules[${i}]`);
    if (typeof r.host !== "string" || r.host.length === 0) fail("E_HOST_STRUCTURE", "bad net host");
    if (!isInt(r.port, 1, 65535)) fail("E_HOST_STRUCTURE", "bad net port");
    if (r.mode !== "connect" && r.mode !== "listen") fail("E_HOST_STRUCTURE", "bad net mode");
    if (i > 0 && cmpRules(g.net.rules[i - 1], r) >= 0) {
      fail("E_HOST_STRUCTURE", "net.rules must be sorted and unique");
    }
  }

  hasExactKeys(g.env, ["names"], "E_HOST_STRUCTURE", "grants.env");
  if (!Array.isArray(g.env.names)) fail("E_HOST_STRUCTURE", "env.names must be an array");
  for (let i = 0; i < g.env.names.length; i++) {
    if (typeof g.env.names[i] !== "string" || g.env.names[i].length === 0) {
      fail("E_HOST_STRUCTURE", "env names must be non-empty strings");
    }
    if (i > 0 && cmpCodePoints(g.env.names[i - 1], g.env.names[i]) >= 0) {
      fail("E_HOST_STRUCTURE", "env.names must be sorted and unique");
    }
  }

  hasExactKeys(g.desktop, ["clipboard"], "E_HOST_STRUCTURE", "grants.desktop");
  if (typeof g.desktop.clipboard !== "boolean") fail("E_HOST_STRUCTURE", "desktop.clipboard must be boolean");
  return session;
}

function validateArgs(op, args) {
  if (!isObj(args)) fail("E_HOST_STRUCTURE", "request args must be an object");
  switch (op) {
    case "clock.monotonic_ns":
      hasExactKeys(args, [], "E_HOST_STRUCTURE", "clock.monotonic_ns args");
      break;
    case "fs.open":
      hasExactKeys(args, ["path", "mode"], "E_HOST_STRUCTURE", "fs.open args");
      if (typeof args.path !== "string" || args.path.length === 0) {
        fail("E_HOST_STRUCTURE", "fs.open path must be non-empty");
      }
      if (args.mode !== "read" && args.mode !== "write") {
        fail("E_HOST_STRUCTURE", "fs.open mode must be read or write");
      }
      break;
    case "fs.read":
      hasExactKeys(args, ["handle", "max_bytes"], "E_HOST_STRUCTURE", "fs.read args");
      if (!isInt(args.handle, 1)) fail("E_HOST_STRUCTURE", "fs.read handle must be >= 1");
      if (!isInt(args.max_bytes, 0)) fail("E_HOST_STRUCTURE", "fs.read max_bytes must be >= 0");
      break;
    case "fs.write":
      hasExactKeys(args, ["handle", "text"], "E_HOST_STRUCTURE", "fs.write args");
      if (!isInt(args.handle, 1)) fail("E_HOST_STRUCTURE", "fs.write handle must be >= 1");
      if (typeof args.text !== "string") fail("E_HOST_STRUCTURE", "fs.write text must be string");
      break;
    case "fs.close":
      hasExactKeys(args, ["handle"], "E_HOST_STRUCTURE", "fs.close args");
      if (!isInt(args.handle, 1)) fail("E_HOST_STRUCTURE", "fs.close handle must be >= 1");
      break;
    case "net.tcp_connect":
      hasExactKeys(args, ["host", "port"], "E_HOST_STRUCTURE", "net.tcp_connect args");
      if (typeof args.host !== "string" || args.host.length === 0) {
        fail("E_HOST_STRUCTURE", "net.tcp_connect host must be non-empty");
      }
      if (!isInt(args.port, 1, 65535)) fail("E_HOST_STRUCTURE", "net.tcp_connect port out of range");
      break;
    case "process.env":
      hasExactKeys(args, ["name"], "E_HOST_STRUCTURE", "process.env args");
      if (typeof args.name !== "string" || args.name.length === 0) {
        fail("E_HOST_STRUCTURE", "process.env name must be non-empty");
      }
      break;
    case "desktop.clipboard.read":
      hasExactKeys(args, ["max_bytes"], "E_HOST_STRUCTURE", "desktop.clipboard.read args");
      if (!isInt(args.max_bytes, 0)) fail("E_HOST_STRUCTURE", "clipboard max_bytes must be >= 0");
      break;
    case "desktop.clipboard.write":
      hasExactKeys(args, ["text"], "E_HOST_STRUCTURE", "desktop.clipboard.write args");
      if (typeof args.text !== "string") fail("E_HOST_STRUCTURE", "clipboard text must be string");
      break;
    default:
      fail("E_HOST_UNKNOWN_OP", `unknown operation ${op}`);
  }
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["session", "requests"], "E_HOST_STRUCTURE", "payload");
  const session = validateSession(payload.session);
  if (!Array.isArray(payload.requests)) fail("E_HOST_STRUCTURE", "requests must be an array");

  let prevId = 0;
  for (let i = 0; i < payload.requests.length; i++) {
    const req = payload.requests[i];
    const what = `request ${i}`;
    hasExactKeys(req, ["request_id", "op", "args"], "E_HOST_STRUCTURE", what);
    if (!isInt(req.request_id, 1)) fail("E_HOST_STRUCTURE", `${what}: request_id must be positive`);
    if (req.request_id <= prevId) fail("E_HOST_STRUCTURE", `${what}: request ids must strictly increase`);
    prevId = req.request_id;
    if (typeof req.op !== "string" || !OPS.has(req.op)) {
      fail("E_HOST_UNKNOWN_OP", `${what}: unknown operation ${req.op}`);
    }
    validateArgs(req.op, req.args);
  }

  // Virtual host state, fresh for every batch.
  const grants = session.grants;
  let now = 1000000000;
  const files = new Map();
  files.set("data/config.txt", Buffer.from("hello", "utf8"));
  const handles = new Map();
  let nextHandle = 1;
  const virtualEnv = new Map([["LOG_LEVEL", "info"]]);
  let clipboard = "slime";

  const ok = (request_id, value) => ({ request_id, ok: true, value });
  const err = (request_id, code, message) => ({ request_id, ok: false, error: { code, message } });

  const resolvePath = (path) => {
    if (path.startsWith("/") || path.startsWith("\\") || path.includes("\\") || path.split("/").includes("..")) {
      return { error: "path_escape" };
    }
    const matches = grants.fs.roots.filter(
      (r) => path === r.path || path.startsWith(r.path + "/")
    );
    if (matches.length === 0) return { error: "permission_denied" };
    matches.sort((a, b) => b.path.length - a.path.length);
    return { root: matches[0] };
  };

  const responses = [];
  for (const req of payload.requests) {
    const { request_id: rid, op, args } = req;
    switch (op) {
      case "clock.monotonic_ns": {
        if (!grants.clock) {
          responses.push(err(rid, "permission_denied", "clock grant not given"));
          break;
        }
        const value = now;
        now += 1000000000;
        responses.push(ok(rid, { value }));
        break;
      }
      case "fs.open": {
        const p = resolvePath(args.path);
        if (p.error) {
          responses.push(err(rid, p.error, "path is not permitted"));
          break;
        }
        if (args.mode === "write" && p.root.readonly) {
          responses.push(err(rid, "permission_denied", "root is read-only"));
          break;
        }
        if (handles.size >= grants.fs.open_limit) {
          responses.push(err(rid, "limit_exceeded", "too many open handles"));
          break;
        }
        if (args.mode === "read" && !files.has(args.path)) {
          responses.push(err(rid, "not_found", "file not found"));
          break;
        }
        if (args.mode === "write") files.set(args.path, Buffer.alloc(0));
        const handle = nextHandle;
        nextHandle += 1;
        handles.set(handle, { path: args.path, offset: 0, mode: args.mode });
        responses.push(ok(rid, { handle }));
        break;
      }
      case "fs.read": {
        const h = handles.get(args.handle);
        if (!h) {
          responses.push(err(rid, "invalid_argument", "unknown or closed handle"));
          break;
        }
        if (args.max_bytes < 1 || args.max_bytes > 65536) {
          responses.push(err(rid, "limit_exceeded", "max_bytes must be 1..65536"));
          break;
        }
        const buf = files.get(h.path) || Buffer.alloc(0);
        if (h.offset >= buf.length) {
          responses.push(ok(rid, { text: "", eof: true }));
          break;
        }
        let end = Math.min(h.offset + args.max_bytes, buf.length);
        if (end < buf.length) {
          while (end > h.offset && (buf[end] & 0xc0) === 0x80) end -= 1;
        }
        const text = new TextDecoder("utf-8").decode(buf.subarray(h.offset, end));
        h.offset = end;
        const eof = h.offset >= buf.length;
        responses.push(ok(rid, { text, eof }));
        break;
      }
      case "fs.write": {
        const h = handles.get(args.handle);
        if (!h || h.mode !== "write") {
          responses.push(err(rid, "invalid_argument", "handle is not open for writing"));
          break;
        }
        const buf = files.get(h.path) || Buffer.alloc(0);
        const insert = Buffer.from(args.text, "utf8");
        const off = Math.min(h.offset, buf.length);
        const next = Buffer.concat([buf.subarray(0, off), insert, buf.subarray(off)]);
        files.set(h.path, next);
        h.offset = off + insert.length;
        responses.push(ok(rid, {}));
        break;
      }
      case "fs.close": {
        const h = handles.get(args.handle);
        if (!h) {
          responses.push(err(rid, "invalid_argument", "unknown or closed handle"));
          break;
        }
        handles.delete(args.handle);
        responses.push(ok(rid, {}));
        break;
      }
      case "net.tcp_connect": {
        const allowed = grants.net.rules.some(
          (r) => r.mode === "connect" && r.host === args.host && r.port === args.port
        );
        if (!allowed) {
          responses.push(err(rid, "permission_denied", "network connection not granted"));
          break;
        }
        responses.push(ok(rid, { connected: true, peer: `${args.host}:${args.port}` }));
        break;
      }
      case "process.env": {
        if (!grants.env.names.includes(args.name)) {
          responses.push(err(rid, "permission_denied", "environment name not granted"));
          break;
        }
        if (!virtualEnv.has(args.name)) {
          responses.push(err(rid, "not_found", "environment variable not found"));
          break;
        }
        responses.push(ok(rid, { value: virtualEnv.get(args.name) }));
        break;
      }
      case "desktop.clipboard.read": {
        if (!grants.desktop.clipboard) {
          responses.push(err(rid, "permission_denied", "clipboard grant not given"));
          break;
        }
        if (Buffer.byteLength(clipboard, "utf8") > args.max_bytes) {
          responses.push(err(rid, "limit_exceeded", "clipboard exceeds max_bytes"));
          break;
        }
        responses.push(ok(rid, { text: clipboard }));
        break;
      }
      case "desktop.clipboard.write": {
        if (!grants.desktop.clipboard) {
          responses.push(err(rid, "permission_denied", "clipboard grant not given"));
          break;
        }
        clipboard = args.text;
        responses.push(ok(rid, {}));
        break;
      }
      default:
        fail("E_HOST_UNKNOWN_OP", `unknown operation ${op}`);
    }
  }

  const envelope = {
    contract: "slime.host",
    encoding: "json",
    version: 1,
    payload: { responses },
  };
  process.stdout.write(canon(envelope));
}

main();
