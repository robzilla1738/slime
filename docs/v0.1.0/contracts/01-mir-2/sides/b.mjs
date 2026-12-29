#!/usr/bin/env node
// Side B for contract 01 (MIR 2): independently verifies canonical wire and evaluates the stub entry.
import fs from "node:fs";

const SCALARS = new Set(["unit", "bool", "i32", "i64", "u32", "u64", "f32", "f64"]);
const CONST_KINDS = new Set(["unit", "bool", "i32", "i64", "u32", "u64", "f32", "f64"]);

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

function parseWire(bytes) {
  const text = bytes.toString("utf8");
  let obj;
  try {
    obj = JSON.parse(text);
  } catch (exc) {
    fail("E_CONTRACT_MALFORMED", `invalid JSON: ${exc.message}`);
  }
  if (canon(obj) !== text) fail("E_CONTRACT_NONCANONICAL", "wire bytes are not canonical JSON");
  if (obj === null || typeof obj !== "object" || Array.isArray(obj)) {
    fail("E_CONTRACT_MALFORMED", "envelope must be an object");
  }
  const keys = Object.keys(obj).sort();
  if (JSON.stringify(keys) !== JSON.stringify(["contract", "encoding", "payload", "version"])) {
    fail("E_CONTRACT_MALFORMED", "envelope keys must be contract, encoding, payload, version");
  }
  if (obj.contract !== "slime.mir") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 2) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 2`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function isInt(v) {
  return typeof v === "number" && Number.isInteger(v) && v >= 0;
}

function isObj(v) {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

function checkKeys(obj, required, code, what) {
  if (!isObj(obj)) fail(code, `${what} must be an object`);
  const keys = Object.keys(obj).sort();
  const want = [...required].sort();
  if (JSON.stringify(keys) !== JSON.stringify(want)) {
    fail(code, `${what} keys must be ${want.join(", ")}`);
  }
}

function checkSpan(s, code, what) {
  checkKeys(s, ["file", "start", "end"], code, what);
  if (!isInt(s.file) || !isInt(s.start) || !isInt(s.end) || s.start > s.end) {
    fail(code, `${what} has an invalid byte span`);
  }
}

function checkType(t, code, what) {
  if (typeof t === "string") {
    if (!SCALARS.has(t)) fail(code, `${what}: unknown scalar type ${t}`);
    return;
  }
  if (!isObj(t)) fail(code, `${what}: type must be a scalar or tagged object`);
  if (typeof t.kind !== "string") fail(code, `${what}: compound type needs kind`);
  if (["struct", "enum", "table", "columns", "handle", "func"].includes(t.kind)) {
    if (!isInt(t.id)) fail(code, `${what}: ${t.kind} type needs non-negative id`);
  } else if (t.kind === "tuple") {
    if (!Array.isArray(t.items)) fail(code, `${what}: tuple needs items`);
    t.items.forEach((item, i) => checkType(item, code, `${what}.items[${i}]`));
  } else if (t.kind === "array") {
    if (!isInt(t.len)) fail(code, `${what}: array needs len`);
    checkType(t.elem, code, `${what}.elem`);
  } else if (t.kind === "ref") {
    if (typeof t.mutable !== "boolean") fail(code, `${what}: ref needs mutable`);
    checkType(t.inner, code, `${what}.inner`);
  } else if (t.kind === "slice") {
    if (typeof t.mutable !== "boolean") fail(code, `${what}: slice needs mutable`);
    checkType(t.elem, code, `${what}.elem`);
  } else if (t.kind === "columns_view") {
    if (!isInt(t.elem) || typeof t.mutable !== "boolean" || !Array.isArray(t.fields)) {
      fail(code, `${what}: columns_view is malformed`);
    }
  } else {
    fail(code, `${what}: unknown type kind ${t.kind}`);
  }
}

function checkPlace(place, locals, code, what) {
  checkKeys(place, ["local", "projections"], code, what);
  if (!isInt(place.local) || place.local >= locals.length) {
    fail("E_MIR_LOCAL", `${what}: local ${place.local} does not exist`);
  }
  if (!Array.isArray(place.projections)) fail(code, `${what}: projections must be an array`);
  for (const [i, proj] of place.projections.entries()) {
    if (!isObj(proj) || typeof proj.kind !== "string") fail(code, `${what}.projections[${i}] malformed`);
    if (proj.kind === "deref") continue;
    if (!["field", "index", "downcast"].includes(proj.kind) || !isInt(proj.index)) {
      fail(code, `${what}.projections[${i}] malformed`);
    }
  }
  const ty = locals[place.local].ty;
  if (place.projections.length > 0 && typeof ty === "string" && !["array", "tuple", "ref", "slice"].includes(ty)) {
    fail("E_MIR_TYPE", `${what}: scalar local ${place.local} cannot be projected`);
  }
}

function checkOperand(op, locals, code, what) {
  if (!isObj(op) || typeof op.kind !== "string") fail(code, `${what}: operand malformed`);
  if (op.kind === "copy" || op.kind === "move") {
    checkKeys(op, ["kind", "place"], code, what);
    checkPlace(op.place, locals, code, `${what}.place`);
    return locals[op.place.local].ty;
  }
  if (op.kind === "const") {
    checkKeys(op, ["kind", "value"], code, what);
    const c = op.value;
    if (!isObj(c) || !CONST_KINDS.has(c.kind)) fail(code, `${what}: unknown const kind`);
    if (c.kind === "unit") {
      checkKeys(c, ["kind"], code, what);
      return "unit";
    }
    if (c.kind === "bool") {
      if (typeof c.value !== "boolean") fail(code, `${what}: bool const needs boolean value`);
      return "bool";
    }
    if (["i32", "i64", "u32", "u64"].includes(c.kind)) {
      if (typeof c.value !== "number" || !Number.isInteger(c.value)) fail(code, `${what}: integer const expected`);
      return c.kind;
    }
    if (!isObj(c) || typeof c.bits !== "string") fail(code, `${what}: float const needs bits`);
    return c.kind;
  }
  if (op.kind === "func") {
    if (!isInt(op.func)) fail(code, `${what}: func reference malformed`);
    return "func";
  }
  fail(code, `${what}: unknown operand kind ${op.kind}`);
}

function checkRvalue(rv, locals, retTy, funcCount) {
  if (!isObj(rv) || typeof rv.kind !== "string") fail("E_MIR_STRUCTURE", "rvalue malformed");
  if (rv.kind === "use") {
    return checkOperand(rv.operand, locals, "E_MIR_STRUCTURE", "rvalue.operand");
  }
  if (rv.kind === "binary") {
    const lhs = checkOperand(rv.lhs, locals, "E_MIR_STRUCTURE", "binary.lhs");
    const rhs = checkOperand(rv.rhs, locals, "E_MIR_STRUCTURE", "binary.rhs");
    if (lhs !== rhs) fail("E_MIR_TYPE", `binary operands differ: ${lhs} vs ${rhs}`);
    if (["add", "sub", "mul", "div", "lt", "le", "gt", "ge"].includes(rv.op)) {
      if (!["i32", "i64", "u32", "u64", "f32", "f64"].includes(lhs)) {
        fail("E_MIR_TYPE", `binary ${rv.op} requires numeric operands, got ${lhs}`);
      }
    } else if (rv.op === "eq" || rv.op === "and" || rv.op === "or") {
      if (rv.op !== "eq" && lhs !== "bool") fail("E_MIR_TYPE", `binary ${rv.op} requires bool operands`);
      return "bool";
    } else {
      fail("E_MIR_STRUCTURE", `unknown binary op ${rv.op}`);
    }
    return lhs;
  }
  if (rv.kind === "unary") {
    const ty = checkOperand(rv.operand, locals, "E_MIR_STRUCTURE", "unary.operand");
    if (rv.op === "neg" && !["i32", "i64", "f32", "f64"].includes(ty)) fail("E_MIR_TYPE", "neg requires signed numeric");
    if (rv.op === "not" && ty !== "bool") fail("E_MIR_TYPE", "not requires bool");
    return ty;
  }
  if (rv.kind === "borrow") {
    checkPlace(rv.place, locals, "E_MIR_STRUCTURE", "borrow.place");
    return {"kind": "ref", "mutable": Boolean(rv.mutable), "inner": locals[rv.place.local].ty};
  }
  if (rv.kind === "len" || rv.kind === "cast" || rv.kind === "static_bytes" || rv.kind === "read_global" ||
      rv.kind === "aggregate" || rv.kind === "alloc") {
    return retTy;
  }
  fail("E_MIR_STRUCTURE", `unknown rvalue kind ${rv.kind}`);
}

function evalConst(c) {
  if (c.kind === "unit") return 0n;
  if (c.kind === "bool") return c.value ? 1n : 0n;
  if (["i32", "i64", "u32", "u64"].includes(c.kind)) return BigInt(c.value);
  return null;
}

function checkModule(payload) {
  checkKeys(payload, ["name", "structs", "enums", "func_sigs", "functions", "entry_points"], "E_MIR_STRUCTURE", "payload");
  if (typeof payload.name !== "string" || payload.name.length === 0) fail("E_MIR_STRUCTURE", "module name required");
  if (!Array.isArray(payload.structs) || !Array.isArray(payload.enums)) fail("E_MIR_STRUCTURE", "structs/enums arrays required");
  if (!Array.isArray(payload.func_sigs) || !Array.isArray(payload.functions) || payload.functions.length === 0) {
    fail("E_MIR_STRUCTURE", "func_sigs/functions required");
  }
  payload.func_sigs.forEach((sig, i) => {
    checkKeys(sig, ["params", "ret"], "E_MIR_STRUCTURE", `func_sigs[${i}]`);
    if (!Array.isArray(sig.params)) fail("E_MIR_STRUCTURE", `func_sigs[${i}].params`);
    sig.params.forEach((p, j) => checkType(p, "E_MIR_TYPE", `func_sigs[${i}].params[${j}]`));
    checkType(sig.ret, "E_MIR_TYPE", `func_sigs[${i}].ret`);
  });
  const funcCount = payload.functions.length;
  payload.functions.forEach((fn, index) => {
    checkKeys(fn, ["id", "sig", "name", "is_pub", "capabilities", "param_count", "locals", "blocks", "entry_block", "ret_ty", "span"],
      "E_MIR_STRUCTURE", `functions[${index}]`);
    if (fn.id !== index) fail("E_MIR_FUNC", `function id ${fn.id} at index ${index} is not dense`);
    if (!isInt(fn.sig) || fn.sig >= payload.func_sigs.length) fail("E_MIR_FUNC", `function ${fn.name} has invalid sig`);
    if (typeof fn.name !== "string" || fn.name.length === 0) fail("E_MIR_STRUCTURE", "function name required");
    if (typeof fn.is_pub !== "boolean" || !Array.isArray(fn.capabilities) || fn.capabilities.some((c) => typeof c !== "string")) {
      fail("E_MIR_STRUCTURE", `function ${fn.name} metadata malformed`);
    }
    if (!isInt(fn.param_count) || fn.param_count > payload.func_sigs[fn.sig].params.length) {
      fail("E_MIR_FUNC", `function ${fn.name} param_count exceeds its signature`);
    }
    checkType(fn.ret_ty, "E_MIR_TYPE", `functions[${index}].ret_ty`);
    if (canon(fn.ret_ty) !== canon(payload.func_sigs[fn.sig].ret)) {
      fail("E_MIR_TYPE", `function ${fn.name} ret_ty does not match its FuncSig`);
    }
    checkSpan(fn.span, "E_MIR_STRUCTURE", `functions[${index}].span`);
    if (!Array.isArray(fn.locals)) fail("E_MIR_STRUCTURE", `function ${fn.name} locals must be an array`);
    fn.locals.forEach((loc, i) => {
      checkKeys(loc, ["id", "name", "ty"], "E_MIR_STRUCTURE", `functions[${index}].locals[${i}]`);
      if (loc.id !== i) fail("E_MIR_LOCAL", `local id ${loc.id} at index ${i} is not dense`);
      if (typeof loc.name !== "string" || !loc.name) fail("E_MIR_STRUCTURE", "local name required");
      checkType(loc.ty, "E_MIR_TYPE", `functions[${index}].locals[${i}].ty`);
    });
    if (!Array.isArray(fn.blocks) || fn.blocks.length === 0) fail("E_MIR_STRUCTURE", `function ${fn.name} needs blocks`);
    if (!isInt(fn.entry_block) || fn.entry_block >= fn.blocks.length) {
      fail("E_MIR_BLOCK", `function ${fn.name} entry_block ${fn.entry_block} does not exist`);
    }
    fn.blocks.forEach((block, bi) => {
      checkKeys(block, ["id", "statements", "terminator"], "E_MIR_STRUCTURE", `functions[${index}].blocks[${bi}]`);
      if (block.id !== bi) fail("E_MIR_BLOCK", `block id ${block.id} at index ${bi} is not dense`);
      if (!Array.isArray(block.statements)) fail("E_MIR_STRUCTURE", `block ${bi} statements must be an array`);
      block.statements.forEach((stmt, si) => {
        const what = `block ${bi} statement ${si}`;
        if (!isObj(stmt) || typeof stmt.kind !== "string") fail("E_MIR_STRUCTURE", `${what} malformed`);
        const kind = stmt.kind;
        if (kind === "assign") {
          checkKeys(stmt, ["kind", "place", "rvalue", "span"], "E_MIR_STRUCTURE", what);
          checkPlace(stmt.place, fn.locals, "E_MIR_LOCAL", `${what}.place`);
          checkSpan(stmt.span, "E_MIR_STRUCTURE", `${what}.span`);
          const rvTy = checkRvalue(stmt.rvalue, fn.locals, fn.ret_ty, funcCount);
          const placeTy = fn.locals[stmt.place.local].ty;
          if (canon(rvTy) !== canon(placeTy)) {
            fail("E_MIR_TYPE", `assignment ${bi}:${si} writes ${placeTy} from ${JSON.stringify(rvTy)}`);
          }
        } else if (kind === "nop") {
          checkKeys(stmt, ["kind", "span"], "E_MIR_STRUCTURE", what);
          checkSpan(stmt.span, "E_MIR_STRUCTURE", `${what}.span`);
        } else if (kind === "write_global") {
          checkKeys(stmt, ["kind", "global", "value", "span"], "E_MIR_STRUCTURE", what);
          if (!isInt(stmt.global)) fail("E_MIR_STRUCTURE", `${what}: global id must be a non-negative integer`);
          checkOperand(stmt.value, fn.locals, "E_MIR_STRUCTURE", `${what}.value`);
          checkSpan(stmt.span, "E_MIR_STRUCTURE", `${what}.span`);
        } else if (kind === "drop") {
          checkKeys(stmt, ["kind", "place", "span"], "E_MIR_STRUCTURE", what);
          checkPlace(stmt.place, fn.locals, "E_MIR_LOCAL", `${what}.place`);
          checkSpan(stmt.span, "E_MIR_STRUCTURE", `${what}.span`);
        } else if (kind === "print") {
          checkKeys(stmt, ["kind", "format", "value", "span"], "E_MIR_STRUCTURE", what);
          if (!["str", "string", "bool", "signed", "unsigned", "f32", "f64"].includes(stmt.format)) {
            fail("E_MIR_STRUCTURE", `${what}: unknown print format`);
          }
          checkOperand(stmt.value, fn.locals, "E_MIR_STRUCTURE", `${what}.value`);
          checkSpan(stmt.span, "E_MIR_STRUCTURE", `${what}.span`);
        } else if (kind === "assert") {
          checkKeys(stmt, ["kind", "cond", "message", "span"], "E_MIR_STRUCTURE", what);
          if (checkOperand(stmt.cond, fn.locals, "E_MIR_STRUCTURE", `${what}.cond`) !== "bool") {
            fail("E_MIR_TYPE", `${what}: assert condition must be bool`);
          }
          if (typeof stmt.message !== "string") fail("E_MIR_STRUCTURE", `${what}: assert message must be a string`);
          checkSpan(stmt.span, "E_MIR_STRUCTURE", `${what}.span`);
        } else {
          fail("E_MIR_STRUCTURE", `${what}: unknown statement kind ${kind}`);
        }
      });
      const term = block.terminator;
      if (!isObj(term) || typeof term.kind !== "string") fail("E_MIR_STRUCTURE", `block ${bi} terminator malformed`);
      if (term.kind === "return") {
        checkKeys(term, ["kind", "value", "span"], "E_MIR_STRUCTURE", `block ${bi} return`);
        checkSpan(term.span, "E_MIR_STRUCTURE", `block ${bi} return span`);
        const ty = checkOperand(term.value, fn.locals, "E_MIR_STRUCTURE", `block ${bi} return value`);
        if (canon(ty) !== canon(fn.ret_ty)) fail("E_MIR_TYPE", `return type ${JSON.stringify(ty)} != ${JSON.stringify(fn.ret_ty)}`);
      } else if (term.kind === "goto") {
        checkKeys(term, ["kind", "target"], "E_MIR_STRUCTURE", `block ${bi} goto`);
        if (!isInt(term.target) || term.target >= fn.blocks.length) fail("E_MIR_BLOCK", `goto target ${term.target} does not exist`);
      } else if (term.kind === "branch") {
        checkKeys(term, ["kind", "cond", "then_block", "else_block", "span"], "E_MIR_STRUCTURE", `block ${bi} branch`);
        checkSpan(term.span, "E_MIR_STRUCTURE", `block ${bi} branch span`);
        if (checkOperand(term.cond, fn.locals, "E_MIR_STRUCTURE", "branch cond") !== "bool") fail("E_MIR_TYPE", "branch condition must be bool");
        for (const key of ["then_block", "else_block"]) {
          if (!isInt(term[key]) || term[key] >= fn.blocks.length) fail("E_MIR_BLOCK", `branch ${key} ${term[key]} does not exist`);
        }
      } else if (term.kind === "call") {
        checkKeys(term, ["kind", "callee", "args", "dst", "next", "span"], "E_MIR_STRUCTURE", `block ${bi} call`);
        checkSpan(term.span, "E_MIR_STRUCTURE", `block ${bi} call span`);
        checkOperand(term.callee, fn.locals, "E_MIR_STRUCTURE", "call callee");
        if (!isInt(term.next) || term.next >= fn.blocks.length) fail("E_MIR_BLOCK", `call next ${term.next} does not exist`);
        if (!Array.isArray(term.args)) fail("E_MIR_STRUCTURE", "call args must be an array");
        term.args.forEach((a) => checkOperand(a, fn.locals, "E_MIR_STRUCTURE", "call arg"));
        if (term.dst !== null) checkPlace(term.dst, fn.locals, "E_MIR_LOCAL", "call dst");
      } else if (term.kind === "trap" || term.kind === "unreachable") {
        checkSpan(term.span, "E_MIR_STRUCTURE", `block ${bi} ${term.kind} span`);
      } else {
        fail("E_MIR_STRUCTURE", `unknown terminator kind ${term.kind}`);
      }
    });
  });
  if (!Array.isArray(payload.entry_points)) fail("E_MIR_STRUCTURE", "entry_points must be an array");
  payload.entry_points.forEach((id) => {
    if (!isInt(id) || id >= payload.functions.length) fail("E_MIR_FUNC", `entry point ${id} does not exist`);
  });
}

function evalFunction(fn) {
  if (fn.param_count !== 0) return null;
  const block = fn.blocks[fn.entry_block];
  const values = new Map();
  for (const stmt of block.statements) {
    if (stmt.kind === "nop") continue;
    if (stmt.kind !== "assign" || stmt.place.projections.length !== 0) return null;
    const rv = stmt.rvalue;
    let value;
    if (rv.kind === "use") {
      value = evalOperand(rv.operand, values);
    } else if (rv.kind === "binary") {
      const a = evalOperand(rv.lhs, values);
      const b = evalOperand(rv.rhs, values);
      if (a === null || b === null) return null;
      if (rv.op === "add") value = a + b;
      else if (rv.op === "sub") value = a - b;
      else if (rv.op === "mul") value = a * b;
      else return null;
    } else {
      return null;
    }
    if (value === null) return null;
    values.set(stmt.place.local, value);
  }
  const term = block.terminator;
  if (term.kind !== "return") return null;
  const value = evalOperand(term.value, values);
  if (value === null) return null;
  const max = 9007199254740991n;
  if (value > max || value < -max) return null;
  return Number(value);
}

function evalOperand(op, values) {
  if (op.kind === "const") return evalConst(op.value);
  if (op.kind === "copy") {
    if (op.place.projections.length !== 0) return null;
    const v = values.get(op.place.local);
    return v === undefined ? null : v;
  }
  return null;
}

function signature(sig) {
  const show = (t) => (typeof t === "string" ? t : t.kind);
  return `(${sig.params.map(show).join(", ")}) -> ${show(sig.ret)}`;
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkModule(payload);
  const fn = payload.functions[payload.entry_points.length ? payload.entry_points[0] : 0];
  let instructions = 0;
  for (const fn of payload.functions) instructions += fn.blocks.reduce((n, b) => n + b.statements.length + 1, 0);
  const value = evalFunction(fn);
  const result = {
    verified: true,
    module: payload.name,
    entry: fn.name,
    signature: signature(payload.func_sigs[fn.sig]),
    value,
    instruction_count: instructions,
  };
  fs.writeSync(1, canon(result));
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
