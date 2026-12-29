#!/usr/bin/env node
// Side B for contract 09: validates canonical diagnostics and renders the deterministic report.
import fs from "node:fs";

const CODE = /^E[0-9]{4}$/;
const SEVERITIES = ["error", "warning", "note", "help"];
const APPLICABILITY = ["machine-applicable", "maybe-incorrect", "has-placeholders"];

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
  return typeof v === "number" && Number.isInteger(v) && v >= 0;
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
  if (obj.contract !== "slime.diagnostics") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function checkSpan(span, raw, what) {
  checkKeys(span, ["end", "start"], "E_DIAG_SPAN", what);
  if (!isInt(span.start) || !isInt(span.end) || span.start > span.end || span.end > raw.length) {
    fail("E_DIAG_SPAN", `${what}: span [${span.start}, ${span.end}) outside file of ${raw.length} bytes`);
  }
  const piece = raw.subarray(span.start, span.end);
  if (piece.includes(0x0a) || piece.includes(0x0d)) {
    fail("E_DIAG_SPAN", `${what}: v1 spans must be single-line`);
  }
  return raw.subarray(span.start, span.end).toString("utf8");
}

function lineCol(raw, offset) {
  let line = 1;
  let lineStart = 0;
  for (let i = 0; i < offset; i++) {
    if (raw[i] === 0x0a) {
      line += 1;
      lineStart = i + 1;
    }
  }
  let lineEnd = lineStart;
  while (lineEnd < raw.length && raw[lineEnd] !== 0x0a) lineEnd += 1;
  if (lineEnd > lineStart && raw[lineEnd - 1] === 0x0d) lineEnd -= 1;
  return {
    line,
    col: offset - lineStart + 1,
    text: raw.subarray(lineStart, lineEnd).toString("utf8"),
  };
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["diagnostics", "files"], "E_DIAG_STRUCTURE", "payload");
  if (!Array.isArray(payload.files)) fail("E_DIAG_STRUCTURE", "files must be a list");
  if (!Array.isArray(payload.diagnostics)) fail("E_DIAG_STRUCTURE", "diagnostics must be a list");
  const files = new Map();
  let previousFile = null;
  for (const [idx, file] of payload.files.entries()) {
    checkKeys(file, ["path", "text"], "E_DIAG_STRUCTURE", `files[${idx}]`);
    if (typeof file.path !== "string" || !file.path || typeof file.text !== "string") {
      fail("E_DIAG_STRUCTURE", `files[${idx}]: path and text required`);
    }
    if (files.has(file.path)) fail("E_DIAG_NONCANONICAL", `duplicate file ${file.path}`);
    if (previousFile !== null && previousFile >= file.path) fail("E_DIAG_NONCANONICAL", "files must be sorted by path");
    previousFile = file.path;
    files.set(file.path, Buffer.from(file.text, "utf8"));
  }

  let previousKey = null;
  let errors = 0;
  let warnings = 0;
  const codes = [];
  const humanParts = [];
  for (const [idx, diag] of payload.diagnostics.entries()) {
    const what = `diagnostics[${idx}]`;
    if (!isObj(diag)) fail("E_DIAG_STRUCTURE", `${what} must be an object`);
    const keys = Object.keys(diag).sort();
    const required = ["code", "file", "labels", "message", "severity"];
    const allowed = [...required, "suggestion"].sort();
    if (!required.every((k) => keys.includes(k)) || !keys.every((k) => allowed.includes(k))) {
      fail("E_DIAG_STRUCTURE", `${what}: bad keys`);
    }
    if (typeof diag.code !== "string" || !CODE.test(diag.code)) fail("E_DIAG_CODE", `${what}: bad code ${diag.code}`);
    if (!SEVERITIES.includes(diag.severity)) fail("E_DIAG_STRUCTURE", `${what}: bad severity`);
    if (typeof diag.message !== "string" || !diag.message) fail("E_DIAG_STRUCTURE", `${what}: message required`);
    if (typeof diag.file !== "string" || !diag.file) fail("E_DIAG_STRUCTURE", `${what}: file required`);
    const raw = files.get(diag.file);
    if (!raw) fail("E_DIAG_FILE", `${what}: file ${diag.file} is not in files`);
    if (!Array.isArray(diag.labels) || diag.labels.length === 0) fail("E_DIAG_STRUCTURE", `${what}: labels required`);
    const labels = [];
    for (const [lidx, label] of diag.labels.entries()) {
      checkKeys(label, ["message", "span", "style"], "E_DIAG_STRUCTURE", `${what}.labels[${lidx}]`);
      if (!["primary", "secondary"].includes(label.style)) fail("E_DIAG_STRUCTURE", `${what}: bad label style`);
      if (typeof label.message !== "string" || !label.message) fail("E_DIAG_STRUCTURE", `${what}: label message required`);
      if (lidx === 0 && label.style !== "primary") fail("E_DIAG_NONCANONICAL", `${what}: first label must be primary`);
      if (lidx > 0 && label.style !== "secondary") fail("E_DIAG_NONCANONICAL", `${what}: extra primary label`);
      const text = checkSpan(label.span, raw, `${what}.labels[${lidx}]`);
      labels.push({style: label.style, span: label.span, message: label.message, text});
    }
    for (let i = 1; i + 1 < labels.length; i++) {
      const a = labels[i], b = labels[i + 1];
      const ka = [a.span.start, a.span.end, a.message];
      const kb = [b.span.start, b.span.end, b.message];
      if (JSON.stringify(ka) > JSON.stringify(kb)) fail("E_DIAG_NONCANONICAL", `${what}: secondary labels not sorted`);
    }
    let suggestion = null;
    if (diag.suggestion !== undefined) {
      const s = diag.suggestion;
      checkKeys(s, ["applicability", "message", "replacement", "span"], "E_DIAG_STRUCTURE", `${what}.suggestion`);
      if (!APPLICABILITY.includes(s.applicability)) fail("E_DIAG_APPLICABILITY", `${what}: bad applicability`);
      if (typeof s.message !== "string" || !s.message) fail("E_DIAG_STRUCTURE", `${what}: suggestion message required`);
      if (typeof s.replacement !== "string") fail("E_DIAG_STRUCTURE", `${what}: suggestion replacement required`);
      const old = checkSpan(s.span, raw, `${what}.suggestion`);
      suggestion = {message: s.message, applicability: s.applicability, span: s.span, old, replacement: s.replacement};
    }
    const primary = labels[0];
    const key = [diag.file, primary.span.start, primary.span.end, diag.code];
    if (previousKey !== null && JSON.stringify(previousKey) > JSON.stringify(key)) {
      fail("E_DIAG_NONCANONICAL", `${what}: diagnostics are not sorted`);
    }
    if (previousKey !== null && JSON.stringify(previousKey) === JSON.stringify(key)) {
      fail("E_DIAG_NONCANONICAL", `${what}: duplicate diagnostic`);
    }
    previousKey = key;

    if (diag.severity === "error") errors += 1;
    if (diag.severity === "warning") warnings += 1;
    codes.push(diag.code);
    const pos = lineCol(raw, primary.span.start);
    const lines = [];
    lines.push(`${diag.file}:${pos.line}:${pos.col}: ${diag.severity}[${diag.code}]: ${diag.message}`);
    lines.push(pos.text);
    const width = Math.max(1, primary.span.end - primary.span.start);
    lines.push(`${" ".repeat(Math.max(0, pos.col - 1))}${"^".repeat(width)} ${primary.message}`);
    for (const label of labels.slice(1)) {
      const lp = lineCol(raw, label.span.start);
      lines.push(`  ${diag.file}:${lp.line}:${lp.col}: ${label.message}`);
    }
    if (suggestion) {
      lines.push(`  help: ${suggestion.message} (${suggestion.applicability}): replace ${JSON.stringify(suggestion.old)} with ${JSON.stringify(suggestion.replacement)}`);
    }
    humanParts.push(lines.join("\n"));
  }
  fs.writeSync(1, canon({
    valid: true,
    count: payload.diagnostics.length,
    codes,
    errors,
    warnings,
    human: humanParts.join("\n"),
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
