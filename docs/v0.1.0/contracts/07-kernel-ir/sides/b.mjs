#!/usr/bin/env node
// Side B for contract 07: validates Kernel IR and emits the canonical WGSL stub shader.
import fs from "node:fs";

const SCALARS = new Set(["bool", "i32", "u32", "f32"]);
const NUMERIC = new Set(["i32", "u32", "f32"]);
const BUILTINS = new Set(["global_invocation_id", "local_invocation_id", "workgroup_id"]);
const IDENT = /^[A-Za-z_][A-Za-z0-9_]*$/;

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
  if (obj.contract !== "slime.kernel") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function checkType(ty, what) {
  if (typeof ty === "string") {
    if (!SCALARS.has(ty)) fail("E_KERNEL_STRUCTURE", `${what}: unknown scalar ${ty}`);
    return;
  }
  if (!isObj(ty) || typeof ty.kind !== "string") fail("E_KERNEL_STRUCTURE", `${what}: malformed type`);
  if (ty.kind === "vector") {
    checkKeys(ty, ["kind", "size", "scalar"], "E_KERNEL_STRUCTURE", what);
    if (![2, 3, 4].includes(ty.size) || !SCALARS.has(ty.scalar)) fail("E_KERNEL_STRUCTURE", `${what}: bad vector type`);
  } else if (ty.kind === "array") {
    checkKeys(ty, ["kind", "elem"], "E_KERNEL_STRUCTURE", what);
    checkType(ty.elem, `${what}.elem`);
  } else if (ty.kind === "struct") {
    checkKeys(ty, ["kind", "name"], "E_KERNEL_STRUCTURE", what);
    if (typeof ty.name !== "string" || !IDENT.test(ty.name)) fail("E_KERNEL_STRUCTURE", `${what}: bad struct name`);
  } else if (ty.kind === "texture") {
    checkKeys(ty, ["kind", "dim", "sampled"], "E_KERNEL_STRUCTURE", what);
    if (!["2d", "cube", "depth_2d"].includes(ty.dim) || !SCALARS.has(ty.sampled)) fail("E_KERNEL_STRUCTURE", `${what}: bad texture`);
  } else if (ty.kind === "sampler") {
    checkKeys(ty, ["kind", "comparison"], "E_KERNEL_STRUCTURE", what);
    if (typeof ty.comparison !== "boolean") fail("E_KERNEL_STRUCTURE", `${what}: bad sampler`);
  } else {
    fail("E_KERNEL_STRUCTURE", `${what}: unknown type kind ${ty.kind}`);
  }
}

function typeKey(ty) {
  return canon(ty);
}

function typeName(ty) {
  if (typeof ty === "string") return ty;
  if (ty.kind === "vector") return `vec${ty.size}<${ty.scalar}>`;
  if (ty.kind === "array") return `array<${typeName(ty.elem)}>`;
  if (ty.kind === "struct") return ty.name;
  if (ty.kind === "texture") {
    if (ty.dim === "depth_2d") return "texture_depth_2d";
    return `texture_${ty.dim}<${ty.sampled}>`;
  }
  return ty.comparison ? "sampler_comparison" : "sampler";
}

function bindingDecl(binding) {
  const head = `@group(${binding.group}) @binding(${binding.binding})`;
  if (binding.space === "storage") {
    const access = binding.access === "read" ? "read" : "read_write";
    return `${head} var<storage, ${access}> ${binding.name}: array<${typeName(binding.ty.elem)}>;`;
  }
  if (binding.space === "uniform") {
    return `${head} var<uniform> ${binding.name}: ${typeName(binding.ty)};`;
  }
  return `${head} var ${binding.name}: ${typeName(binding.ty)};`;
}

function checkExpr(expr, env, params, bindings, what) {
  if (!isObj(expr) || typeof expr.kind !== "string") fail("E_KERNEL_STRUCTURE", `${what}: malformed expr`);
  if (expr.kind === "const") {
    checkKeys(expr, ["kind", "ty", "value"], "E_KERNEL_STRUCTURE", what);
    if (!SCALARS.has(expr.ty)) fail("E_KERNEL_STRUCTURE", `${what}: const type must be scalar`);
    if (expr.ty === "bool" && typeof expr.value !== "boolean") fail("E_KERNEL_TYPE", `${what}: bool const needs boolean`);
    if (expr.ty !== "bool" && (!Number.isInteger(expr.value) || typeof expr.value === "boolean")) {
      fail("E_KERNEL_TYPE", `${what}: numeric const needs integer value`);
    }
    return expr.ty;
  }
  if (expr.kind === "local") {
    checkKeys(expr, ["kind", "id"], "E_KERNEL_STRUCTURE", what);
    if (!isInt(expr.id) || !env.has(expr.id)) fail("E_KERNEL_LOCAL", `${what}: local ${expr.id} is not bound yet`);
    return env.get(expr.id);
  }
  if (expr.kind === "param") {
    checkKeys(expr, ["kind", "name"], "E_KERNEL_STRUCTURE", what);
    if (typeof expr.name !== "string" || !params.has(expr.name)) fail("E_KERNEL_STRUCTURE", `${what}: unknown param`);
    return params.get(expr.name);
  }
  if (expr.kind === "component") {
    checkKeys(expr, ["kind", "expr", "component"], "E_KERNEL_STRUCTURE", what);
    const inner = checkExpr(expr.expr, env, params, bindings, `${what}.expr`);
    if (typeof inner === "string" || inner.kind !== "vector") fail("E_KERNEL_TYPE", `${what}: component needs vector`);
    const idx = {x: 0, y: 1, z: 2, w: 3}[expr.component];
    if (idx === undefined || idx >= inner.size) fail("E_KERNEL_TYPE", `${what}: bad component ${expr.component}`);
    return inner.scalar;
  }
  if (expr.kind === "load") {
    checkKeys(expr, ["kind", "buffer", "index"], "E_KERNEL_STRUCTURE", what);
    const binding = bindings.get(expr.buffer);
    if (!binding) fail("E_KERNEL_STRUCTURE", `${what}: unknown buffer ${expr.buffer}`);
    if (binding.space !== "storage") fail("E_KERNEL_BINDING_ACCESS", `${what}: load from non-storage ${expr.buffer}`);
    if (!["read", "read_write"].includes(binding.access)) {
      fail("E_KERNEL_BINDING_ACCESS", `${what}: load from ${binding.access}-only buffer ${expr.buffer}`);
    }
    if (!isObj(binding.ty) || binding.ty.kind !== "array") fail("E_KERNEL_TYPE", `${what}: buffer ${expr.buffer} is not an array`);
    const idxTy = checkExpr(expr.index, env, params, bindings, `${what}.index`);
    if (idxTy !== "u32") fail("E_KERNEL_TYPE", `${what}: load index must be u32`);
    return binding.ty.elem;
  }
  if (expr.kind === "binary") {
    checkKeys(expr, ["kind", "op", "lhs", "rhs"], "E_KERNEL_STRUCTURE", what);
    if (!["add", "sub", "mul", "div"].includes(expr.op)) fail("E_KERNEL_STRUCTURE", `${what}: unknown binary op`);
    const lhs = checkExpr(expr.lhs, env, params, bindings, `${what}.lhs`);
    const rhs = checkExpr(expr.rhs, env, params, bindings, `${what}.rhs`);
    if (typeKey(lhs) !== typeKey(rhs)) fail("E_KERNEL_TYPE", `${what}: binary operands differ`);
    const scalar = typeof lhs === "string" ? lhs : lhs.kind === "vector" ? lhs.scalar : null;
    if (!NUMERIC.has(scalar)) fail("E_KERNEL_TYPE", `${what}: binary requires numeric scalar/vector`);
    return lhs;
  }
  if (expr.kind === "cast") {
    checkKeys(expr, ["kind", "to", "operand"], "E_KERNEL_STRUCTURE", what);
    if (!NUMERIC.has(expr.to)) fail("E_KERNEL_TYPE", `${what}: cast target must be numeric scalar`);
    const from = checkExpr(expr.operand, env, params, bindings, `${what}.operand`);
    if (!NUMERIC.has(from)) fail("E_KERNEL_TYPE", `${what}: cast operand must be numeric scalar`);
    return expr.to;
  }
  fail("E_KERNEL_STRUCTURE", `${what}: unknown expr kind ${expr.kind}`);
}

function formatExpr(expr, names) {
  if (expr.kind === "const") return expr.ty === "bool" ? String(expr.value) : `${expr.value}`;
  if (expr.kind === "local") return names.get(expr.id);
  if (expr.kind === "param") return expr.name;
  if (expr.kind === "component") return `${formatExpr(expr.expr, names)}.${expr.component}`;
  if (expr.kind === "load") return `${expr.buffer}[${formatExpr(expr.index, names)}]`;
  if (expr.kind === "binary") {
    const op = {add: "+", sub: "-", mul: "*", div: "/"}[expr.op];
    return `(${formatExpr(expr.lhs, names)} ${op} ${formatExpr(expr.rhs, names)})`;
  }
  if (expr.kind === "cast") return `${expr.to}(${formatExpr(expr.operand, names)})`;
  throw new Error(`unformatted expr ${expr.kind}`);
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["bindings", "body", "entry", "params", "stage", "workgroup_size"], "E_KERNEL_STRUCTURE", "payload");
  if (typeof payload.entry !== "string" || !IDENT.test(payload.entry)) fail("E_KERNEL_STRUCTURE", "entry must be an identifier");
  if (!["compute", "vertex", "fragment"].includes(payload.stage)) fail("E_KERNEL_STRUCTURE", "unknown stage");
  if (payload.stage !== "compute") fail("E_KERNEL_STAGE", `tiny backend supports compute only, got ${payload.stage}`);
  if (!Array.isArray(payload.workgroup_size) || payload.workgroup_size.length !== 3 ||
      payload.workgroup_size.some((v) => !Number.isInteger(v) || v < 0) ||
      payload.workgroup_size.some((v) => v > 1024) ||
      payload.workgroup_size[0] * payload.workgroup_size[1] * payload.workgroup_size[2] > 1024 ||
      payload.workgroup_size.some((v) => v < 1)) {
    fail("E_KERNEL_WORKGROUP", "workgroup dimensions must be 1..1024 with product <= 1024");
  }

  if (!Array.isArray(payload.bindings)) fail("E_KERNEL_STRUCTURE", "bindings must be an array");
  const bindings = new Map();
  const slots = new Set();
  let previousSlot = null;
  for (const [idx, binding] of payload.bindings.entries()) {
    checkKeys(binding, ["access", "binding", "group", "name", "space", "ty"], "E_KERNEL_STRUCTURE", `bindings[${idx}]`);
    if (!isInt(binding.group) || !isInt(binding.binding)) fail("E_KERNEL_STRUCTURE", `bindings[${idx}]: slot must be u32`);
    if (typeof binding.name !== "string" || !IDENT.test(binding.name) || bindings.has(binding.name)) {
      fail("E_KERNEL_STRUCTURE", `bindings[${idx}]: name must be a unique identifier`);
    }
    const slotKey = `${binding.group}:${binding.binding}`;
    if (slots.has(slotKey)) fail("E_KERNEL_BINDING_DUP", `duplicate binding slot (${binding.group},${binding.binding})`);
    slots.add(slotKey);
    if (previousSlot !== null &&
        (binding.group < previousSlot[0] ||
         (binding.group === previousSlot[0] && binding.binding <= previousSlot[1]))) {
      fail("E_KERNEL_NONCANONICAL", "bindings must be sorted by (group, binding)");
    }
    previousSlot = [binding.group, binding.binding];
    if (!["storage", "uniform", "handle"].includes(binding.space)) fail("E_KERNEL_STRUCTURE", `bindings[${idx}]: bad space`);
    if (!["read", "write", "read_write", "sample"].includes(binding.access)) fail("E_KERNEL_STRUCTURE", `bindings[${idx}]: bad access`);
    checkType(binding.ty, `bindings[${idx}].ty`);
    if (binding.space === "storage") {
      if (!isObj(binding.ty) || binding.ty.kind !== "array" || !["read", "write", "read_write"].includes(binding.access)) {
        fail("E_KERNEL_BINDING", `binding ${binding.name}: storage requires array type and read/write/read_write access`);
      }
    } else if (binding.space === "uniform") {
      if (binding.access !== "read" || (isObj(binding.ty) && binding.ty.kind === "array")) {
        fail("E_KERNEL_BINDING", `binding ${binding.name}: uniform requires read access and non-array type`);
      }
    } else if (binding.access !== "sample" || !isObj(binding.ty) || !["texture", "sampler"].includes(binding.ty.kind)) {
      fail("E_KERNEL_BINDING", `binding ${binding.name}: handle requires texture/sampler type and sample access`);
    }
    bindings.set(binding.name, binding);
  }

  if (!Array.isArray(payload.params)) fail("E_KERNEL_STRUCTURE", "params must be an array");
  const params = new Map();
  for (const [idx, param] of payload.params.entries()) {
    checkKeys(param, ["builtin", "name", "ty"], "E_KERNEL_STRUCTURE", `params[${idx}]`);
    if (typeof param.name !== "string" || !IDENT.test(param.name) || params.has(param.name)) {
      fail("E_KERNEL_STRUCTURE", `params[${idx}]: name must be a unique identifier`);
    }
    if (!BUILTINS.has(param.builtin)) fail("E_KERNEL_STRUCTURE", `params[${idx}]: unknown builtin`);
    if (typeof param.ty !== "string" && isObj(param.ty)) {
      checkType(param.ty, `params[${idx}].ty`);
      if (param.ty.kind === "vector" && param.ty.size === 3 && param.ty.scalar === "u32") {
        params.set(param.name, param.ty);
      } else {
        fail("E_KERNEL_TYPE", `params[${idx}]: builtin must be vec3<u32>`);
      }
    } else {
      fail("E_KERNEL_TYPE", `params[${idx}]: builtin must be vec3<u32>`);
    }
  }
  if (!Array.isArray(payload.body)) fail("E_KERNEL_STRUCTURE", "body must be an array");
  const env = new Map();
  const names = new Map();
  const letNames = new Set();
  let letCount = 0;
  const lines = [];
  for (const [idx, stmt] of payload.body.entries()) {
    if (!isObj(stmt) || typeof stmt.kind !== "string") fail("E_KERNEL_STRUCTURE", `body[${idx}] malformed`);
    if (stmt.kind === "let") {
      checkKeys(stmt, ["expr", "id", "kind", "name"], "E_KERNEL_STRUCTURE", `body[${idx}]`);
      if (stmt.id !== letCount) fail("E_KERNEL_BODY", `let id ${stmt.id} at position ${letCount} is not dense`);
      if (typeof stmt.name !== "string" || !IDENT.test(stmt.name) || letNames.has(stmt.name)) {
        fail("E_KERNEL_STRUCTURE", `body[${idx}]: let name must be a unique identifier`);
      }
      const ty = checkExpr(stmt.expr, env, params, bindings, `body[${idx}].expr`);
      env.set(stmt.id, ty);
      names.set(stmt.id, stmt.name);
      letNames.add(stmt.name);
      letCount += 1;
      lines.push(`  let ${stmt.name}: ${typeName(ty)} = ${formatExpr(stmt.expr, names)};`);
    } else if (stmt.kind === "store") {
      checkKeys(stmt, ["buffer", "index", "kind", "value"], "E_KERNEL_STRUCTURE", `body[${idx}]`);
      const binding = bindings.get(stmt.buffer);
      if (!binding) fail("E_KERNEL_STRUCTURE", `body[${idx}]: unknown buffer ${stmt.buffer}`);
      if (binding.space !== "storage") fail("E_KERNEL_BINDING_ACCESS", `body[${idx}]: store to non-storage ${stmt.buffer}`);
      if (!["write", "read_write"].includes(binding.access)) {
        fail("E_KERNEL_BINDING_ACCESS", `body[${idx}]: store to ${binding.access}-only buffer ${stmt.buffer}`);
      }
      if (!isObj(binding.ty) || binding.ty.kind !== "array") fail("E_KERNEL_TYPE", `body[${idx}]: buffer is not an array`);
      const idxTy = checkExpr(stmt.index, env, params, bindings, `body[${idx}].index`);
      if (idxTy !== "u32") fail("E_KERNEL_TYPE", `body[${idx}]: store index must be u32`);
      const valTy = checkExpr(stmt.value, env, params, bindings, `body[${idx}].value`);
      if (typeKey(valTy) !== typeKey(binding.ty.elem)) {
        fail("E_KERNEL_TYPE", `body[${idx}]: store value type does not match buffer element`);
      }
      lines.push(`  ${stmt.buffer}[${formatExpr(stmt.index, names)}] = ${formatExpr(stmt.value, names)};`);
    } else if (stmt.kind === "barrier") {
      checkKeys(stmt, ["kind", "scope"], "E_KERNEL_STRUCTURE", `body[${idx}]`);
      if (!["workgroup", "storage"].includes(stmt.scope)) fail("E_KERNEL_STRUCTURE", `body[${idx}]: bad barrier scope`);
      lines.push(stmt.scope === "workgroup" ? "  workgroupBarrier();" : "  storageBarrier();");
    } else {
      fail("E_KERNEL_STRUCTURE", `body[${idx}]: unknown statement kind ${stmt.kind}`);
    }
  }

  const decl = payload.bindings.map((binding) => bindingDecl(binding));
  const wg = payload.workgroup_size.join(", ");
  const paramText = payload.params.map((p) => `@builtin(${p.builtin}) ${p.name}: ${typeName(p.ty)}`).join(", ");
  const shader = [
    ...decl,
    `@compute @workgroup_size(${wg})`,
    `fn ${payload.entry}(${paramText}) {`,
    ...lines,
    "}",
  ].join("\n");
  const manifest = payload.bindings.map((b) => ({
    group: b.group,
    binding: b.binding,
    name: b.name,
    space: b.space,
    access: b.access,
    elem: b.space === "storage" ? typeName(b.ty.elem) : typeName(b.ty),
  }));
  fs.writeSync(1, canon({
    valid: true,
    entry: payload.entry,
    stage: payload.stage,
    workgroup_size: payload.workgroup_size,
    bindings: manifest,
    shader,
  }));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
