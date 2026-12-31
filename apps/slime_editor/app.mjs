import {loadHighlight} from "./highlight.mjs";
import {initDebugger} from "./debug.mjs";

const byId = id => document.getElementById(id);
const input = byId("source");
const narrow = matchMedia("(max-width:760px)");
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8",{fatal:true,ignoreBOM:true});
const typingDelayMs = 48;
const history = {undo:[],redo:[]};
const measurements = {highlightMs:[], checkMs:[], saveToResultMs:[], editToResultMs:[], reservedPages:0, scratchBytes:0};
let compiler, project, file, pending, timer, generation = 0, checking = false;
let currentLine = 0, flagged = new Set(), debugBps = new Set(), debugLine = null, debuggerUi;

async function request(op,data = {}) {
  const response = await fetch("/" + op, {
    method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(data),
  });
  const result = await response.json();
  if (!response.ok) throw Error(result.error);
  return result;
}

function notice(error) {
  byId("notice").hidden = !error;
  byId("notice").textContent = error?.message ?? "";
}

function icon(name) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns,"svg");
  const use = document.createElementNS(ns,"use");
  use.setAttribute("href","#" + name);
  svg.setAttribute("aria-hidden","true");
  svg.append(use);
  return svg;
}

function row(label,graphic,handler) {
  const button = document.createElement("button");
  const text = document.createElement("span");
  text.textContent = label;
  button.title = label;
  button.append(icon(graphic),text);
  button.onclick = handler;
  return button;
}

function sidebar(show) {
  byId("project").hidden = !show;
  byId("toggle").setAttribute("aria-expanded",show);
}
byId("toggle").onclick = () => sidebar(byId("project").hidden);
narrow.onchange = () => sidebar(!narrow.matches);
sidebar(!narrow.matches);
function closeSidebar(event) {
  if (narrow.matches && !event.target.closest("#project,#toggle")) sidebar(false);
}
document.addEventListener("pointerdown",closeSidebar);
document.addEventListener("focusin",closeSidebar);

function dirty() {
  return file && file.saved !== file.text;
}

function controls() {
  const busy = !file || !!pending;
  const changed = dirty();
  byId("undo").disabled = busy || !history.undo.length;
  byId("redo").disabled = busy || !history.redo.length;
  byId("save").disabled = busy || !changed;
  byId("reopen").disabled = busy;
  byId("check").disabled = busy || checking;
  byId("check").setAttribute("aria-busy",checking);
  debuggerUi?.syncControls();
  input.readOnly = !file || pending === "Opening…";
  byId("state").textContent = pending || (changed ? "Unsaved" : "Saved");
  byId("state").toggleAttribute("data-changed",!!changed);
  if (file) document.title = (changed ? "• " : "") + project.paths[file.id] + " · " + project.name + " · Slime";
}

function sync() {
  byId("paint").scrollTop = byId("numbers").scrollTop = input.scrollTop;
  byId("paint").scrollLeft = input.scrollLeft;
}

function gutter() {
  const count = file.text.split("\n").length;
  const numbers = byId("numbers");
  const parts = [];
  for (let line = 1; line <= count; line++) {
    const cls = line === debugLine ? "dbg" : debugBps.has(line) ? "bp" : flagged.has(line) ? "flag" : line === currentLine ? "here" : "";
    if (cls) parts.push('<span class="' + cls + '">' + line + '</span>');
    else parts.push(line);
  }
  numbers.innerHTML = parts.join("\n");
  numbers.scrollTop = input.scrollTop;
}

function cursor(force = false) {
  if (!file) return;
  const pos = input.selectionDirection === "backward" ? input.selectionStart : input.selectionEnd;
  const before = file.text.slice(0,pos);
  const line = before.split("\n").length;
  const col = pos - before.lastIndexOf("\n");
  byId("where").textContent = "Ln " + line + " · Col " + col;
  if (force || currentLine !== line) {
    currentLine = line;
    gutter();
  }
}

function highlight() {
  const t = performance.now();
  const bytes = encoder.encode(file.text);
  const tags = new Uint32Array(bytes.length);
  const fragment = document.createDocumentFragment();
  if (bytes.length > project.limit) {
    fragment.append(file.text);
  } else {
    const written = compiler.highlight(file.text,tags);
    if (written !== bytes.length) throw Error("The editor could not highlight this file.");
    let start = 0;
    while (start < written) {
      const kind = tags[start];
      let end = start + 1;
      while (end < written && tags[end] === kind) end++;
      const text = decoder.decode(bytes.subarray(start,end));
      if (kind === 0) fragment.append(text);
      else {
        const span = document.createElement("span");
        span.className = "c" + kind;
        span.textContent = text;
        fragment.append(span);
      }
      start = end;
    }
  }
  if (file.text.endsWith("\n")) fragment.append("\u200b");
  byId("paint").replaceChildren(fragment);
  byId("bytes").textContent = bytes.length.toLocaleString() + " B";
  cursor(true);
  sync();
  measurements.highlightMs.push(performance.now()-t);
  measurements.scratchBytes = Math.max(measurements.scratchBytes,8 * bytes.length + 8);
  measurements.reservedPages = compiler.memory.buffer.byteLength / 65536;
}

function jump({line,character = 0},end) {
  if (narrow.matches) sidebar(false);
  const lines = file.text.split("\n");
  const offset = p => lines.slice(0,p.line).reduce((n,s) => n + s.length + 1,0) + p.character;
  const start = offset({line,character});
  input.focus({preventScroll:true});
  input.setSelectionRange(start,end ? offset(end) : start);
  input.scrollTop = (line + 1) * parseFloat(getComputedStyle(input).lineHeight) - input.clientHeight/2;
  const width = parseFloat(getComputedStyle(input).fontSize) * .602;
  input.scrollLeft = Math.max(0, character*width - input.clientWidth/2);
  cursor();
  sync();
}

function results(report) {
  byId("symbols").replaceChildren(...report.symbols.map(s =>
    row(s.name, s.kind === 23 ? "cube" : "code",() => jump(s))));
  byId("elapsed").textContent = "Slime LSP · " + report.milliseconds + " ms";
  const rows = report.diagnostics.map(d => {
    const {line,character} = d.range.start;
    flagged.add(line+1);
    const b = document.createElement("b");
    b.textContent = d.code ?? (d.severity === 1 ? "Error" : "Warning");
    const location = document.createElement("small");
    location.textContent = (line+1) + ":" + (character+1);
    const button = document.createElement("button");
    button.append(b,d.message,location);
    button.onclick = () => jump(d.range.start,d.range.end);
    return button;
  });
  if (!rows.length) {
    const message = document.createElement("div");
    message.className = "message";
    message.append(icon("pass"),"No issues in this file");
    rows.push(message);
  }
  byId("results").replaceChildren(...rows);
  gutter();
}

function beginCheck() {
  clearTimeout(timer);
  const ticket = ++generation;
  flagged.clear();
  byId("symbols").replaceChildren();
  byId("elapsed").textContent = "";
  const status = document.createElement("div");
  status.className = "message";
  status.textContent = "Checking this file…";
  byId("results").replaceChildren(status);
  checking = true;
  controls();
  return {ticket,status};
}

function check(delay = 0) {
  const started = performance.now();
  const {ticket,status} = beginCheck();
  const {id,text} = file;
  timer = setTimeout(async () => {
    const t = performance.now();
    try {
      const report = await request("check",{id,text});
      if (ticket !== generation) return;
      results(report);
      measurements.checkMs.push(performance.now()-t);
      if (delay) measurements.editToResultMs.push(performance.now()-started);
    } catch (err) {
      if (ticket === generation) status.textContent = "Check failed. " + err.message;
    } finally {
      if (ticket === generation) {
        checking = false;
        controls();
      }
    }
  },delay);
}

// Keep reversible edits bounded even in a long-running session.
function change() {
  const text = input.value;
  const old = file.text;
  if (old === text) return;
  let at = 0, tail = 0;
  const shared = Math.min(text.length,old.length);
  while (at < shared && old[at] === text[at]) at++;
  while (at + tail < shared && old.at(-1-tail) === text.at(-1-tail)) tail++;
  history.undo.push({at,before:old.slice(at,old.length-tail),after:text.slice(at,text.length-tail)});
  if (history.undo.length > 200) history.undo.shift();
  history.redo.length = 0;
  file.text = text;
  check(typingDelayMs);
  highlight();
}

function restore(direction) {
  if (pending || !history[direction].length) return;
  const undo = direction === "undo";
  const edit = history[direction].pop();
  history[undo ? "redo" : "undo"].push(edit);
  const {at,before,after} = edit;
  input.focus({preventScroll:true});
  input.setRangeText(undo ? before : after, at, at + (undo ? after : before).length,"end");
  file.text = input.value;
  check(0);
  highlight();
}

function discard() {
  const dialog = document.querySelector("dialog");
  dialog.returnValue = "";
  dialog.showModal();
  return new Promise(resolve => {
    dialog.onclose = () => resolve(dialog.returnValue === "discard");
  });
}

async function openFile(id) {
  if (pending || (dirty() && !await discard())) return;
  pending = "Opening…";
  controls();
  try {
    const loaded = await request("open",{id});
    file = {id,...loaded,saved:loaded.text};
    input.value = loaded.text;
    input.disabled = false;
    input.setSelectionRange(0,0);
    input.scrollTop = input.scrollLeft = 0;
    history.undo.length = history.redo.length = 0;
    byId("path").textContent = byId("path").title = project.paths[id];
    byId("encoding").textContent = "UTF-8 · " + (file.crlf ? "CRLF" : "LF");
    Array.from(byId("files").children).forEach((el,i) => el.setAttribute("aria-current", i === id));
    if (narrow.matches) sidebar(false);
    notice();
    highlight();
    check();
    measurements.readyMs ??= performance.now();
  } catch (err) {
    notice(err);
  } finally {
    pending = null;
    controls();
  }
}

async function save() {
  if (pending || !dirty()) return;
  const started = performance.now();
  pending = "Saving…";
  const {ticket,status} = beginCheck();
  const {id,version,text} = file;
  try {
    const saved = await request("save",{id,version,text,check:true});
    file.version = saved.version;
    file.saved = text;
    notice();
    if (ticket !== generation) return;
    if (saved.report) {
      results(saved.report);
      measurements.saveToResultMs.push(performance.now()-started);
    } else {
      status.textContent = "Saved. Check failed. " + saved.checkError;
    }
  } catch (err) {
    notice(err);
    if (ticket === generation) check();
  } finally {
    if (ticket === generation) checking = false;
    pending = null;
    controls();
  }
}

byId("save").onclick = save;
byId("undo").onclick = () => restore("undo");
byId("redo").onclick = () => restore("redo");
byId("reopen").onclick = () => openFile(file.id);
byId("check").onclick = () => check();
debuggerUi = initDebugger({
  request,
  getFile: () => file,
  getCursorLine: () => currentLine,
  jump,
  setDebugGutter: (bps, line) => {
    debugBps = bps;
    debugLine = line;
    if (file) gutter();
  },
  notice,
});
input.addEventListener("input",change);
input.addEventListener("scroll",sync);
input.addEventListener("selectionchange",() => cursor());
input.addEventListener("beforeinput",event => {
  if (event.inputType === "historyUndo" || event.inputType === "historyRedo") {
    event.preventDefault();
    restore(event.inputType === "historyUndo" ? "undo" : "redo");
  }
});
document.addEventListener("keydown",event => {
  if (document.querySelector("dialog").open) return;
  if (event.key === "Escape" && narrow.matches && !byId("project").hidden) {
    sidebar(false);
    byId("toggle").focus();
  }
  if (!event.metaKey && !event.ctrlKey) return;
  const key = event.key.toLowerCase();
  const action = {s:"save",enter:"check",z:event.shiftKey ? "redo" : "undo",y:"redo"}[key];
  if (action) {
    event.preventDefault();
    byId(action).click();
  }
});
window.addEventListener("beforeunload",event => {
  if (dirty()) {
    event.preventDefault();
    event.returnValue = true;
  }
});

try {
  [project,compiler] = await Promise.all([
    request("project"),
    fetch("/highlight.wasm").then(r => r.arrayBuffer()).then(bytes => loadHighlight(new Uint8Array(bytes))),
  ]);
  byId("name").textContent = byId("name").title = project.name;
  byId("files").replaceChildren(...project.paths.map((p,i) => row(p,"file",() => openFile(i))));
  window.slimeEditorReport = () => structuredClone(measurements);
  if (project.paths.length) await openFile(project.first);
  else {
    byId("path").textContent = "No Slime files in this project";
    const message = document.createElement("span");
    message.textContent = "Add a .slime file and restart the editor.";
    byId("results").replaceChildren(message);
  }
} catch (error) {
  byId("path").textContent = "Editor unavailable";
  notice(error);
}
