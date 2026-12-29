// Independent Side B for 01-mir-2 (slime.mir v2): verifier/evaluator.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const SCALARS = new Set(["unit", "bool", "i32", "i64", "u32", "u64", "f32", "f64"]);
const NUMERIC = new Set(["i32", "i64", "u32", "u64", "f32", "f64"]);
const INT_KINDS = new Set(["i32", "i64", "u32", "u64"]);
const UNKNOWN = { kind: "__unknown__" };
const SAFE_MAX = 9007199254740991n;
const SAFE_MIN = -9007199254740991n;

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
  if (typeof v === "number") {
    if (!Number.isFinite(v)) throw new Error("non-finite number");
    return JSON.stringify(v);
  }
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
  if (re.compare(raw) !== 0) {
    fail("E_CONTRACT_NONCANONICAL", "wire is not canonical JSON");
  }
  if (!isObj(obj)) fail("E_CONTRACT_MALFORMED", "wire must be a JSON object");
  return obj;
}

function checkEnvelope(env) {
  hasExactKeys(env, ["contract", "encoding", "version", "payload"], "E_CONTRACT_MALFORMED", "envelope");
  if (env.contract !== "slime.mir") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 2) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 2");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function checkType(t, what) {
  if (typeof t === "string") {
    if (!SCALARS.has(t)) fail("E_MIR_STRUCTURE", `${what}: unknown scalar type`);
    return;
  }
  if (!isObj(t) || typeof t.kind !== "string") fail("E_MIR_STRUCTURE", `${what}: malformed type`);
  const kind = t.kind;
  if (["struct", "enum", "table", "columns", "handle", "func"].includes(kind)) {
    for (const k of Object.keys(t)) {
      if (k !== "kind" && k !== "id") fail("E_MIR_STRUCTURE", `${what}: unknown type field`);
    }
    if ("id" in t && !isInt(t.id, 0)) fail("E_MIR_STRUCTURE", `${what}: bad type id`);
    return;
  }
  if (kind === "tuple") {
    hasExactKeys(t, ["kind", "items"], "E_MIR_STRUCTURE", what);
    if (!Array.isArray(t.items)) fail("E_MIR_STRUCTURE", `${what}: bad tuple items`);
    for (const it of t.items) checkType(it, what);
    return;
  }
  if (kind === "array") {
    hasExactKeys(t, ["kind", "elem", "len"], "E_MIR_STRUCTURE", what);
    checkType(t.elem, what);
    if (!isInt(t.len, 0)) fail("E_MIR_STRUCTURE", `${what}: bad array length`);
    return;
  }
  if (kind === "columns_view") {
    if (!isInt(t.elem, 0)) fail("E_MIR_STRUCTURE", `${what}: bad columns_view elem`);
    for (const k of Object.keys(t)) {
      if (!["kind", "elem", "fields", "mutable"].includes(k)) {
        fail("E_MIR_STRUCTURE", `${what}: unknown columns_view field`);
      }
    }
    if ("fields" in t) {
      if (!Array.isArray(t.fields) || !t.fields.every((x) => isInt(x, 0))) {
        fail("E_MIR_STRUCTURE", `${what}: bad columns_view fields`);
      }
    }
    if ("mutable" in t && typeof t.mutable !== "boolean") {
      fail("E_MIR_STRUCTURE", `${what}: bad columns_view mutable`);
    }
    return;
  }
  if (kind === "ref") {
    hasExactKeys(t, ["kind", "mutable", "inner"], "E_MIR_STRUCTURE", what);
    if (typeof t.mutable !== "boolean") fail("E_MIR_STRUCTURE", `${what}: bad ref mutable`);
    checkType(t.inner, what);
    return;
  }
  if (kind === "slice") {
    hasExactKeys(t, ["kind", "mutable", "elem"], "E_MIR_STRUCTURE", what);
    if (typeof t.mutable !== "boolean") fail("E_MIR_STRUCTURE", `${what}: bad slice mutable`);
    checkType(t.elem, what);
    return;
  }
  fail("E_MIR_STRUCTURE", `${what}: unknown type kind`);
}

function checkSpan(span, what) {
  hasExactKeys(span, ["file", "start", "end"], "E_MIR_STRUCTURE", what);
  if (!isInt(span.file, 0) || !isInt(span.start, 0) || !isInt(span.end, 0)) {
    fail("E_MIR_STRUCTURE", `${what}: bad span`);
  }
  if (span.start > span.end) fail("E_MIR_STRUCTURE", `${what}: span start after end`);
}

function checkConst(c, what) {
  if (!isObj(c) || typeof c.kind !== "string") fail("E_MIR_STRUCTURE", `${what}: malformed const`);
  const k = c.kind;
  if (k === "unit") {
    hasExactKeys(c, ["kind"], "E_MIR_STRUCTURE", what);
    return;
  }
  if (k === "bool") {
    hasExactKeys(c, ["kind", "value"], "E_MIR_STRUCTURE", what);
    if (typeof c.value !== "boolean") fail("E_MIR_STRUCTURE", `${what}: bad bool const`);
    return;
  }
  if (INT_KINDS.has(k)) {
    hasExactKeys(c, ["kind", "value"], "E_MIR_STRUCTURE", what);
    if (typeof c.value !== "number" || !Number.isInteger(c.value)) {
      fail("E_MIR_STRUCTURE", `${what}: bad integer const`);
    }
    return;
  }
  if (k === "f32" || k === "f64") {
    hasExactKeys(c, ["kind", "bits"], "E_MIR_STRUCTURE", what);
    const re = k === "f32" ? /^0x[0-9a-f]{8}$/ : /^0x[0-9a-f]{16}$/;
    if (typeof c.bits !== "string" || !re.test(c.bits)) {
      fail("E_MIR_STRUCTURE", `${what}: bad float bits`);
    }
    return;
  }
  const vecs = { vec2: 2, vec3: 3, vec4: 4, mat4: 16 };
  if (Object.prototype.hasOwnProperty.call(vecs, k)) {
    hasExactKeys(c, ["kind", "bits"], "E_MIR_STRUCTURE", what);
    if (!Array.isArray(c.bits) || c.bits.length !== vecs[k]) {
      fail("E_MIR_STRUCTURE", `${what}: bad ${k} bits length`);
    }
    for (const b of c.bits) {
      if (typeof b !== "string" || !/^0x[0-9a-f]{8}$/.test(b)) {
        fail("E_MIR_STRUCTURE", `${what}: bad ${k} bits`);
      }
    }
    return;
  }
  fail("E_MIR_STRUCTURE", `${what}: unknown const kind`);
}

function isScalarType(t) {
  return typeof t === "string" && SCALARS.has(t);
}

function typesEqual(a, b) {
  if (a === UNKNOWN || b === UNKNOWN) return true;
  return canon(a) === canon(b);
}

function numericType(t) {
  return typeof t === "string" && NUMERIC.has(t);
}

function requireInt(v, what) {
  if (!isInt(v, 0)) fail("E_MIR_STRUCTURE", `${what}: expected non-negative integer`);
  return v;
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);

  hasExactKeys(
    payload,
    ["name", "structs", "enums", "func_sigs", "functions", "entry_points"],
    "E_MIR_STRUCTURE",
    "payload"
  );
  if (typeof payload.name !== "string" || payload.name.length === 0) {
    fail("E_MIR_STRUCTURE", "module name must be non-empty");
  }
  if (!Array.isArray(payload.structs) || !payload.structs.every(isObj)) {
    fail("E_MIR_STRUCTURE", "structs must be an array of objects");
  }
  if (!Array.isArray(payload.enums) || !payload.enums.every(isObj)) {
    fail("E_MIR_STRUCTURE", "enums must be an array of objects");
  }
  if (!Array.isArray(payload.func_sigs)) fail("E_MIR_STRUCTURE", "func_sigs must be an array");
  for (const sig of payload.func_sigs) {
    hasExactKeys(sig, ["params", "ret"], "E_MIR_STRUCTURE", "func_sig");
    if (!Array.isArray(sig.params)) fail("E_MIR_STRUCTURE", "func_sig params must be an array");
    for (const p of sig.params) checkType(p, "func_sig param");
    checkType(sig.ret, "func_sig ret");
  }
  if (!Array.isArray(payload.functions) || payload.functions.length === 0) {
    fail("E_MIR_STRUCTURE", "module must contain functions");
  }
  if (!Array.isArray(payload.entry_points)) fail("E_MIR_STRUCTURE", "entry_points must be an array");
  for (const ep of payload.entry_points) {
    if (!isInt(ep, 0) || ep >= payload.functions.length) {
      fail("E_MIR_FUNC", "entry point index out of range");
    }
  }
  if (payload.entry_points.length === 0) fail("E_MIR_FUNC", "module needs an entry point");

  const functions = payload.functions;

  function checkPlace(place, fnCtx, what) {
    hasExactKeys(place, ["local", "projections"], "E_MIR_STRUCTURE", what);
    if (!isInt(place.local, 0)) fail("E_MIR_LOCAL", `${what}: bad local id`);
    if (place.local >= fnCtx.locals.length) fail("E_MIR_LOCAL", `${what}: unknown local`);
    if (!Array.isArray(place.projections)) fail("E_MIR_STRUCTURE", `${what}: projections must be an array`);
    for (const proj of place.projections) {
      if (!isObj(proj) || typeof proj.kind !== "string") {
        fail("E_MIR_STRUCTURE", `${what}: malformed projection`);
      }
      if (proj.kind === "deref") {
        hasExactKeys(proj, ["kind"], "E_MIR_STRUCTURE", what);
      } else if (["field", "index", "downcast"].includes(proj.kind)) {
        hasExactKeys(proj, ["kind", "index"], "E_MIR_STRUCTURE", what);
        if (!isInt(proj.index, 0)) fail("E_MIR_STRUCTURE", `${what}: bad projection index`);
      } else {
        fail("E_MIR_STRUCTURE", `${what}: unknown projection kind`);
      }
    }
    const ty = fnCtx.locals[place.local].ty;
    if (place.projections.length > 0 && isScalarType(ty)) {
      fail("E_MIR_TYPE", `${what}: projections on scalar local`);
    }
    return place.projections.length === 0 ? ty : UNKNOWN;
  }

  function checkOperand(op, fnCtx, what) {
    if (!isObj(op) || typeof op.kind !== "string") fail("E_MIR_STRUCTURE", `${what}: malformed operand`);
    if (op.kind === "copy" || op.kind === "move") {
      hasExactKeys(op, ["kind", "place"], "E_MIR_STRUCTURE", what);
      return checkPlace(op.place, fnCtx, what);
    }
    if (op.kind === "const") {
      hasExactKeys(op, ["kind", "value"], "E_MIR_STRUCTURE", what);
      checkConst(op.value, what);
      return SCALARS.has(op.value.kind) ? op.value.kind : UNKNOWN;
    }
    if (op.kind === "func") {
      hasExactKeys(op, ["kind", "func"], "E_MIR_STRUCTURE", what);
      if (!isInt(op.func, 0)) fail("E_MIR_FUNC", `${what}: bad function reference`);
      if (op.func >= functions.length) fail("E_MIR_FUNC", `${what}: unknown function reference`);
      return UNKNOWN;
    }
    fail("E_MIR_STRUCTURE", `${what}: unknown operand kind`);
  }

  function checkRvalue(rv, fnCtx, what) {
    if (!isObj(rv) || typeof rv.kind !== "string") fail("E_MIR_STRUCTURE", `${what}: malformed rvalue`);
    switch (rv.kind) {
      case "use": {
        hasExactKeys(rv, ["kind", "operand"], "E_MIR_STRUCTURE", what);
        return checkOperand(rv.operand, fnCtx, what);
      }
      case "binary": {
        hasExactKeys(rv, ["kind", "op", "lhs", "rhs"], "E_MIR_STRUCTURE", what);
        const ops = new Set(["add", "sub", "mul", "div", "eq", "lt", "le", "gt", "ge", "and", "or"]);
        if (!ops.has(rv.op)) fail("E_MIR_STRUCTURE", `${what}: unknown binary op`);
        const lt = checkOperand(rv.lhs, fnCtx, what);
        const rt = checkOperand(rv.rhs, fnCtx, what);
        if (rv.op === "and" || rv.op === "or") {
          if (lt !== UNKNOWN && lt !== "bool") fail("E_MIR_TYPE", `${what}: boolean op on non-bool`);
          if (rt !== UNKNOWN && rt !== "bool") fail("E_MIR_TYPE", `${what}: boolean op on non-bool`);
          return "bool";
        }
        if (rv.op === "eq") {
          if (!typesEqual(lt, rt)) fail("E_MIR_TYPE", `${what}: eq operand mismatch`);
          if (lt !== UNKNOWN && !(numericType(lt) || lt === "bool")) {
            fail("E_MIR_TYPE", `${what}: eq on non-comparable type`);
          }
          return "bool";
        }
        if (rv.op === "lt" || rv.op === "le" || rv.op === "gt" || rv.op === "ge") {
          if (!typesEqual(lt, rt)) fail("E_MIR_TYPE", `${what}: comparison operand mismatch`);
          if (lt !== UNKNOWN && !numericType(lt)) fail("E_MIR_TYPE", `${what}: comparison on non-numeric`);
          return "bool";
        }
        if (!typesEqual(lt, rt)) fail("E_MIR_TYPE", `${what}: arithmetic operand mismatch`);
        if (lt !== UNKNOWN && !numericType(lt)) fail("E_MIR_TYPE", `${what}: arithmetic on non-numeric`);
        return lt;
      }
      case "unary": {
        hasExactKeys(rv, ["kind", "op", "operand"], "E_MIR_STRUCTURE", what);
        if (rv.op !== "neg" && rv.op !== "not") fail("E_MIR_STRUCTURE", `${what}: unknown unary op`);
        const t = checkOperand(rv.operand, fnCtx, what);
        if (rv.op === "neg") {
          if (t !== UNKNOWN && !numericType(t)) fail("E_MIR_TYPE", `${what}: neg on non-numeric`);
          return t;
        }
        if (t !== UNKNOWN && t !== "bool") fail("E_MIR_TYPE", `${what}: not on non-bool`);
        return "bool";
      }
      case "cast": {
        hasExactKeys(rv, ["kind", "to", "operand"], "E_MIR_STRUCTURE", what);
        checkType(rv.to, what);
        checkOperand(rv.operand, fnCtx, what);
        return rv.to;
      }
      case "borrow": {
        hasExactKeys(rv, ["kind", "mutable", "place"], "E_MIR_STRUCTURE", what);
        if (typeof rv.mutable !== "boolean") fail("E_MIR_STRUCTURE", `${what}: bad borrow mutable`);
        checkPlace(rv.place, fnCtx, what);
        return UNKNOWN;
      }
      case "static_bytes": {
        hasExactKeys(rv, ["kind", "hex"], "E_MIR_STRUCTURE", what);
        if (typeof rv.hex !== "string" || !/^([0-9a-f]{2})*$/.test(rv.hex)) {
          fail("E_MIR_STRUCTURE", `${what}: bad static_bytes hex`);
        }
        return UNKNOWN;
      }
      case "len": {
        hasExactKeys(rv, ["kind", "place"], "E_MIR_STRUCTURE", what);
        checkPlace(rv.place, fnCtx, what);
        return UNKNOWN;
      }
      case "read_global": {
        hasExactKeys(rv, ["kind", "global"], "E_MIR_STRUCTURE", what);
        if (!isInt(rv.global, 0)) fail("E_MIR_STRUCTURE", `${what}: bad global index`);
        return UNKNOWN;
      }
      case "aggregate": {
        hasExactKeys(rv, ["kind", "aggregate", "operands"], "E_MIR_STRUCTURE", what);
        if (!["tuple", "array", "struct", "enum"].includes(rv.aggregate)) {
          fail("E_MIR_STRUCTURE", `${what}: unknown aggregate kind`);
        }
        if (!Array.isArray(rv.operands)) fail("E_MIR_STRUCTURE", `${what}: bad aggregate operands`);
        for (const op of rv.operands) checkOperand(op, fnCtx, what);
        return UNKNOWN;
      }
      case "alloc": {
        hasExactKeys(rv, ["kind", "ty", "count"], "E_MIR_STRUCTURE", what);
        checkType(rv.ty, what);
        checkOperand(rv.count, fnCtx, what);
        return UNKNOWN;
      }
      default:
        fail("E_MIR_STRUCTURE", `${what}: unknown rvalue kind`);
    }
  }

  function checkStatement(stmt, fnCtx, what) {
    if (!isObj(stmt) || typeof stmt.kind !== "string") fail("E_MIR_STRUCTURE", `${what}: malformed statement`);
    switch (stmt.kind) {
      case "assign": {
        hasExactKeys(stmt, ["kind", "place", "rvalue", "span"], "E_MIR_STRUCTURE", what);
        const pt = checkPlace(stmt.place, fnCtx, what);
        const rt = checkRvalue(stmt.rvalue, fnCtx, what);
        if (!typesEqual(pt, rt)) fail("E_MIR_TYPE", `${what}: assignment type mismatch`);
        checkSpan(stmt.span, what);
        return;
      }
      case "write_global": {
        hasExactKeys(stmt, ["kind", "global", "value", "span"], "E_MIR_STRUCTURE", what);
        if (!isInt(stmt.global, 0)) fail("E_MIR_STRUCTURE", `${what}: bad global index`);
        checkOperand(stmt.value, fnCtx, what);
        checkSpan(stmt.span, what);
        return;
      }
      case "drop": {
        hasExactKeys(stmt, ["kind", "place", "span"], "E_MIR_STRUCTURE", what);
        checkPlace(stmt.place, fnCtx, what);
        checkSpan(stmt.span, what);
        return;
      }
      case "print": {
        hasExactKeys(stmt, ["kind", "format", "value", "span"], "E_MIR_STRUCTURE", what);
        if (!["str", "string", "bool", "signed", "unsigned", "f32", "f64"].includes(stmt.format)) {
          fail("E_MIR_STRUCTURE", `${what}: unknown print format`);
        }
        checkOperand(stmt.value, fnCtx, what);
        checkSpan(stmt.span, what);
        return;
      }
      case "assert": {
        hasExactKeys(stmt, ["kind", "cond", "message", "span"], "E_MIR_STRUCTURE", what);
        const t = checkOperand(stmt.cond, fnCtx, what);
        if (t !== UNKNOWN && t !== "bool") fail("E_MIR_TYPE", `${what}: assert condition must be bool`);
        if (typeof stmt.message !== "string") fail("E_MIR_STRUCTURE", `${what}: bad assert message`);
        checkSpan(stmt.span, what);
        return;
      }
      case "nop": {
        hasExactKeys(stmt, ["kind", "span"], "E_MIR_STRUCTURE", what);
        checkSpan(stmt.span, what);
        return;
      }
      default:
        fail("E_MIR_STRUCTURE", `${what}: unknown statement kind`);
    }
  }

  function checkTerminator(term, fnCtx, fn, what) {
    if (!isObj(term) || typeof term.kind !== "string") fail("E_MIR_STRUCTURE", `${what}: malformed terminator`);
    const blockOk = (idx) => isInt(idx, 0) && idx < fn.blocks.length;
    switch (term.kind) {
      case "goto": {
        hasExactKeys(term, ["kind", "target"], "E_MIR_STRUCTURE", what);
        if (!blockOk(term.target)) fail("E_MIR_BLOCK", `${what}: dangling goto target`);
        return;
      }
      case "branch": {
        hasExactKeys(term, ["kind", "cond", "then_block", "else_block", "span"], "E_MIR_STRUCTURE", what);
        const t = checkOperand(term.cond, fnCtx, what);
        if (t !== UNKNOWN && t !== "bool") fail("E_MIR_TYPE", `${what}: branch condition must be bool`);
        if (!blockOk(term.then_block) || !blockOk(term.else_block)) {
          fail("E_MIR_BLOCK", `${what}: dangling branch target`);
        }
        checkSpan(term.span, what);
        return;
      }
      case "call": {
        hasExactKeys(term, ["kind", "callee", "args", "dst", "next", "span"], "E_MIR_STRUCTURE", what);
        checkOperand(term.callee, fnCtx, what);
        if (!Array.isArray(term.args)) fail("E_MIR_STRUCTURE", `${what}: call args must be an array`);
        for (const a of term.args) checkOperand(a, fnCtx, what);
        if (term.dst !== null) checkPlace(term.dst, fnCtx, what);
        if (!blockOk(term.next)) fail("E_MIR_BLOCK", `${what}: dangling call next block`);
        checkSpan(term.span, what);
        return;
      }
      case "return": {
        hasExactKeys(term, ["kind", "value", "span"], "E_MIR_STRUCTURE", what);
        const t = checkOperand(term.value, fnCtx, what);
        if (!typesEqual(t, fn.ret_ty)) fail("E_MIR_TYPE", `${what}: return type mismatch`);
        checkSpan(term.span, what);
        return;
      }
      case "trap": {
        hasExactKeys(term, ["kind", "code", "span"], "E_MIR_STRUCTURE", what);
        const codes = new Set([
          "overflow", "div_zero", "bounds", "generation", "panic",
          "assert", "oom", "unreachable", "exclusivity", "alignment",
        ]);
        if (!codes.has(term.code)) fail("E_MIR_STRUCTURE", `${what}: unknown trap code`);
        checkSpan(term.span, what);
        return;
      }
      case "unreachable": {
        hasExactKeys(term, ["kind", "span"], "E_MIR_STRUCTURE", what);
        checkSpan(term.span, what);
        return;
      }
      default:
        fail("E_MIR_STRUCTURE", `${what}: unknown terminator kind`);
    }
  }

  functions.forEach((fn, idx) => {
    const what = `function ${idx}`;
    hasExactKeys(
      fn,
      [
        "id", "sig", "name", "is_pub", "capabilities", "param_count",
        "locals", "blocks", "entry_block", "ret_ty", "span",
      ],
      "E_MIR_STRUCTURE",
      what
    );
    if (!isInt(fn.id, 0) || fn.id !== idx) fail("E_MIR_FUNC", `${what}: function ids must be dense`);
    if (!isInt(fn.sig, 0) || fn.sig >= payload.func_sigs.length) {
      fail("E_MIR_FUNC", `${what}: bad signature index`);
    }
    if (typeof fn.name !== "string" || fn.name.length === 0) finishFail("E_MIR_FUNC", `${what}: bad name`);
    if (typeof fn.is_pub !== "boolean") fail("E_MIR_STRUCTURE", `${what}: is_pub must be boolean`);
    if (!Array.isArray(fn.capabilities) || !fn.capabilities.every((c) => typeof c === "string" && c.length > 0)) {
      fail("E_MIR_STRUCTURE", `${what}: capabilities must be non-empty strings`);
    }
    if (!isInt(fn.param_count, 0)) fail("E_MIR_STRUCTURE", `${what}: bad param_count`);
    if (!Array.isArray(fn.locals)) fail("E_MIR_STRUCTURE", `${what}: locals must be an array`);
    fn.locals.forEach((loc, li) => {
      hasExactKeys(loc, ["id", "name", "ty"], "E_MIR_STRUCTURE", `${what} local ${li}`);
      if (!isInt(loc.id, 0) || loc.id !== li) fail("E_MIR_LOCAL", `${what}: local ids must be dense`);
      if (typeof loc.name !== "string" || loc.name.length === 0) {
        fail("E_MIR_STRUCTURE", `${what}: local name required`);
      }
      checkType(loc.ty, `${what} local ${li}`);
    });
    if (!Array.isArray(fn.blocks) || fn.blocks.length === 0) {
      fail("E_MIR_STRUCTURE", `${what}: blocks must be non-empty`);
    }
    if (!isInt(fn.entry_block, 0) || fn.entry_block >= fn.blocks.length) {
      fail("E_MIR_BLOCK", `${what}: dangling entry block`);
    }
    checkType(fn.ret_ty, `${what} ret_ty`);
    checkSpan(fn.span, `${what} span`);
    fn.blocks.forEach((block, bi) => {
      const bwhat = `${what} block ${bi}`;
      hasExactKeys(block, ["id", "statements", "terminator"], "E_MIR_STRUCTURE", bwhat);
      if (!isInt(block.id, 0) || block.id !== bi) fail("E_MIR_BLOCK", `${bwhat}: block ids must be dense`);
      if (!Array.isArray(block.statements)) fail("E_MIR_STRUCTURE", `${bwhat}: statements must be an array`);
      for (const stmt of block.statements) checkStatement(stmt, fn, bwhat);
      checkTerminator(block.terminator, fn, fn, bwhat);
    });
  });

  function finishFail(code, msg) {
    fail(code, msg);
  }

  const entryFn = functions[payload.entry_points[0]];
  const sig = payload.func_sigs[entryFn.sig];

  function typeText(t) {
    return typeof t === "string" ? t : t.kind;
  }

  const signature = `(${sig.params.map(typeText).join(", ")}) -> ${typeText(sig.ret)}`;

  function evaluate() {
    try {
      if (entryFn.param_count !== 0) return null;
      const block = entryFn.blocks[entryFn.entry_block];
      const vals = new Map();
      const evalOperand = (op) => {
        if (op.kind === "const") {
          if (!INT_KINDS.has(op.value.kind)) return null;
          if (typeof op.value.value !== "number" || !Number.isSafeInteger(op.value.value)) return null;
          return BigInt(op.value.value);
        }
        if (op.kind === "copy") {
          if (op.place.projections.length !== 0) return null;
          if (!vals.has(op.place.local)) return null;
          return vals.get(op.place.local);
        }
        return null;
      };
      const evalRvalue = (rv) => {
        if (rv.kind === "use") return evalOperand(rv.operand);
        if (rv.kind === "binary") {
          if (!["add", "sub", "mul"].includes(rv.op)) return null;
          const l = evalOperand(rv.lhs);
          if (l === null) return null;
          const r = evalOperand(rv.rhs);
          if (r === null) return null;
          if (rv.op === "add") return l + r;
          if (rv.op === "sub") return l - r;
          return l * r;
        }
        return null;
      };
      for (const stmt of block.statements) {
        if (stmt.kind === "nop") continue;
        if (stmt.kind !== "assign") return null;
        if (stmt.place.projections.length !== 0) return null;
        const v = evalRvalue(stmt.rvalue);
        if (v === null) return null;
        vals.set(stmt.place.local, v);
      }
      const term = block.terminator;
      if (term.kind !== "return") return null;
      const out = evalOperand(term.value);
      if (out === null) return null;
      if (out < SAFE_MIN || out > SAFE_MAX) return null;
      return Number(out);
    } catch {
      return null;
    }
  }

  let instructionCount = 0;
  for (const fn of functions) {
    for (const block of fn.blocks) {
      instructionCount += block.statements.length + 1;
    }
  }

  const result = {
    verified: true,
    module: payload.name,
    entry: entryFn.name,
    signature,
    value: evaluate(),
    instruction_count: instructionCount,
  };
  process.stdout.write(canon(result));
}

main();
