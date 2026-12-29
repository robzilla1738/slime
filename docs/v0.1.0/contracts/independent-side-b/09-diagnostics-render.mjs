// Independent Side B for 09-diagnostics (slime.diagnostics v1): validator + renderer.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const SEVERITIES = new Set(["error", "warning", "note", "help"]);
const APPLICABILITIES = new Set(["machine-applicable", "maybe-incorrect", "has-placeholders"]);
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
  if (env.contract !== "slime.diagnostics") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function checkSpan(span, bytes, what) {
  hasExactKeys(span, ["start", "end"], "E_DIAG_STRUCTURE", what);
  if (!isInt(span.start, 0) || !isInt(span.end, 0)) {
    fail("E_DIAG_SPAN", `${what}: span offsets must be non-negative integers`);
  }
  if (span.start > span.end) fail("E_DIAG_SPAN", `${what}: span start after end`);
  if (span.end > bytes.length) fail("E_DIAG_SPAN", `${what}: span past end of file`);
  for (let i = span.start; i < span.end; i++) {
    if (bytes[i] === 0x0a || bytes[i] === 0x0d) {
      fail("E_DIAG_SPAN", `${what}: span crosses a line break`);
    }
  }
  return span;
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["files", "diagnostics"], "E_DIAG_STRUCTURE", "payload");
  if (!Array.isArray(payload.files) || !Array.isArray(payload.diagnostics)) {
    fail("E_DIAG_STRUCTURE", "files and diagnostics must be arrays");
  }

  const fileBytes = new Map();
  for (let i = 0; i < payload.files.length; i++) {
    const f = payload.files[i];
    const what = `file ${i}`;
    hasExactKeys(f, ["path", "text"], "E_DIAG_STRUCTURE", what);
    if (typeof f.path !== "string" || f.path.length === 0) {
      fail("E_DIAG_STRUCTURE", `${what}: path must be non-empty`);
    }
    if (typeof f.text !== "string") fail("E_DIAG_STRUCTURE", `${what}: text must be a string`);
    if (i > 0 && cmpCodePoints(payload.files[i - 1].path, f.path) >= 0) {
      fail("E_DIAG_NONCANONICAL", "files must be strictly sorted by unique path");
    }
    fileBytes.set(f.path, Buffer.from(f.text, "utf8"));
  }

  const diagnostics = [];
  const seenDiagnostics = new Set();
  let prevKey = null;
  for (let di = 0; di < payload.diagnostics.length; di++) {
    const d = payload.diagnostics[di];
    const what = `diagnostic ${di}`;
    if (!isObj(d)) fail("E_DIAG_STRUCTURE", `${what}: must be an object`);
    const allowed = ["code", "severity", "message", "file", "labels", "suggestion"];
    for (const k of Object.keys(d)) {
      if (!allowed.includes(k)) fail("E_DIAG_STRUCTURE", `${what}: unknown field ${k}`);
    }
    for (const k of ["code", "severity", "message", "file", "labels"]) {
      if (!(k in d)) fail("E_DIAG_STRUCTURE", `${what}: missing field ${k}`);
    }
    if (typeof d.code !== "string" || !CODE_RE.test(d.code)) {
      fail("E_DIAG_CODE", `${what}: code must match E0000`);
    }
    if (!SEVERITIES.has(d.severity)) fail("E_DIAG_STRUCTURE", `${what}: bad severity`);
    if (typeof d.message !== "string" || d.message.length === 0) {
      fail("E_DIAG_STRUCTURE", `${what}: message must be non-empty`);
    }
    if (typeof d.file !== "string" || d.file.length === 0) {
      fail("E_DIAG_STRUCTURE", `${what}: file must be non-empty`);
    }
    if (!fileBytes.has(d.file)) fail("E_DIAG_FILE", `${what}: unknown file ${d.file}`);
    const bytes = fileBytes.get(d.file);

    if (!Array.isArray(d.labels) || d.labels.length === 0) {
      fail("E_DIAG_STRUCTURE", `${what}: labels must be a non-empty array`);
    }
    const labels = [];
    for (let li = 0; li < d.labels.length; li++) {
      const lab = d.labels[li];
      const lwhat = `${what} label ${li}`;
      hasExactKeys(lab, ["style", "span", "message"], "E_DIAG_STRUCTURE", lwhat);
      if (lab.style !== "primary" && lab.style !== "secondary") {
        fail("E_DIAG_STRUCTURE", `${lwhat}: bad style`);
      }
      if (typeof lab.message !== "string" || lab.message.length === 0) {
        fail("E_DIAG_STRUCTURE", `${lwhat}: label message must be non-empty`);
      }
      checkSpan(lab.span, bytes, lwhat);
      labels.push(lab);
    }
    if (labels[0].style !== "primary") {
      fail("E_DIAG_NONCANONICAL", `${what}: first label must be primary`);
    }
    for (let li = 1; li < labels.length; li++) {
      if (labels[li].style !== "secondary") {
        fail("E_DIAG_NONCANONICAL", `${what}: only labels[0] may be primary`);
      }
    }
    for (let li = 2; li < labels.length; li++) {
      const a = labels[li - 1];
      const b = labels[li];
      let cmp = a.span.start - b.span.start;
      if (cmp === 0) cmp = a.span.end - b.span.end;
      if (cmp === 0) cmp = cmpCodePoints(a.message, b.message);
      if (cmp > 0) fail("E_DIAG_NONCANONICAL", `${what}: secondary labels not sorted`);
    }

    let suggestion = null;
    if ("suggestion" in d) {
      const s = d.suggestion;
      const swhat = `${what} suggestion`;
      hasExactKeys(s, ["message", "span", "replacement", "applicability"], "E_DIAG_STRUCTURE", swhat);
      if (typeof s.message !== "string" || s.message.length === 0) {
        fail("E_DIAG_STRUCTURE", `${swhat}: message must be non-empty`);
      }
      if (typeof s.replacement !== "string") {
        fail("E_DIAG_STRUCTURE", `${swhat}: replacement must be a string`);
      }
      checkSpan(s.span, bytes, swhat);
      if (!APPLICABILITIES.has(s.applicability)) {
        fail("E_DIAG_APPLICABILITY", `${swhat}: bad applicability`);
      }
      suggestion = s;
    }

    const primary = labels[0];
    const key = [d.file, primary.span.start, primary.span.end, d.code];
    if (prevKey !== null) {
      let cmp = cmpCodePoints(prevKey[0], key[0]);
      if (cmp === 0) cmp = prevKey[1] - key[1];
      if (cmp === 0) cmp = prevKey[2] - key[2];
      if (cmp === 0) cmp = cmpCodePoints(prevKey[3], key[3]);
      if (cmp > 0) fail("E_DIAG_NONCANONICAL", `${what}: diagnostics not in canonical order`);
    }
    prevKey = key;
    const dk = canon(d);
    if (seenDiagnostics.has(dk)) fail("E_DIAG_NONCANONICAL", `${what}: duplicate diagnostic`);
    seenDiagnostics.add(dk);
    diagnostics.push(d);
  }

  const functionLineCol = (bytes, offset) => {
    let line = 1;
    let lineStart = 0;
    for (let i = 0; i < offset; i++) {
      if (bytes[i] === 0x0a) {
        line += 1;
        lineStart = i + 1;
      }
    }
    return { line, col: offset - lineStart + 1, lineStart };
  };

  const sourceLineText = (bytes, lineStart) => {
    let end = lineStart;
    while (end < bytes.length && bytes[end] !== 0x0a) end += 1;
    if (end > lineStart && bytes[end - 1] === 0x0d) end -= 1;
    return new TextDecoder("utf-8").decode(bytes.subarray(lineStart, end));
  };

  const blocks = [];
  for (const d of diagnostics) {
    const bytes = fileBytes.get(d.file);
    const primary = d.labels[0];
    const pos = functionLineCol(bytes, primary.span.start);
    const lines = [];
    lines.push(`${d.file}:${pos.line}:${pos.col}: ${d.severity}[${d.code}]: ${d.message}`);
    lines.push(sourceLineText(bytes, pos.lineStart));
    const carets = "^".repeat(Math.max(1, primary.span.end - primary.span.start));
    lines.push(`${" ".repeat(pos.col - 1)}${carets} ${primary.message}`);
    for (let i = 1; i < d.labels.length; i++) {
      const lab = d.labels[i];
      const lp = functionLineCol(bytes, lab.span.start);
      lines.push(`  ${d.file}:${lp.line}:${lp.col}: ${lab.message}`);
    }
    if (d.suggestion) {
      const s = d.suggestion;
      const oldText = new TextDecoder("utf-8").decode(bytes.subarray(s.span.start, s.span.end));
      lines.push(
        `  help: ${s.message} (${s.applicability}): replace ${JSON.stringify(oldText)} with ${JSON.stringify(s.replacement)}`
      );
    }
    blocks.push(lines.join("\n"));
  }

  let errors = 0;
  let warnings = 0;
  for (const d of diagnostics) {
    if (d.severity === "error") errors += 1;
    if (d.severity === "warning") warnings += 1;
  }
  const result = {
    valid: true,
    count: diagnostics.length,
    codes: diagnostics.map((d) => d.code),
    errors,
    warnings,
    human: blocks.join("\n"),
  };
  process.stdout.write(canon(result));
}

main();
