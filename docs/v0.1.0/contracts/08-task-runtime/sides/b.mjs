#!/usr/bin/env node
// Side B for contract 08: bounded reference state machine for the task runtime trace.
import fs from "node:fs";

const PARK_REASONS = new Set(["chan_recv", "chan_send", "lock", "timer"]);
const WAKE_REASONS = new Set(["chan_ready", "lock_ready", "timer"]);
const TERMINAL = new Set(["done", "trapped", "cancelled"]);
const EVENT_KEYS = {
  spawn: ["kind", "parent", "seq", "task"],
  admit: ["kind", "seq", "task"],
  park: ["kind", "reason", "seq", "task"],
  wake: ["kind", "reason", "seq", "task"],
  chan_send: ["chan", "kind", "seq", "task", "ticket", "value"],
  chan_recv: ["chan", "kind", "seq", "task", "ticket", "value"],
  chan_close: ["chan", "kind", "seq", "task"],
  complete: ["kind", "result", "seq", "task"],
  trap: ["kind", "message", "seq", "task"],
  cancel: ["kind", "scope", "seq"],
  scope_exit: ["kind", "scope", "seq"],
};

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
  if (obj.contract !== "slime.tasks") fail("E_CONTRACT_ID", `unexpected contract ${obj.contract}`);
  if (obj.version !== 1) fail("E_CONTRACT_VERSION", `unsupported version ${obj.version}; expected 1`);
  if (obj.encoding !== "json") fail("E_CONTRACT_ENCODING", `unexpected encoding ${obj.encoding}`);
  return obj;
}

function main() {
  const wire = parseWire(fs.readFileSync(0));
  const payload = wire.payload;
  checkKeys(payload, ["events", "max_children", "scope"], "E_TASK_STRUCTURE", "payload");
  const scope = payload.scope;
  const maxChildren = payload.max_children;
  if (!isInt(scope) || scope < 1) fail("E_TASK_STRUCTURE", "scope must be a positive integer");
  if (!isInt(maxChildren) || maxChildren < 1) fail("E_TASK_STRUCTURE", "max_children must be a positive integer");
  if (!Array.isArray(payload.events) || payload.events.length === 0) fail("E_TASK_STRUCTURE", "events required");

  const tasks = new Map(); // id -> {state, parent}
  const channels = new Map(); // id -> {queue: [], nextSend: 1, closed: false}
  const trapped = [];
  const cancelled = new Set();
  let outcome = "ok";
  let deliveries = 0;
  let sawExit = false;
  let exited = false;

  const activeCount = () => [...tasks.values()].filter((t) => t.state === "running" || t.state === "parked").length;
  const taskState = (id, what) => {
    const task = tasks.get(id);
    if (!task) fail("E_TASK_UNKNOWN", `${what}: unknown task ${id}`);
    return task;
  };

  for (const [idx, event] of payload.events.entries()) {
    const what = `events[${idx}]`;
    if (!isObj(event) || typeof event.kind !== "string") fail("E_TASK_STRUCTURE", `${what}: malformed event`);
    if (exited) fail("E_TASK_STATE", `${what}: event after scope_exit`);
    const kind = event.kind;
    if (!OBJECT_KEYS_HAS(kind)) fail("E_TASK_STRUCTURE", `${what}: unknown event kind ${kind}`);
    checkKeys(event, EVENT_KEYS[kind], "E_TASK_STRUCTURE", what);
    if (event.seq !== idx + 1) fail("E_TASK_SEQUENCE", `${what}: seq must equal ${idx + 1}`);

    if (kind === "spawn") {
      const id = event.task;
      if (!isInt(id) || id < 1) fail("E_TASK_STRUCTURE", `${what}: task id must be positive`);
      if (tasks.has(id)) fail("E_TASK_STATE", `${what}: duplicate task ${id}`);
      const parent = event.parent;
      if (parent !== null) {
        if (!isInt(parent) || parent < 1) fail("E_TASK_STRUCTURE", `${what}: bad parent id`);
        const p = taskState(parent, what);
        if (TERMINAL.has(p.state)) fail("E_TASK_STATE", `${what}: parent ${parent} is finished`);
      }
      tasks.set(id, {state: "ready", parent});
    } else if (kind === "admit") {
      const id = event.task;
      if (!isInt(id) || id < 1) fail("E_TASK_STRUCTURE", `${what}: task id must be positive`);
      const t = taskState(id, what);
      if (t.state !== "ready") fail("E_TASK_STATE", `${what}: admit requires ready, task ${id} is ${t.state}`);
      if (activeCount() >= maxChildren) fail("E_TASK_CAPACITY", `${what}: no admission slot (max ${maxChildren})`);
      t.state = "running";
    } else if (kind === "park") {
      const id = event.task;
      if (!isInt(id) || id < 1) fail("E_TASK_STRUCTURE", `${what}: task id must be positive`);
      if (!PARK_REASONS.has(event.reason)) fail("E_TASK_STRUCTURE", `${what}: bad park reason`);
      const t = taskState(id, what);
      if (t.state !== "running") fail("E_TASK_STATE", `${what}: park requires running, task ${id} is ${t.state}`);
      t.state = "parked";
    } else if (kind === "wake") {
      const id = event.task;
      if (!isInt(id) || id < 1) fail("E_TASK_STRUCTURE", `${what}: task id must be positive`);
      if (!WAKE_REASONS.has(event.reason)) fail("E_TASK_STRUCTURE", `${what}: bad wake reason`);
      const t = taskState(id, what);
      if (t.state !== "parked") fail("E_TASK_STATE", `${what}: wake requires parked, task ${id} is ${t.state}`);
      t.state = "running";
    } else if (kind === "chan_send" || kind === "chan_recv") {
      const id = event.task;
      const chan = event.chan;
      if (!isInt(id) || id < 1 || !isInt(chan) || chan < 1) fail("E_TASK_STRUCTURE", `${what}: task/chan must be positive`);
      if (!isInt(event.value) || !isInt(event.ticket) || event.ticket < 1) {
        fail("E_TASK_STRUCTURE", `${what}: value/ticket must be integers`);
      }
      const t = taskState(id, what);
      if (t.state !== "running") fail("E_TASK_STATE", `${what}: channel op requires running, task ${id} is ${t.state}`);
      let ch = channels.get(chan);
      if (!ch) {
        if (kind === "chan_recv") fail("E_TASK_CHANNEL", `${what}: receive on unknown channel ${chan}`);
        ch = {queue: [], nextSend: 1, closed: false};
        channels.set(chan, ch);
      }
      if (kind === "chan_send") {
        if (ch.closed) fail("E_TASK_CHANNEL", `${what}: send on closed channel ${chan}`);
        if (event.ticket !== ch.nextSend) fail("E_TASK_CHANNEL", `${what}: send ticket ${event.ticket} != ${ch.nextSend}`);
        ch.nextSend += 1;
        ch.queue.push({value: event.value, ticket: event.ticket});
      } else {
        if (ch.queue.length === 0) fail("E_TASK_CHANNEL", `${what}: receive with no pending send`);
        const head = ch.queue[0];
        if (head.ticket !== event.ticket || head.value !== event.value) {
          fail("E_TASK_CHANNEL", `${what}: receive does not match pending send`);
        }
        ch.queue.shift();
        deliveries += 1;
      }
    } else if (kind === "chan_close") {
      const id = event.task;
      const chan = event.chan;
      if (!isInt(id) || id < 1 || !isInt(chan) || chan < 1) fail("E_TASK_STRUCTURE", `${what}: task/chan must be positive`);
      const t = taskState(id, what);
      if (t.state !== "running") fail("E_TASK_STATE", `${what}: close requires running task`);
      const ch = channels.get(chan);
      if (!ch || ch.closed) fail("E_TASK_CHANNEL", `${what}: close on missing/closed channel ${chan}`);
      if (ch.queue.length > 0) fail("E_TASK_CHANNEL", `${what}: close with pending sends`);
      ch.closed = true;
    } else if (kind === "complete") {
      const id = event.task;
      if (!isInt(id) || id < 1 || !isInt(event.result)) fail("E_TASK_STRUCTURE", `${what}: bad task/result`);
      const t = taskState(id, what);
      if (t.state !== "running") fail("E_TASK_STATE", `${what}: complete requires running, task ${id} is ${t.state}`);
      t.state = "done";
    } else if (kind === "trap") {
      const id = event.task;
      if (!isInt(id) || id < 1 || typeof event.message !== "string") {
        fail("E_TASK_STRUCTURE", `${what}: bad task/message`);
      }
      const t = taskState(id, what);
      if (t.state !== "running" && t.state !== "parked") {
        fail("E_TASK_STATE", `${what}: trap requires a live task, task ${id} is ${t.state}`);
      }
      t.state = "trapped";
      trapped.push(id);
      for (const [otherId, other] of tasks) {
        if (otherId === id || TERMINAL.has(other.state)) continue;
        other.state = "cancelled";
        cancelled.add(otherId);
      }
      outcome = "trapped";
    } else if (kind === "cancel") {
      if (!isInt(event.scope) || event.scope !== scope) fail("E_TASK_SCOPE", `${what}: wrong scope`);
      for (const [id, t] of tasks) {
        if (TERMINAL.has(t.state)) continue;
        t.state = "cancelled";
        cancelled.add(id);
      }
      if (outcome === "ok") outcome = "cancelled";
    } else if (kind === "scope_exit") {
      if (!isInt(event.scope) || event.scope !== scope) fail("E_TASK_SCOPE", `${what}: wrong scope`);
      const live = [...tasks.values()].filter((t) => !TERMINAL.has(t.state)).length;
      if (live > 0) fail("E_TASK_STATE", `${what}: scope exited with ${live} live tasks`);
      sawExit = true;
      exited = true;
    }
  }
  if (!sawExit) fail("E_TASK_STATE", "trace must end with scope_exit");
  const liveTasks = [...tasks.values()].filter((t) => !TERMINAL.has(t.state)).length;
  if (liveTasks !== 0) fail("E_TASK_STATE", "live tasks remain after scope_exit");
  const taskStates = {};
  for (const id of [...tasks.keys()].sort((a, b) => a - b)) {
    taskStates[String(id)] = tasks.get(id).state;
  }
  fs.writeSync(1, canon({
    outcome,
    live_tasks: liveTasks,
    deliveries,
    task_states: taskStates,
    cancelled: [...cancelled].sort((a, b) => a - b),
    failure_selector: trapped.length ? Math.min(...trapped) : null,
  }));
}

function OBJECT_KEYS_HAS(kind) {
  return Object.prototype.hasOwnProperty.call(EVENT_KEYS, kind);
}

try {
  main();
} catch (exc) {
  if (exc && exc.code) fail(exc.code, exc.message);
  throw exc;
}
