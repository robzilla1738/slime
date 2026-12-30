#!/usr/bin/env node
// Side B for contract 11: grant-checked native host stub (handshake responder).
import fs from "node:fs";

const OPS = new Set([
  "clock.monotonic_ns", "fs.open", "fs.read", "fs.write", "fs.close",
  "net.tcp_connect", "process.env", "desktop.clipboard.read", "desktop.clipboard.write",
]);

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
  if (obj.contract !== "slime.host") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function parseGrants(raw) {
  checkKeys(raw, ["clock", "desktop", "env", "fs", "net"], "E_HOST_STRUCTURE", "grants");
  if (typeof raw.clock !== "boolean") fail("E_HOST_STRUCTURE", "grants.clock must be bool");
  checkKeys(raw.desktop, ["clipboard"], "E_HOST_STRUCTURE", "grants.desktop");
  if (typeof raw.desktop.clipboard !== "boolean") fail("E_HOST_STRUCTURE", "desktop.clipboard must be bool");
  checkKeys(raw.env, ["names"], "E_HOST_STRUCTURE", "grants.env");
  if (!Array.isArray(raw.env.names) || raw.env.names.some((n) => typeof n !== "string" || !n)) {
    fail("E_HOST_STRUCTURE", "env.names must be strings");
  }
  const envNames = [...new Set(raw.env.names)].sort();
  if (JSON.stringify(envNames) !== JSON.stringify(raw.env.names)) {
    fail("E_HOST_STRUCTURE", "env.names must be sorted and unique");
  }
  checkKeys(raw.fs, ["open_limit", "roots"], "E_HOST_STRUCTURE", "grants.fs");
  if (!isInt(raw.fs.open_limit) || raw.fs.open_limit < 1) fail("E_HOST_STRUCTURE", "fs.open_limit must be >= 1");
  if (!Array.isArray(raw.fs.roots)) fail("E_HOST_STRUCTURE", "fs.roots must be a list");
  let prevRoot = null;
  for (const root of raw.fs.roots) {
    checkKeys(root, ["path", "readonly"], "E_HOST_STRUCTURE", "fs root");
    if (typeof root.path !== "string" || !root.path || typeof root.readonly !== "boolean") {
      fail("E_HOST_STRUCTURE", "fs root malformed");
    }
    if (prevRoot !== null && prevRoot >= root.path) fail("E_HOST_STRUCTURE", "fs.roots must be sorted and unique");
    prevRoot = root.path;
  }
  checkKeys(raw.net, ["rules"], "E_HOST_STRUCTURE", "grants.net");
  if (!Array.isArray(raw.net.rules)) fail("E_HOST_STRUCTURE", "net.rules must be a list");
  let prevRule = null;
  for (const rule of raw.net.rules) {
    checkKeys(rule, ["host", "mode", "port"], "E_HOST_STRUCTURE", "net rule");
    if (typeof rule.host !== "string" || !rule.host || !["connect", "listen"].includes(rule.mode) ||
        !isInt(rule.port) || rule.port < 1 || rule.port > 65535) {
      fail("E_HOST_STRUCTURE", "net rule malformed");
    }
    const key = JSON.stringify([rule.host, rule.port, rule.mode]);
    if (prevRule !== null && prevRule >= key) fail("E_HOST_STRUCTURE", "net.rules must be sorted and unique");
    prevRule = key;
  }
  return raw;
}

function checkArgs(op, args) {
  if (op === "clock.monotonic_ns") {
    checkKeys(args, [], "E_HOST_STRUCTURE", "args");
  } else if (op === "fs.open") {
    checkKeys(args, ["mode", "path"], "E_HOST_STRUCTURE", "args");
    if (typeof args.path !== "string" || !args.path || !["read", "write"].includes(args.mode)) {
      fail("E_HOST_STRUCTURE", "fs.open args malformed");
    }
  } else if (op === "fs.read") {
    checkKeys(args, ["handle", "max_bytes"], "E_HOST_STRUCTURE", "args");
    if (!isInt(args.handle) || args.handle < 1 || !isInt(args.max_bytes) || args.max_bytes < 0) {
      fail("E_HOST_STRUCTURE", "fs.read args malformed");
    }
  } else if (op === "fs.write") {
    checkKeys(args, ["handle", "text"], "E_HOST_STRUCTURE", "args");
    if (!isInt(args.handle) || args.handle < 1 || typeof args.text !== "string") {
      fail("E_HOST_STRUCTURE", "fs.write args malformed");
    }
  } else if (op === "fs.close") {
    checkKeys(args, ["handle"], "E_HOST_STRUCTURE", "args");
    if (!isInt(args.handle) || args.handle < 1) fail("E_HOST_STRUCTURE", "fs.close args malformed");
  } else if (op === "net.tcp_connect") {
    checkKeys(args, ["host", "port"], "E_HOST_STRUCTURE", "args");
    if (typeof args.host !== "string" || !args.host || !isInt(args.port) || args.port < 1 || args.port > 65535) {
      fail("E_HOST_STRUCTURE", "net.tcp_connect args malformed");
    }
  } else if (op === "process.env") {
    checkKeys(args, ["name"], "E_HOST_STRUCTURE", "args");
    if (typeof args.name !== "string" || !args.name) fail("E_HOST_STRUCTURE", "process.env args malformed");
  } else if (op === "desktop.clipboard.read") {
    checkKeys(args, ["max_bytes"], "E_HOST_STRUCTURE", "args");
    if (!isInt(args.max_bytes) || args.max_bytes < 0) fail("E_HOST_STRUCTURE", "clipboard.read args malformed");
  } else if (op === "desktop.clipboard.write") {
    checkKeys(args, ["text"], "E_HOST_STRUCTURE", "args");
    if (typeof args.text !== "string") fail("E_HOST_STRUCTURE", "clipboard.write args malformed");
  } else {
    fail("E_HOST_UNKNOWN_OP", `unknown op ${op}`);
  }
}

function pathEscape(path) {
  if (path.startsWith("/") || path.startsWith("\\") || path.includes("\\")) return true;
  return path.split("/").some((part) => part === "..");
}

function ok(requestId, value) {
  return {request_id: requestId, ok: true, value};
}

function err(requestId, code, message) {
  return {request_id: requestId, ok: false, error: {code, message}};
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["requests", "session"], "E_HOST_STRUCTURE", "payload");
  const session = payload.session;
  checkKeys(session, ["grants", "id"], "E_HOST_STRUCTURE", "session");
  if (typeof session.id !== "string" || !session.id) fail("E_HOST_STRUCTURE", "session.id required");
  const grants = parseGrants(session.grants);
  if (!Array.isArray(payload.requests)) fail("E_HOST_STRUCTURE", "requests must be a list");

  const clockStart = 1000000000;
  let clockNow = clockStart;
  const files = new Map([["data/config.txt", "hello"]]);
  const handles = new Map();
  let nextHandle = 1;
  const env = new Map([["LOG_LEVEL", "info"]]);
  let clipboard = "slime";
  const responses = [];
  let previousId = 0;

  for (const [idx, req] of payload.requests.entries()) {
    checkKeys(req, ["args", "op", "request_id"], "E_HOST_STRUCTURE", `requests[${idx}]`);
    if (!isInt(req.request_id) || req.request_id < 1 || req.request_id <= previousId) {
      fail("E_HOST_STRUCTURE", "request_id values must be strictly increasing positive integers");
    }
    previousId = req.request_id;
    if (typeof req.op !== "string") fail("E_HOST_STRUCTURE", "op must be a string");
    if (!OPS.has(req.op)) fail("E_HOST_UNKNOWN_OP", `unknown op ${req.op}`);
    checkArgs(req.op, req.args);
    const id = req.request_id;
    const args = req.args;

    if (req.op === "clock.monotonic_ns") {
      if (!grants.clock) {
        responses.push(err(id, "permission_denied", "clock grant missing"));
      } else {
        responses.push(ok(id, {value: clockNow}));
        clockNow += 1000000000;
      }
    } else if (req.op === "fs.open") {
      const path = args.path;
      if (pathEscape(path)) {
        responses.push(err(id, "path_escape", "path escapes the granted root"));
        continue;
      }
      const matches = grants.fs.roots.filter((r) => path === r.path || path.startsWith(r.path + "/"));
      if (matches.length === 0) {
        responses.push(err(id, "permission_denied", "path is outside granted roots"));
        continue;
      }
      const root = matches.sort((a, b) => b.path.length - a.path.length)[0];
      if (args.mode === "write" && root.readonly) {
        responses.push(err(id, "permission_denied", "grant is read-only"));
        continue;
      }
      if (handles.size >= grants.fs.open_limit) {
        responses.push(err(id, "limit_exceeded", "open handle limit reached"));
        continue;
      }
      if (args.mode === "read" && !files.has(path)) {
        responses.push(err(id, "not_found", "file not found"));
        continue;
      }
      if (args.mode === "write") files.set(path, "");
      const handle = nextHandle++;
      handles.set(handle, {path, mode: args.mode, offset: 0, closed: false});
      responses.push(ok(id, {handle}));
    } else if (req.op === "fs.read") {
      const h = handles.get(args.handle);
      if (!h || h.closed) {
        responses.push(err(id, "invalid_argument", "invalid or closed handle"));
        continue;
      }
      if (args.max_bytes < 1 || args.max_bytes > 65536) {
        responses.push(err(id, "limit_exceeded", "max_bytes out of supported range"));
        continue;
      }
      const bytes = Buffer.from(files.get(h.path) ?? "", "utf8");
      if (h.offset >= bytes.length) {
        responses.push(ok(id, {text: "", eof: true}));
        continue;
      }
      let end = Math.min(bytes.length, h.offset + args.max_bytes);
      while (end > h.offset && end < bytes.length && (bytes[end] & 0xc0) === 0x80) end -= 1;
      const text = bytes.subarray(h.offset, end).toString("utf8");
      h.offset = end;
      responses.push(ok(id, {text, eof: end >= bytes.length}));
    } else if (req.op === "fs.write") {
      const h = handles.get(args.handle);
      if (!h || h.closed || h.mode !== "write") {
        responses.push(err(id, "invalid_argument", "invalid or read-only handle"));
        continue;
      }
      const current = Buffer.from(files.get(h.path) ?? "", "utf8");
      const addition = Buffer.from(args.text, "utf8");
      const combined = Buffer.concat([current.subarray(0, h.offset), addition, current.subarray(h.offset)]);
      files.set(h.path, combined.toString("utf8"));
      h.offset += addition.length;
      responses.push(ok(id, {}));
    } else if (req.op === "fs.close") {
      const h = handles.get(args.handle);
      if (!h || h.closed) {
        responses.push(err(id, "invalid_argument", "invalid or closed handle"));
        continue;
      }
      h.closed = true;
      handles.delete(args.handle);
      responses.push(ok(id, {}));
    } else if (req.op === "net.tcp_connect") {
      const allowed = grants.net.rules.some((r) => r.mode === "connect" && r.host === args.host && r.port === args.port);
      if (!allowed) {
        responses.push(err(id, "permission_denied", "network target not granted"));
      } else {
        responses.push(ok(id, {connected: true, peer: `${args.host}:${args.port}`}));
      }
    } else if (req.op === "process.env") {
      if (!grants.env.names.includes(args.name)) {
        responses.push(err(id, "permission_denied", "environment variable not granted"));
      } else if (!env.has(args.name)) {
        responses.push(err(id, "not_found", "environment variable not set"));
      } else {
        responses.push(ok(id, {value: env.get(args.name)}));
      }
    } else if (req.op === "desktop.clipboard.read") {
      if (!grants.desktop.clipboard) {
        responses.push(err(id, "permission_denied", "clipboard grant missing"));
        continue;
      }
      const bytes = Buffer.from(clipboard, "utf8");
      if (bytes.length > args.max_bytes) {
        responses.push(err(id, "limit_exceeded", "clipboard text exceeds max_bytes; no partial text returned"));
      } else {
        responses.push(ok(id, {text: clipboard}));
      }
    } else if (req.op === "desktop.clipboard.write") {
      if (!grants.desktop.clipboard) {
        responses.push(err(id, "permission_denied", "clipboard grant missing"));
      } else {
        clipboard = args.text;
        responses.push(ok(id, {}));
      }
    }
  }
  const envOut = {contract: "slime.host", encoding: "json", version: 1, payload: {responses}};
  fs.writeSync(1, canon(envOut));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
