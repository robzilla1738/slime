// Independent Side B for 08-task-runtime (slime.tasks v1): reference state machine.
// Written fresh from README.md, schema.json, example.json and VERSIONING.md.
import fs from "node:fs";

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
  if (env.contract !== "slime.tasks") fail("E_CONTRACT_ID", "wrong contract identifier");
  if (env.version !== 1) fail("E_CONTRACT_VERSION", "unsupported contract version; expected 1");
  if (env.encoding !== "json") fail("E_CONTRACT_ENCODING", "wrong encoding");
  return env.payload;
}

function checkEventShape(ev, what) {
  if (!isObj(ev) || typeof ev.kind !== "string") fail("E_TASK_STRUCTURE", `${what}: malformed event`);
  const kind = ev.kind;
  const shapes = {
    spawn: ["kind", "seq", "task", "parent"],
    admit: ["kind", "seq", "task"],
    park: ["kind", "seq", "task", "reason"],
    wake: ["kind", "seq", "task", "reason"],
    chan_send: ["kind", "seq", "task", "chan", "value", "ticket"],
    chan_recv: ["kind", "seq", "task", "chan", "value", "ticket"],
    chan_close: ["kind", "seq", "task", "chan"],
    complete: ["kind", "seq", "task", "result"],
    trap: ["kind", "seq", "task", "message"],
    cancel: ["kind", "seq", "scope"],
    scope_exit: ["kind", "seq", "scope"],
  };
  if (!Object.prototype.hasOwnProperty.call(shapes, kind)) {
    fail("E_TASK_STRUCTURE", `${what}: unknown event kind`);
  }
  hasExactKeys(ev, shapes[kind], "E_TASK_STRUCTURE", what);
  if (!isInt(ev.seq, 1)) fail("E_TASK_STRUCTURE", `${what}: seq must be positive`);
  if (kind === "spawn") {
    if (!isInt(ev.task, 1)) fail("E_TASK_STRUCTURE", `${what}: bad task id`);
    if (ev.parent !== null && !isInt(ev.parent, 1)) fail("E_TASK_STRUCTURE", `${what}: bad parent id`);
  } else if (kind === "cancel" || kind === "scope_exit") {
    if (!isInt(ev.scope, 1)) fail("E_TASK_STRUCTURE", `${what}: bad scope id`);
  } else {
    if (!isInt(ev.task, 1)) fail("E_TASK_STRUCTURE", `${what}: bad task id`);
    if (kind === "park") {
      if (!["chan_recv", "chan_send", "lock", "timer"].includes(ev.reason)) {
        fail("E_TASK_STRUCTURE", `${what}: bad park reason`);
      }
    } else if (kind === "wake") {
      if (!["chan_ready", "lock_ready", "timer"].includes(ev.reason)) {
        fail("E_TASK_STRUCTURE", `${what}: bad wake reason`);
      }
    } else if (kind === "chan_send" || kind === "chan_recv") {
      if (!isInt(ev.chan, 1)) fail("E_TASK_STRUCTURE", `${what}: bad channel id`);
      if (!isInt(ev.value)) fail("E_TASK_STRUCTURE", `${what}: value must be an integer`);
      if (!isInt(ev.ticket, 1)) fail("E_TASK_STRUCTURE", `${what}: bad ticket`);
    } else if (kind === "chan_close") {
      if (!isInt(ev.chan, 1)) fail("E_TASK_STRUCTURE", `${what}: bad channel id`);
    } else if (kind === "complete") {
      if (!isInt(ev.result)) fail("E_TASK_STRUCTURE", `${what}: result must be an integer`);
    } else if (kind === "trap") {
      if (typeof ev.message !== "string") fail("E_TASK_STRUCTURE", `${what}: message must be a string`);
    }
  }
  return ev;
}

function main() {
  const env = readWire();
  const payload = checkEnvelope(env);
  hasExactKeys(payload, ["scope", "max_children", "events"], "E_TASK_STRUCTURE", "payload");
  if (!isInt(payload.scope, 1)) fail("E_TASK_STRUCTURE", "scope must be a positive integer");
  if (!isInt(payload.max_children, 1)) fail("E_TASK_STRUCTURE", "max_children must be >= 1");
  if (!Array.isArray(payload.events) || payload.events.length === 0) {
    fail("E_TASK_STRUCTURE", "events must be a non-empty array");
  }
  const events = payload.events.map((ev, i) => checkEventShape(ev, `event ${i}`));

  const states = new Map();
  const channels = new Map();
  let deliveries = 0;
  let trapped = false;
  let cancelOccurred = false;
  let failureSelector = null;
  let scopeExited = false;
  let finalSeen = false;

  const terminal = (st) => st === "done" || st === "trapped" || st === "cancelled";
  const requireTask = (id, what) => {
    if (!states.has(id)) fail("E_TASK_UNKNOWN", `${what}: unknown task ${id}`);
    return states.get(id);
  };
  const activeSlots = () => {
    let n = 0;
    for (const st of states.values()) {
      if (st === "running" || st === "parked") n += 1;
    }
    return n;
  };

  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    const what = `event ${i + 1} (${ev.kind})`;
    if (ev.seq !== i + 1) fail("E_TASK_SEQUENCE", `${what}: seq must be dense from 1`);

    switch (ev.kind) {
      case "spawn": {
        if (states.has(ev.task)) fail("E_TASK_STATE", `${what}: duplicate task id`);
        if (ev.parent !== null) {
          const pst = requireTask(ev.parent, what);
          if (terminal(pst)) fail("E_TASK_STATE", `${what}: parent is terminal`);
        }
        states.set(ev.task, "ready");
        break;
      }
      case "admit": {
        const st = requireTask(ev.task, what);
        if (st !== "ready") fail("E_TASK_STATE", `${what}: only ready tasks may be admitted`);
        if (activeSlots() >= payload.max_children) {
          fail("E_TASK_CAPACITY", `${what}: task capacity exceeded`);
        }
        states.set(ev.task, "running");
        break;
      }
      case "park": {
        const st = requireTask(ev.task, what);
        if (st !== "running") fail("E_TASK_STATE", `${what}: only running tasks may park`);
        states.set(ev.task, "parked");
        break;
      }
      case "wake": {
        const st = requireTask(ev.task, what);
        if (st !== "parked") fail("E_TASK_STATE", `${what}: only parked tasks may wake`);
        states.set(ev.task, "running");
        break;
      }
      case "chan_send": {
        const st = requireTask(ev.task, what);
        if (st !== "running") fail("E_TASK_STATE", `${what}: sender must be running`);
        let ch = channels.get(ev.chan);
        if (!ch) {
          ch = { closed: false, nextTicket: 1, queue: [] };
          channels.set(ev.chan, ch);
        }
        if (ch.closed) fail("E_TASK_CHANNEL", `${what}: channel is closed`);
        if (ev.ticket !== ch.nextTicket) fail("E_TASK_CHANNEL", `${what}: wrong send ticket`);
        ch.nextTicket += 1;
        ch.queue.push({ value: ev.value, ticket: ev.ticket });
        break;
      }
      case "chan_recv": {
        const st = requireTask(ev.task, what);
        if (st !== "running") fail("E_TASK_STATE", `${what}: receiver must be running`);
        const ch = channels.get(ev.chan);
        if (!ch) fail("E_TASK_CHANNEL", `${what}: unknown channel`);
        const head = ch.queue[0];
        if (!head || head.value !== ev.value || head.ticket !== ev.ticket) {
          fail("E_TASK_CHANNEL", `${what}: receive does not match channel head`);
        }
        ch.queue.shift();
        deliveries += 1;
        break;
      }
      case "chan_close": {
        const st = requireTask(ev.task, what);
        if (st !== "running") fail("E_TASK_STATE", `${what}: closer must be running`);
        const ch = channels.get(ev.chan);
        if (!ch) fail("E_TASK_CHANNEL", `${what}: unknown channel`);
        if (ch.closed) fail("E_TASK_CHANNEL", `${what}: channel already closed`);
        if (ch.queue.length !== 0) fail("E_TASK_CHANNEL", `${what}: channel queue not empty`);
        ch.closed = true;
        break;
      }
      case "complete": {
        const st = requireTask(ev.task, what);
        if (st !== "running") fail("E_TASK_STATE", `${what}: only running tasks may complete`);
        states.set(ev.task, "done");
        break;
      }
      case "trap": {
        const st = requireTask(ev.task, what);
        if (st !== "running" && st !== "parked") {
          fail("E_TASK_STATE", `${what}: only live tasks may trap`);
        }
        states.set(ev.task, "trapped");
        for (const [id, other] of states.entries()) {
          if (id !== ev.task && !terminal(other)) states.set(id, "cancelled");
        }
        trapped = true;
        failureSelector = ev.task;
        break;
      }
      case "cancel": {
        if (ev.scope !== payload.scope) fail("E_TASK_SCOPE", `${what}: scope mismatch`);
        for (const [id, st] of states.entries()) {
          if (!terminal(st)) states.set(id, "cancelled");
        }
        cancelOccurred = true;
        break;
      }
      case "scope_exit": {
        if (ev.scope !== payload.scope) fail("E_TASK_SCOPE", `${what}: scope mismatch`);
        if (i !== events.length - 1) fail("E_TASK_STATE", `${what}: scope_exit must be the final event`);
        for (const st of states.values()) {
          if (!terminal(st)) fail("E_TASK_STATE", `${what}: task still live at scope exit`);
        }
        scopeExited = true;
        finalSeen = true;
        break;
      }
    }
  }
  if (!scopeExited || !finalSeen) fail("E_TASK_STATE", "trace must end with scope_exit");

  const outcome = trapped ? "trapped" : cancelOccurred ? "cancelled" : "ok";
  const taskStates = {};
  const cancelled = [];
  for (const id of [...states.keys()].sort((a, b) => a - b)) {
    const st = states.get(id);
    taskStates[String(id)] = st;
    if (st === "cancelled") cancelled.push(id);
  }

  const result = {
    outcome,
    live_tasks: 0,
    deliveries,
    task_states: taskStates,
    cancelled,
    failure_selector: failureSelector,
  };
  process.stdout.write(canon(result));
}

main();
