// Live DAP debugger drawer for apps/slime_editor.
// Talks only to the loopback /debug/* endpoints; never uses innerHTML or raw paths.

const ACTIONS = [
  ["continue", "Continue"],
  ["next", "Next"],
  ["stepIn", "Step In"],
  ["stepOut", "Step Out"],
  ["stepBack", "Step Back"],
  ["reverseContinue", "Reverse"],
];

function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (key === "className") node.className = value;
    else if (key === "textContent") node.textContent = value;
    else if (key === "disabled") node.disabled = !!value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (value !== undefined && value !== null) node.setAttribute(key, String(value));
  }
  for (const child of children) {
    if (child !== undefined && child !== null) node.append(child);
  }
  return node;
}

export function summarizeSnapshot(snap) {
  if (!snap || !snap.active) return {active: false, status: "Not debugging", pausedLine: null};
  const top = snap.frames?.[0];
  const loc = top ? `${top.source?.path ?? ""}:${top.line}` : "";
  const trap = snap.exception?.exceptionId && snap.exception.exceptionId !== "none"
    ? ` · ${snap.exception.exceptionId}` +
      (snap.exception.details?.beforeWriteTarget
        ? ` (before ${snap.exception.details.beforeWriteTarget}=${snap.exception.details.beforeWriteValue})`
        : "")
    : "";
  return {
    active: true,
    pausedLine: top?.line > 0 ? top.line : null,
    status: `${snap.reason ?? "stopped"} · task-${snap.threadId ?? 0} · gen ${snap.generation ?? 0}${loc ? " · " + loc : ""}${trap}`,
    taskCount: snap.tasks?.tasks?.length ?? 0,
    cycleCount: snap.tasks?.cycles?.length ?? 0,
    liveAllocs: Math.max(0, (snap.heap?.alloc_count ?? 0) - (snap.heap?.free_count ?? 0)),
    visTotal: snap.visibility?.total ?? 0,
    visRecoverable: snap.visibility?.recoverable ?? 0,
  };
}

export function initDebugger({request, getFile, getCursorLine, jump, setDebugGutter, notice}) {
  const panel = document.getElementById("debug");
  const toggle = document.getElementById("dbg-toggle");
  if (!panel || !toggle) return {syncControls() {}};

  let snap = null;
  let busy = false;
  let breakpoints = new Map(); // fileId -> Set<line>
  let expanded = new Map(); // variablesReference -> Array<DapVar>
  let evalResult = "";
  let swapResult = "";
  let selectedFrameId = null;

  function linesFor(fileId) {
    if (!breakpoints.has(fileId)) breakpoints.set(fileId, new Set());
    return breakpoints.get(fileId);
  }

  function pushGutter() {
    const file = getFile();
    const bps = file ? linesFor(file.id) : new Set();
    const top = snap?.active ? snap.frames?.[0] : null;
    const dbgLine = top && file && snap.fileId === file.id && top.line > 0 ? top.line : null;
    setDebugGutter(bps, dbgLine);
  }

  async function run(op, fn) {
    if (busy) return;
    busy = true;
    render();
    try {
      await fn();
      notice();
    } catch (err) {
      notice(err instanceof Error ? err : Error(String(err)));
    } finally {
      busy = false;
      pushGutter();
      render();
    }
  }

  async function start() {
    const file = getFile();
    if (!file) return;
    panel.hidden = false;
    toggle.setAttribute("aria-expanded", "true");
    await run("start", async () => {
      expanded.clear();
      evalResult = "";
      swapResult = "";
      const lines = Array.from(linesFor(file.id)).sort((a, b) => a - b);
      snap = await request("debug/start", {id: file.id, lines});
      selectedFrameId = snap.frames?.[0]?.id ?? null;
      if (snap.frames?.[0]?.line > 0) jump({line: snap.frames[0].line - 1, character: Math.max(0, (snap.frames[0].column ?? 1) - 1)});
    });
  }

  async function step(action) {
    await run(action, async () => {
      expanded.clear();
      snap = await request("debug/step", {action});
      selectedFrameId = snap.frames?.[0]?.id ?? null;
      if (snap.frames?.[0]?.line > 0) jump({line: snap.frames[0].line - 1, character: Math.max(0, (snap.frames[0].column ?? 1) - 1)});
    });
  }

  async function toggleBreakpoint() {
    const file = getFile();
    if (!file) return;
    const line = getCursorLine();
    if (!line || line < 1) return;
    const set = linesFor(file.id);
    if (set.has(line)) set.delete(line);
    else set.add(line);
    const lines = Array.from(set).sort((a, b) => a - b);
    await run("bp", async () => {
      if (snap?.active && snap.fileId === file.id) {
        const res = await request("debug/breakpoints", {id: file.id, lines});
        snap.breakpoints = res.breakpoints;
      }
    });
  }

  async function stop() {
    await run("stop", async () => {
      await request("debug/stop", {});
      snap = null;
      selectedFrameId = null;
      expanded.clear();
    });
  }

  async function hotSwap() {
    const file = getFile();
    if (!file || !snap?.active) return;
    await run("hot-swap", async () => {
      const res = await request("debug/hot-swap", {text: file.text});
      swapResult = res.swap?.status === "committed"
        ? `Hot swap gen ${res.swap.to_gen} (${(res.swap.changed_funcs ?? []).length} changed)`
        : `Rolled back: ${res.swap?.reason ?? "rejected"}`;
      if (res.snapshot) {
        snap = res.snapshot;
        expanded.clear();
        selectedFrameId = snap.frames?.[0]?.id ?? null;
      }
    });
  }

  async function selectFrame(frame) {
    if (!snap?.active) return;
    await run("frame", async () => {
      selectedFrameId = frame.id;
      const res = await request("debug/frame", {frameId: frame.id, threadId: snap.threadId});
      snap.scopes = res.scopes;
      snap.variables = res.variables;
      expanded.clear();
      if (frame.line > 0) jump({line: frame.line - 1, character: Math.max(0, (frame.column ?? 1) - 1)});
    });
  }

  async function expandVar(vref) {
    if (expanded.has(vref)) {
      expanded.delete(vref);
      render();
      return;
    }
    await run("vars", async () => {
      const res = await request("debug/variables", {variablesReference: vref, start: 0, count: 64});
      expanded.set(vref, res.variables ?? []);
    });
  }

  function renderVarList(vars, depth = 0) {
    const ul = el("ul", {className: "dbg-vars"});
    for (const v of vars) {
      const hasChildren = (v.variablesReference ?? 0) > 0;
      const li = el("li", {});
      if (hasChildren && depth < 4) {
        const open = expanded.has(v.variablesReference);
        li.append(el("button", {
          className: "dbg-expand",
          textContent: `${open ? "▾" : "▸"} ${v.name}: ${v.value}`,
          title: v.type ?? "",
          onclick: () => expandVar(v.variablesReference),
        }));
        if (open) li.append(renderVarList(expanded.get(v.variablesReference), depth + 1));
      } else {
        li.append(
          el("b", {textContent: v.name}),
          el("span", {textContent: ` = ${v.value}`}),
          v.type ? el("small", {textContent: ` (${v.type})`}) : null,
        );
      }
      ul.append(li);
    }
    return ul;
  }

  function render() {
    const file = getFile();
    const sum = summarizeSnapshot(snap);
    const active = !!snap?.active;
    const bar = el("div", {className: "dbg-bar"},
      el("strong", {textContent: "Debugger"}),
      el("span", {className: "dbg-status", role: "status", textContent: sum.status}),
      el("button", {textContent: active ? "Restart" : "Start", disabled: busy || !file, onclick: start}),
      el("button", {textContent: "BP", title: "Toggle breakpoint on current line", disabled: busy || !file, onclick: toggleBreakpoint}),
      ...ACTIONS.map(([action, label]) =>
        el("button", {textContent: label, disabled: busy || !active, onclick: () => step(action)})),
      el("button", {textContent: "Hot Swap", disabled: busy || !active || !file, onclick: hotSwap}),
      el("button", {textContent: "Stop", disabled: busy || !active, onclick: stop}),
      el("button", {textContent: "Close", onclick: () => {
        panel.hidden = true;
        toggle.setAttribute("aria-expanded", "false");
      }}),
    );
    const nodes = [bar];
    if (swapResult) nodes.push(el("div", {className: "dbg-note", textContent: swapResult}));
    if (active) {
      const exprInput = el("input", {id: "dbg-expr", type: "text", placeholder: "Evaluate variable or safe fn(arg)", "aria-label": "Evaluate expression"});
      const evalForm = el("form", {className: "dbg-eval", onsubmit: async e => {
        e.preventDefault();
        const expression = exprInput.value.trim();
        if (!expression) return;
        await run("eval", async () => {
          const res = await request("debug/eval", {expression, frameId: selectedFrameId ?? undefined});
          evalResult = `${expression} => ${res.result}${res.type ? " : " + res.type : ""}`;
        });
      }},
        exprInput,
        el("button", {type: "submit", textContent: "Eval", disabled: busy}),
        evalResult ? el("span", {className: "dbg-eval-out", textContent: evalResult}) : null,
      );
      nodes.push(evalForm);
      const framesEl = el("div", {className: "dbg-col"},
        el("h3", {textContent: "Call stack"}),
        ...(snap.frames?.length
          ? snap.frames.map(f => el("button", {
            className: f.id === selectedFrameId ? "dbg-frame current" : "dbg-frame",
            textContent: `${f.name} (${f.source?.path ?? ""}:${f.line})`,
            onclick: () => selectFrame(f),
          }))
          : [el("div", {className: "dbg-empty", textContent: "No active frames"})]),
      );
      const varGroups = ["Parameters", "Locals", "Globals", "Write History"].filter(n => (snap.variables?.[n] ?? []).length > 0);
      const varsEl = el("div", {className: "dbg-col"},
        el("h3", {textContent: "Values"}),
        ...(varGroups.length
          ? varGroups.flatMap(name => [el("h4", {textContent: name}), renderVarList(snap.variables[name])])
          : [el("div", {className: "dbg-empty", textContent: "No live values at this stop"})]),
      );
      const metaEl = el("div", {className: "dbg-col"},
        el("h3", {textContent: "Runtime"}),
        el("div", {textContent: `Tasks: ${sum.taskCount} (cycles: ${sum.cycleCount})`}),
        el("div", {textContent: `Heap live allocs: ${sum.liveAllocs} · tables: ${snap.heap?.tables?.length ?? 0}`}),
        el("div", {textContent: `Visibility: ${sum.visRecoverable}/${sum.visTotal} recoverable`}),
        ...(snap.device?.status ? [el("div", {textContent: `Device: ${snap.device.status}`})] : []),
        ...(snap.tasks?.tasks ?? []).slice(0, 8).map(t =>
          el("div", {className: "dbg-meta-row", textContent: `task-${t.task_id}: ${t.status} (${t.wait_kind})`})),
      );
      nodes.push(el("div", {className: "dbg-grid"}, framesEl, varsEl, metaEl));
    }
    panel.replaceChildren(...nodes);
  }

  toggle.addEventListener("click", () => {
    const show = panel.hidden;
    panel.hidden = !show;
    toggle.setAttribute("aria-expanded", String(show));
    if (show) render();
  });

  return {
    syncControls() {
      toggle.disabled = !getFile();
      pushGutter();
    },
    isOpen: () => !panel.hidden,
  };
}
