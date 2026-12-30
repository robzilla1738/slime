// Independent Side B for 07-kernel-ir (slime.kernel v1): GPU backend stub.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

const SCALARS = new Set(["bool", "i32", "u32", "f32"]);
const NUMERIC_SCALARS = new Set(["i32", "u32", "f32"]);
const BINDING_SPACES = new Set(["storage", "uniform", "handle"]);
const BINDING_ACCESS = new Set(["read", "write", "read_write", "sample"]);
const BUILTINS = new Set(["global_invocation_id", "local_invocation_id", "workgroup_id"]);
const IDENT_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;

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
  if (env.contract !== "slime.kernel") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function checkGpuType(t, what) {
  if (typeof t === "string") {
    if (!SCALARS.has(t)) fail("E_KERNEL_STRUCTURE", `${what}: unknown scalar type`);
    return t;
  }
  if (!isObj(t) || typeof t.kind !== "string") fail("E_KERNEL_STRUCTURE", `${what}: malformed GPU type`);
  switch (t.kind) {
    case "vector": {
      hasExactKeys(t, ["kind", "size", "scalar"], "E_KERNEL_STRUCTURE", what);
      if (![2, 3, 4].includes(t.size)) fail("E_KERNEL_STRUCTURE", `${what}: bad vector size`);
      if (typeof t.scalar !== "string" || !SCALARS.has(t.scalar)) {
        fail("E_KERNEL_STRUCTURE", `${what}: bad vector scalar`);
      }
      return { kind: "vector", size: t.size, scalar: t.scalar };
    }
    case "array": {
      hasExactKeys(t, ["kind", "elem"], "E_KERNEL_STRUCTURE", what);
      return { kind: "array", elem: checkGpuType(t.elem, what) };
    }
    case "struct": {
      hasExactKeys(t, ["kind", "name"], "E_KERNEL_STRUCTURE", what);
      if (typeof t.name !== "string" || t.name.length === 0) {
        fail("E_KERNEL_STRUCTURE", `${what}: bad struct name`);
      }
      return { kind: "struct", name: t.name };
    }
    case "texture": {
      hasExactKeys(t, ["kind", "dim", "sampled"], "E_KERNEL_STRUCTURE", what);
      if (!["2d", "cube", "depth_2d"].includes(t.dim)) {
        fail("E_KERNEL_STRUCTURE", `${what}: bad texture dim`);
      }
      if (typeof t.sampled !== "string" || !SCALARS.has(t.sampled)) {
        fail("E_KERNEL_STRUCTURE", `${what}: bad sampled type`);
      }
      return { kind: "texture", dim: t.dim, sampled: t.sampled };
    }
    case "sampler": {
      hasExactKeys(t, ["kind", "comparison"], "E_KERNEL_STRUCTURE", what);
      if (typeof t.comparison !== "boolean") fail("E_KERNEL_STRUCTURE", `${what}: bad sampler comparison`);
      return { kind: "sampler", comparison: t.comparison };
    }
    default:
      fail("E_KERNEL_STRUCTURE", `${what}: unknown GPU type kind`);
  }
}

function typeName(t) {
  if (typeof t === "string") return t;
  switch (t.kind) {
    case "vector":
      return `vec${t.size}<${t.scalar}>`;
    case "array":
      return `array<${typeName(t.elem)}>`;
    case "struct":
      return t.name;
    case "texture":
      if (t.dim === "depth_2d") return "texture_depth_2d";
      return `texture_${t.dim}<${t.sampled}>`;
    case "sampler":
      return t.comparison ? "sampler_comparison" : "sampler";
    default:
      fail("E_KERNEL_STRUCTURE", "unknown GPU type");
  }
}

function typesEqual(a, b) {
  return canon(a) === canon(b);
}

function isNumericGpuType(t) {
  if (typeof t === "string") return NUMERIC_SCALARS.has(t);
  if (t.kind === "vector") return NUMERIC_SCALARS.has(t.scalar);
  return false;
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["entry", "stage", "workgroup_size", "bindings", "params", "body"], "E_KERNEL_STRUCTURE", "payload");
  if (typeof payload.entry !== "string" || !IDENT_RE.test(payload.entry)) {
    fail("E_KERNEL_STRUCTURE", "entry must be a valid identifier");
  }
  if (typeof payload.stage !== "string" || !["compute", "vertex", "fragment"].includes(payload.stage)) {
    fail("E_KERNEL_STRUCTURE", "unknown stage");
  }
  if (payload.stage !== "compute") fail("E_KERNEL_STAGE", "tiny stub supports compute kernels only");

  if (!Array.isArray(payload.workgroup_size) || payload.workgroup_size.length !== 3) {
    fail("E_KERNEL_STRUCTURE", "workgroup_size must have three entries");
  }
  for (const d of payload.workgroup_size) {
    if (!isInt(d, 0)) fail("E_KERNEL_WORKGROUP", "workgroup dimensions must be integers");
  }
  for (const d of payload.workgroup_size) {
    if (d < 1 || d > 1024) fail("E_KERNEL_WORKGROUP", "workgroup dimension out of range");
  }
  if (payload.workgroup_size[0] * payload.workgroup_size[1] * payload.workgroup_size[2] > 1024) {
    fail("E_KERNEL_WORKGROUP", "workgroup product exceeds 1024");
  }

  if (!Array.isArray(payload.bindings)) fail("E_KERNEL_STRUCTURE", "bindings must be an array");
  const bindings = [];
  const bindingMap = new Map();
  const pairKeys = new Set();
  let prevPair = null;
  for (let i = 0; i < payload.bindings.length; i++) {
    const b = payload.bindings[i];
    const what = `binding ${i}`;
    hasExactKeys(b, ["group", "binding", "name", "space", "access", "ty"], "E_KERNEL_STRUCTURE", what);
    if (!isInt(b.group, 0) || !isInt(b.binding, 0)) {
      fail("E_KERNEL_STRUCTURE", `${what}: bad group/binding slot`);
    }
    if (typeof b.name !== "string" || b.name.length === 0) {
      fail("E_KERNEL_STRUCTURE", `${what}: bad name`);
    }
    if (!BINDING_SPACES.has(b.space)) fail("E_KERNEL_STRUCTURE", `${what}: bad space`);
    if (!BINDING_ACCESS.has(b.access)) fail("E_KERNEL_STRUCTURE", `${what}: bad access`);
    const ty = checkGpuType(b.ty, `${what}.ty`);

    const pairKey = `${b.group}:${b.binding}`;
    if (pairKeys.has(pairKey)) fail("E_KERNEL_BINDING_DUP", `${what}: duplicate binding slot`);
    pairKeys.add(pairKey);
    if (prevPair !== null) {
      const ordered = prevPair[0] < b.group || (prevPair[0] === b.group && prevPair[1] < b.binding);
      if (!ordered) fail("E_KERNEL_NONCANONICAL", "bindings must be sorted by (group, binding)");
    }
    prevPair = [b.group, b.binding];
    if (bindingMap.has(b.name)) fail("E_KERNEL_BINDING_DUP", `${what}: duplicate binding name`);
    bindingMap.set(b.name, { group: b.group, binding: b.binding, name: b.name, space: b.space, access: b.access, ty });

    if (b.space === "storage") {
      if (!["read", "write", "read_write"].includes(b.access) || !(isObj(ty) && ty.kind === "array")) {
        fail("E_KERNEL_BINDING", `${what}: storage binding requires array type and storage access`);
      }
    } else if (b.space === "uniform") {
      if (b.access !== "read" || (isObj(ty) && ty.kind === "array")) {
        fail("E_KERNEL_BINDING", `${what}: uniform binding requires read access and non-array type`);
      }
    } else if (b.space === "handle") {
      const handleTy = isObj(ty) && (ty.kind === "texture" || ty.kind === "sampler");
      if (b.access !== "sample" || !handleTy) {
        fail("E_KERNEL_BINDING", `${what}: handle binding requires texture/sampler and sample access`);
      }
    }
    bindings.push(bindingMap.get(b.name));
  }

  if (!Array.isArray(payload.params)) fail("E_KERNEL_STRUCTURE", "params must be an array");
  const params = [];
  const paramMap = new Map();
  for (let i = 0; i < payload.params.length; i++) {
    const p = payload.params[i];
    const what = `param ${i}`;
    hasExactKeys(p, ["name", "builtin", "ty"], "E_KERNEL_STRUCTURE", what);
    if (typeof p.name !== "string" || p.name.length === 0) {
      fail("E_KERNEL_STRUCTURE", `${what}: bad name`);
    }
    if (!BUILTINS.has(p.builtin)) fail("E_KERNEL_STRUCTURE", `${what}: bad builtin`);
    const ty = checkGpuType(p.ty, `${what}.ty`);
    if (!(isObj(ty) && ty.kind === "vector" && ty.size === 3 && ty.scalar === "u32")) {
      fail("E_KERNEL_TYPE", `${what}: builtin must have type vec3<u32>`);
    }
    if (paramMap.has(p.name)) fail("E_KERNEL_STRUCTURE", `${what}: duplicate param name`);
    const rec = { name: p.name, builtin: p.builtin, ty };
    paramMap.set(p.name, rec);
    params.push(rec);
  }

  if (!Array.isArray(payload.body)) fail("E_KERNEL_STRUCTURE", "body must be an array");
  const letTypes = new Map();
  const letNames = new Map();
  const usedLetNames = new Set();
  let letCounter = 0;

  function checkExpr(expr, what) {
    if (!isObj(expr) || typeof expr.kind !== "string") fail("E_KERNEL_STRUCTURE", `${what}: malformed expr`);
    switch (expr.kind) {
      case "const": {
        hasExactKeys(expr, ["kind", "ty", "value"], "E_KERNEL_STRUCTURE", what);
        if (typeof expr.ty !== "string" || !SCALARS.has(expr.ty)) {
          fail("E_KERNEL_STRUCTURE", `${what}: const ty must be a scalar`);
        }
        if (expr.ty === "bool") {
          if (typeof expr.value !== "boolean") fail("E_KERNEL_TYPE", `${what}: bool const needs bool value`);
          return { type: "bool", text: expr.value ? "true" : "false" };
        }
        if (typeof expr.value !== "number" || !Number.isInteger(expr.value)) {
          fail("E_KERNEL_TYPE", `${what}: numeric const needs integer value`);
        }
        return { type: expr.ty, text: String(expr.value) };
      }
      case "local": {
        hasExactKeys(expr, ["kind", "id"], "E_KERNEL_STRUCTURE", what);
        if (!isInt(expr.id, 0)) fail("E_KERNEL_LOCAL", `${what}: bad local id`);
        if (!letTypes.has(expr.id)) fail("E_KERNEL_LOCAL", `${what}: local not bound by earlier let`);
        return { type: letTypes.get(expr.id), text: letNames.get(expr.id) };
      }
      case "param": {
        hasExactKeys(expr, ["kind", "name"], "E_KERNEL_STRUCTURE", what);
        if (typeof expr.name !== "string" || expr.name.length === 0) {
          fail("E_KERNEL_STRUCTURE", `${what}: bad param name`);
        }
        const p = paramMap.get(expr.name);
        if (!p) fail("E_KERNEL_LOCAL", `${what}: unknown param ${expr.name}`);
        return { type: p.ty, text: p.name };
      }
      case "component": {
        hasExactKeys(expr, ["kind", "expr", "component"], "E_KERNEL_STRUCTURE", what);
        if (!["x", "y", "z", "w"].includes(expr.component)) {
          fail("E_KERNEL_STRUCTURE", `${what}: bad component`);
        }
        const inner = checkExpr(expr.expr, what);
        if (!(isObj(inner.type) && inner.type.kind === "vector")) {
          fail("E_KERNEL_TYPE", `${what}: component requires a vector`);
        }
        const idx = { x: 0, y: 1, z: 2, w: 3 }[expr.component];
        if (idx >= inner.type.size) fail("E_KERNEL_TYPE", `${what}: component out of range`);
        return { type: inner.type.scalar, text: `${inner.text}.${expr.component}` };
      }
      case "load": {
        hasExactKeys(expr, ["kind", "buffer", "index"], "E_KERNEL_STRUCTURE", what);
        if (typeof expr.buffer !== "string" || expr.buffer.length === 0) {
          fail("E_KERNEL_STRUCTURE", `${what}: bad buffer name`);
        }
        const b = bindingMap.get(expr.buffer);
        if (!b) fail("E_KERNEL_STRUCTURE", `${what}: unknown buffer ${expr.buffer}`);
        if (b.space !== "storage") fail("E_KERNEL_BINDING_ACCESS", `${what}: load from non-storage binding`);
        if (b.access !== "read" && b.access !== "read_write") {
          fail("E_KERNEL_BINDING_ACCESS", `${what}: load requires readable storage binding`);
        }
        const index = checkExpr(expr.index, what);
        if (index.type !== "u32") fail("E_KERNEL_TYPE", `${what}: index must be u32`);
        return { type: b.ty.elem, text: `${expr.buffer}[${index.text}]` };
      }
      case "binary": {
        hasExactKeys(expr, ["kind", "op", "lhs", "rhs"], "E_KERNEL_STRUCTURE", what);
        const syms = { add: "+", sub: "-", mul: "*", div: "/" };
        if (!Object.prototype.hasOwnProperty.call(syms, expr.op)) {
          fail("E_KERNEL_STRUCTURE", `${what}: unknown binary op`);
        }
        const lhs = checkExpr(expr.lhs, what);
        const rhs = checkExpr(expr.rhs, what);
        if (!typesEqual(lhs.type, rhs.type)) {
          fail("E_KERNEL_TYPE", `${what}: binary operand types differ`);
        }
        if (!isNumericGpuType(lhs.type)) {
          fail("E_KERNEL_TYPE", `${what}: binary operands must be numeric`);
        }
        return { type: lhs.type, text: `(${lhs.text} ${syms[expr.op]} ${rhs.text})` };
      }
      case "cast": {
        hasExactKeys(expr, ["kind", "to", "operand"], "E_KERNEL_STRUCTURE", what);
        if (typeof expr.to !== "string" || !SCALARS.has(expr.to)) {
          fail("E_KERNEL_STRUCTURE", `${what}: bad cast target`);
        }
        const operand = checkExpr(expr.operand, what);
        if (typeof operand.type !== "string" || !NUMERIC_SCALARS.has(operand.type)) {
          fail("E_KERNEL_TYPE", `${what}: cast requires numeric scalar operand`);
        }
        if (!NUMERIC_SCALARS.has(expr.to)) fail("E_KERNEL_TYPE", `${what}: cast target must be numeric scalar`);
        return { type: expr.to, text: `${expr.to}(${operand.text})` };
      }
      default:
        fail("E_KERNEL_STRUCTURE", `${what}: unknown expr kind`);
    }
  }

  const bodyLines = [];
  for (let i = 0; i < payload.body.length; i++) {
    const stmt = payload.body[i];
    const what = `body ${i}`;
    if (!isObj(stmt) || typeof stmt.kind !== "string") fail("E_KERNEL_STRUCTURE", `${what}: malformed statement`);
    if (stmt.kind === "let") {
      hasExactKeys(stmt, ["kind", "id", "name", "expr"], "E_KERNEL_STRUCTURE", what);
      if (!isInt(stmt.id, 0) || stmt.id !== letCounter) {
        fail("E_KERNEL_BODY", `${what}: let ids must be dense in appearance order`);
      }
      if (typeof stmt.name !== "string" || stmt.name.length === 0) {
        fail("E_KERNEL_STRUCTURE", `${what}: let name must be non-empty`);
      }
      if (usedLetNames.has(stmt.name)) fail("E_KERNEL_STRUCTURE", `${what}: duplicate let name`);
      const val = checkExpr(stmt.expr, what);
      letTypes.set(stmt.id, val.type);
      letNames.set(stmt.id, stmt.name);
      usedLetNames.add(stmt.name);
      letCounter += 1;
      bodyLines.push(`  let ${stmt.name}: ${typeName(val.type)} = ${val.text};`);
    } else if (stmt.kind === "store") {
      hasExactKeys(stmt, ["kind", "buffer", "index", "value"], "E_KERNEL_STRUCTURE", what);
      if (typeof stmt.buffer !== "string" || stmt.buffer.length === 0) {
        fail("E_KERNEL_STRUCTURE", `${what}: bad buffer name`);
      }
      const b = bindingMap.get(stmt.buffer);
      if (!b) fail("E_KERNEL_STRUCTURE", `${what}: unknown buffer ${stmt.buffer}`);
      if (b.space !== "storage") fail("E_KERNEL_BINDING_ACCESS", `${what}: store to non-storage binding`);
      if (b.access !== "write" && b.access !== "read_write") {
        fail("E_KERNEL_BINDING_ACCESS", `${what}: store requires writable storage binding`);
      }
      const index = checkExpr(stmt.index, what);
      if (index.type !== "u32") fail("E_KERNEL_TYPE", `${what}: index must be u32`);
      const value = checkExpr(stmt.value, what);
      if (!typesEqual(value.type, b.ty.elem)) {
        fail("E_KERNEL_TYPE", `${what}: store value type does not match buffer element`);
      }
      bodyLines.push(`  ${stmt.buffer}[${index.text}] = ${value.text};`);
    } else if (stmt.kind === "barrier") {
      hasExactKeys(stmt, ["kind", "scope"], "E_KERNEL_STRUCTURE", what);
      if (stmt.scope !== "workgroup" && stmt.scope !== "storage") {
        fail("E_KERNEL_STRUCTURE", `${what}: bad barrier scope`);
      }
      bodyLines.push(`  ${stmt.scope === "workgroup" ? "workgroupBarrier" : "storageBarrier"}();`);
    } else {
      fail("E_KERNEL_STRUCTURE", `${what}: unknown statement kind`);
    }
  }

  const lines = [];
  for (const b of bindings) {
    if (b.space === "storage") {
      const access = b.access === "read" ? "read" : "read_write";
      lines.push(`@group(${b.group}) @binding(${b.binding}) var<storage, ${access}> ${b.name}: ${typeName(b.ty)};`);
    } else if (b.space === "uniform") {
      lines.push(`@group(${b.group}) @binding(${b.binding}) var<uniform> ${b.name}: ${typeName(b.ty)};`);
    } else {
      lines.push(`@group(${b.group}) @binding(${b.binding}) var ${b.name}: ${typeName(b.ty)};`);
    }
  }
  lines.push(`@compute @workgroup_size(${payload.workgroup_size[0]}, ${payload.workgroup_size[1]}, ${payload.workgroup_size[2]})`);
  if (params.length === 0) {
    lines.push(`fn ${payload.entry}() {`);
  } else {
    const plist = params.map((p) => `@builtin(${p.builtin}) ${p.name}: ${typeName(p.ty)}`).join(", ");
    lines.push(`fn ${payload.entry}(${plist}) {`);
  }
  for (const line of bodyLines) lines.push(line);
  lines.push("}");

  const manifestBindings = bindings.map((b) => ({
    group: b.group,
    binding: b.binding,
    name: b.name,
    space: b.space,
    access: b.access,
    elem: b.space === "storage" ? typeName(b.ty.elem) : typeName(b.ty),
  }));

  const result = {
    valid: true,
    entry: payload.entry,
    stage: payload.stage,
    workgroup_size: payload.workgroup_size,
    bindings: manifestBindings,
    shader: lines.join("\n"),
  };
  process.stdout.write(canon(result));
}

main();
