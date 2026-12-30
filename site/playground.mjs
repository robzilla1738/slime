import { loadSlimeEngine } from "./engine.mjs";
import { EXAMPLES } from "./examples.mjs";
import { mountDemoCanvas } from "./demo_runners.mjs";
import { buildZip } from "./zip.mjs";

const $ = (id) => document.getElementById(id);
const codeInput = $("code-input");
const codeHighlight = $("code-highlight");
const gutter = $("gutter");
const exampleSelect = $("example-select");
const editionSelect = $("edition-select");
const entrySelect = $("entry-select");
const statusPill = $("status-pill");
const cursorPos = $("cursor-pos");
const engineSizeEl = $("engine-size");
const diagCountEl = $("diag-count");
const exclToggleBtn = $("btn-excl-toggle");
const toastEl = $("toast");

const tabs = [...document.querySelectorAll(".tab")];
const panels = {
  rewind: $("panel-rewind"),
  output: $("panel-output"),
  diagnostics: $("panel-diagnostics"),
  mir: $("panel-mir"),
  shaders: $("panel-shaders"),
  tests: $("panel-tests"),
  ledger: $("panel-ledger"),
  demos: $("panel-demos"),
};

let engine = null;
let demoManifest = null;
let catalogEntries = [...EXAMPLES];
let catalogFiles = new Map();
let activeTab = "rewind";
let activeShaderLang = "wgsl";
let activeEdition = "0.5";
let activeDemoId = "physics";
let activeLedgerId = "order_policy";
let currentExample = EXAMPLES[0];
let isBrokenMode = false;
let checkTimer = 0;
let lastDiags = [];
let lastRun = null;
let lastTrace = null;
let lastProve = null;
let rewindStep = 0;
let lastMir = null;
let lastShaders = null;
let lastTests = null;
let unmountDemo = null;
let gpuPreviewCleanup = null;
let audioCtx = null;
let toastTimer = 0;

function showToast(msg) {
  toastEl.textContent = msg;
  toastEl.classList.add("is-open");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toastEl.classList.remove("is-open"), 1800);
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function fmtBytes(n) {
  if (n < 1000) return `${n} B`;
  if (n < 1_000_000) return `${(n / 1000).toFixed(1)} KB`;
  return `${(n / 1_000_000).toFixed(2)} MB`;
}

// Theme toggle
function syncThemeIcon() {
  const isLight = document.documentElement.dataset.theme === "light";
  $("theme-icon").innerHTML = isLight
    ? '<circle cx="8" cy="8" r="3"/><path d="M8 1.5v1.6M8 12.9v1.6M1.5 8h1.6M12.9 8h1.6M3.4 3.4l1.1 1.1M11.5 11.5l1.1 1.1M12.6 3.4l-1.1 1.1M4.5 11.5l-1.1 1.1"/>'
    : '<path d="M13.5 9.8A5.8 5.8 0 016.2 2.5a5.8 5.8 0 107.3 7.3z"/>';
}
$("btn-theme").addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
  document.documentElement.dataset.theme = next;
  try { localStorage.setItem("slime-theme", next); } catch {}
  syncThemeIcon();
  if (lastRun?.value_json) drawOutputViz();
});
syncThemeIcon();

// URL hash encoding (deflate-raw when supported, base64url fallback)
function toBase64Url(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

function fromBase64Url(str) {
  const padded = str.replaceAll("-", "+").replaceAll("_", "/").padEnd(Math.ceil(str.length / 4) * 4, "=");
  const bin = atob(padded);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

async function encodeSnippet(text) {
  const raw = new TextEncoder().encode(text);
  if ("CompressionStream" in window) {
    const stream = new Blob([raw]).stream().pipeThrough(new CompressionStream("deflate-raw"));
    const buf = new Uint8Array(await new Response(stream).arrayBuffer());
    return "z." + toBase64Url(buf);
  }
  return "u." + toBase64Url(raw);
}

const MAX_SHARED_SNIPPET_BYTES = 1_000_000;

async function decodeSnippet(hashValue) {
  if (hashValue.startsWith("z.") && "DecompressionStream" in window) {
    const bytes = fromBase64Url(hashValue.slice(2));
    const reader = new Blob([bytes])
      .stream()
      .pipeThrough(new DecompressionStream("deflate-raw"))
      .getReader();
    const chunks = [];
    let total = 0;
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > MAX_SHARED_SNIPPET_BYTES) {
        await reader.cancel();
        throw new Error("Shared snippet exceeds 1 MB limit");
      }
      chunks.push(value);
    }
    const merged = new Uint8Array(total);
    let offset = 0;
    for (const c of chunks) {
      merged.set(c, offset);
      offset += c.byteLength;
    }
    return new TextDecoder().decode(merged);
  }
  if (hashValue.startsWith("u.")) {
    const bytes = fromBase64Url(hashValue.slice(2));
    if (bytes.byteLength > MAX_SHARED_SNIPPET_BYTES) {
      throw new Error("Shared snippet exceeds 1 MB limit");
    }
    return new TextDecoder().decode(bytes);
  }
  return null;
}

async function updateShareHash() {
  try {
    const encoded = await encodeSnippet(codeInput.value);
    const url = new URL(location.href);
    url.hash = `code=${encoded}`;
    history.replaceState(null, "", url);
    return url.toString();
  } catch {
    return location.href;
  }
}

$("btn-share").addEventListener("click", async () => {
  const url = await updateShareHash();
  try {
    await navigator.clipboard.writeText(url);
    showToast("Share link copied");
  } catch {
    showToast("Share URL updated in address bar");
  }
});

async function fetchCatalogText(relPath) {
  if (catalogFiles.has(relPath)) return catalogFiles.get(relPath);
  const res = await fetch(relPath);
  if (!res.ok) return null;
  const text = await res.text();
  catalogFiles.set(relPath, text);
  return text;
}

function downloadBlob(bytes, filename, mime) {
  const blob = new Blob([bytes], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

async function exportCurrentProject() {
  if (!engine) return null;
  const ex = currentExample || { id: "slime_project", entry: "main.slime", edition: activeEdition };
  const rawName = (ex.id || "slime_project").replace(/[^a-zA-Z0-9_-]/g, "_");
  const entry = ex.entryFile || (ex.entry && ex.entry.endsWith(".slime") ? ex.entry : "main.slime");
  const inputFiles = {};
  for (const inp of ex.inputs || []) {
    const content = await fetchCatalogText(inp.file);
    if (content !== null) inputFiles[inp.path] = content;
  }
  for (const extra of ex.extra_files || []) {
    const content = await fetchCatalogText(extra.file);
    if (content !== null) inputFiles[extra.path] = content.replaceAll("{name}", rawName);
  }
  const source = codeInput.value;
  const res = engine.exportProject({
    name: rawName,
    version: "0.1.0",
    edition: activeEdition,
    entry,
    source,
    input_files: inputFiles,
  });
  if (!res.ok) {
    showToast(`Export failed: ${res.error || "invalid project"}`);
    return null;
  }
  const zipBytes = buildZip(res.files);
  downloadBlob(zipBytes, `${res.project_name}.zip`, "application/zip");
  showToast(`Exported ${res.project_name}.zip (locked)`);
  return { ...res, zipBytes };
}

$("btn-export")?.addEventListener("click", () => {
  exportCurrentProject();
});

// Editor gutter, syntax highlighting, & cursor tracking
const SLIME_KEYWORDS = new Set([
  "assert", "break", "capability", "comptime", "const", "continue", "else", "enum", "extern",
  "fn", "for", "forall", "if", "impl", "in", "let", "loop", "match", "mod", "mut",
  "pub", "return", "self", "struct", "take", "test", "trait", "type", "use",
  "uses", "view", "where", "while", "with",
]);
const SLIME_TYPES = new Set([
  "Self", "Option", "Result", "Vec", "Map", "Set", "Some", "None", "Ok", "Err", "String",
  "Owned", "StrSpan", "FmtError", "Shared",
  "bool", "char", "str", "i8", "i16", "i32", "i64", "i128", "isize",
  "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64",
  "vec2", "vec3", "vec4", "vec2i", "vec3i", "vec4i", "vec2u", "vec3u", "vec4u",
  "mat2", "mat3", "mat4", "table", "columns", "gpu_buf", "gpu_columns",
]);
const SLIME_BUILTINS = new Set(["print", "println", "fmt_into", "dbg"]);
const MULTI_OPS = [
  "..=", "<<=", ">>=", "..", "->", "=>", "==", "!=", "<=", ">=",
  "&&", "||", "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
];
const SINGLE_OPS = new Set(["+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|", "^", "~", "?"]);

function escapeHtml(text) {
  return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
}

function isIdentStart(ch) {
  return (ch >= "a" && ch <= "z") || (ch >= "A" && ch <= "Z") || ch === "_";
}

function isIdentChar(ch) {
  return isIdentStart(ch) || (ch >= "0" && ch <= "9");
}

function isDigit(ch) {
  return ch >= "0" && ch <= "9";
}

function highlightSlime(source) {
  const n = source.length;
  let i = 0;
  let out = "";
  const emit = (cls, start, end) => {
    out += `<span class="${cls}">${escapeHtml(source.slice(start, end))}</span>`;
  };

  while (i < n) {
    const ch = source[i];
    const next = source[i + 1];

    // Comments (line, doc, and nested block comments)
    if (ch === "/" && next === "/") {
      const start = i;
      i += 2;
      while (i < n && source[i] !== "\n") i++;
      emit("tok-comment", start, i);
      continue;
    }
    if (ch === "/" && next === "*") {
      const start = i;
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (source[i] === "/" && source[i + 1] === "*") { depth++; i += 2; }
        else if (source[i] === "*" && source[i + 1] === "/") { depth--; i += 2; }
        else i++;
      }
      emit("tok-comment", start, i);
      continue;
    }

    // Raw string literals r"..." / r#"..."#
    if (ch === "r" && (next === '"' || next === "#")) {
      let j = i + 1;
      let hashes = 0;
      while (j < n && source[j] === "#") { hashes++; j++; }
      if (source[j] === '"') {
        const start = i;
        const closer = '"' + "#".repeat(hashes);
        const end = source.indexOf(closer, j + 1);
        i = end === -1 ? n : end + closer.length;
        emit("tok-str", start, i);
        continue;
      }
    }

    // String literals
    if (ch === '"') {
      const start = i;
      i++;
      while (i < n && source[i] !== '"') {
        if (source[i] === "\\" && i + 1 < n) i += 2;
        else i++;
      }
      if (i < n) i++;
      emit("tok-str", start, i);
      continue;
    }

    // Character literals
    if (ch === "'") {
      let j = i + 1;
      if (j < n && source[j] === "\\") j += 2;
      else if (j < n && source[j] !== "\n") j++;
      if (j < n && source[j] === "'") {
        emit("tok-str", i, j + 1);
        i = j + 1;
        continue;
      }
    }

    // Attributes (@foo / @!budget)
    if (ch === "@") {
      let j = i + 1;
      if (source[j] === "!") j++;
      if (j < n && isIdentStart(source[j])) {
        while (j < n && isIdentChar(source[j])) j++;
        emit("tok-attr", i, j);
        i = j;
        continue;
      }
    }

    // Numbers (radix prefixes, decimal floats, suffixes; preserves .. / ..=)
    if (isDigit(ch)) {
      const start = i;
      if (ch === "0" && (next === "x" || next === "X" || next === "b" || next === "B" || next === "o" || next === "O")) {
        i += 2;
        while (i < n && (isIdentChar(source[i]))) i++;
      } else {
        while (i < n && (isDigit(source[i]) || source[i] === "_")) i++;
        if (source[i] === "." && isDigit(source[i + 1] || "")) {
          i++;
          while (i < n && (isDigit(source[i]) || source[i] === "_")) i++;
        }
        if ((source[i] === "e" || source[i] === "E") && (isDigit(source[i + 1] || "") || ((source[i + 1] === "+" || source[i + 1] === "-") && isDigit(source[i + 2] || "")))) {
          i++;
          if (source[i] === "+" || source[i] === "-") i++;
          while (i < n && (isDigit(source[i]) || source[i] === "_")) i++;
        }
        while (i < n && isIdentChar(source[i])) i++;
      }
      emit("tok-num", start, i);
      continue;
    }

    // Identifiers, keywords, booleans, and types
    if (isIdentStart(ch)) {
      const start = i;
      i++;
      while (i < n && isIdentChar(source[i])) i++;
      const word = source.slice(start, i);
      if (SLIME_KEYWORDS.has(word)) emit("tok-kw", start, i);
      else if (word === "true" || word === "false") emit("tok-num", start, i);
      else if (SLIME_BUILTINS.has(word)) {
        let j = i;
        while (source[j] === " ") j++;
        if (source[j] === "(") emit("tok-builtin", start, i);
        else out += escapeHtml(word);
      }
      else if (SLIME_TYPES.has(word) || (word[0] >= "A" && word[0] <= "Z" && /[a-z]/.test(word))) emit("tok-type", start, i);
      else out += escapeHtml(word);
      continue;
    }

    // Operators
    const multi = MULTI_OPS.find((op) => source.startsWith(op, i));
    if (multi) {
      emit("tok-op", i, i + multi.length);
      i += multi.length;
      continue;
    }
    if (SINGLE_OPS.has(ch)) {
      emit("tok-op", i, i + 1);
      i++;
      continue;
    }

    out += escapeHtml(ch);
    i++;
  }

  return source.endsWith("\n") ? `${out}\n` : out;
}

function syncEditorScroll() {
  gutter.scrollTop = codeInput.scrollTop;
  codeHighlight.scrollTop = codeInput.scrollTop;
  codeHighlight.scrollLeft = codeInput.scrollLeft;
}

function renderHighlight() {
  codeHighlight.innerHTML = highlightSlime(codeInput.value);
  syncEditorScroll();
}

function renderGutter() {
  const lineCount = Math.max(1, codeInput.value.split("\n").length);
  const errLines = new Set();
  const warnLines = new Set();
  for (const d of lastDiags) {
    const ln = d.primary_span?.start_line;
    if (!ln) continue;
    if (d.severity === "error") errLines.add(ln);
    else warnLines.add(ln);
  }
  const frag = document.createDocumentFragment();
  for (let i = 1; i <= lineCount; i++) {
    const span = el("span", "gutter-line", String(i));
    if (errLines.has(i)) span.classList.add("has-error");
    else if (warnLines.has(i)) span.classList.add("has-warning");
    frag.append(span);
  }
  gutter.replaceChildren(frag);
  syncEditorScroll();
}

function syncEditorView() {
  renderHighlight();
  renderGutter();
  updateCursorPos();
}

function updateCursorPos() {
  const before = codeInput.value.slice(0, codeInput.selectionStart || 0);
  const lines = before.split("\n");
  cursorPos.textContent = `Ln ${lines.length}, Col ${lines[lines.length - 1].length + 1}`;
}

function jumpToLineCol(line, col = 1) {
  const lines = codeInput.value.split("\n");
  let offset = 0;
  for (let i = 0; i < Math.min(line - 1, lines.length - 1); i++) {
    offset += lines[i].length + 1;
  }
  offset += Math.max(0, col - 1);
  codeInput.focus();
  codeInput.setSelectionRange(offset, offset);
  const lineHeight = 12.5 * 1.65;
  codeInput.scrollTop = Math.max(0, (line - 4) * lineHeight);
  syncEditorScroll();
  updateCursorPos();
}

codeInput.addEventListener("scroll", syncEditorScroll);
window.addEventListener("resize", syncEditorScroll);
codeInput.addEventListener("click", updateCursorPos);
codeInput.addEventListener("keyup", updateCursorPos);
codeInput.addEventListener("input", () => {
  syncEditorView();
  if (activeTab === "rewind" && lastProve?.verdict) {
    lastProve = { summary: "Source changed. Re-run Prove to check the edit." };
    renderRewindPanel();
  }
  clearTimeout(checkTimer);
  checkTimer = setTimeout(() => runCheck(), 160);
});
codeInput.addEventListener("keydown", (ev) => {
  if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
    ev.preventDefault();
    runAll();
  } else if ((ev.metaKey || ev.ctrlKey) && ev.shiftKey && ev.key.toLowerCase() === "f") {
    ev.preventDefault();
    runFormat();
  } else if (ev.key === "Tab") {
    ev.preventDefault();
    const s = codeInput.selectionStart;
    const e = codeInput.selectionEnd;
    codeInput.setRangeText("    ", s, e, "end");
    codeInput.dispatchEvent(new Event("input"));
  }
});

// Tabs
function selectTab(name) {
  activeTab = name;
  for (const t of tabs) {
    const active = t.dataset.tab === name;
    t.setAttribute("aria-selected", String(active));
    t.tabIndex = active ? 0 : -1;
  }
  for (const [key, panel] of Object.entries(panels)) {
    panel.hidden = key !== name;
  }
  if (name !== "demos" && unmountDemo) {
    unmountDemo();
    unmountDemo = null;
  }
  if (name !== "shaders" && gpuPreviewCleanup) {
    gpuPreviewCleanup();
    gpuPreviewCleanup = null;
  }
  if (!engine) return;
  if (name === "rewind") refreshRewind();
  if (name === "mir") refreshMir();
  if (name === "shaders") refreshShaders();
  if (name === "tests") refreshTests();
  if (name === "ledger") refreshLedger();
  if (name === "demos") renderDemosPanel();
}

for (let i = 0; i < tabs.length; i++) {
  const t = tabs[i];
  t.addEventListener("click", () => selectTab(t.dataset.tab));
  t.addEventListener("keydown", (ev) => {
    if (ev.key !== "ArrowRight" && ev.key !== "ArrowLeft") return;
    ev.preventDefault();
    const next = tabs[(i + (ev.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
    selectTab(next.dataset.tab);
    next.focus();
  });
}

// Examples & exclusivity toggle
function populateExampleSelect() {
  const prev = exampleSelect.value;
  exampleSelect.replaceChildren();
  for (const ex of catalogEntries) {
    const opt = el("option", "", ex.label);
    opt.value = ex.id;
    exampleSelect.append(opt);
  }
  if (prev && catalogEntries.some((e) => e.id === prev)) exampleSelect.value = prev;
}
populateExampleSelect();

function syncExclToggle() {
  if (currentExample?.brokenSource) {
    exclToggleBtn.hidden = false;
    exclToggleBtn.textContent = isBrokenMode
      ? currentExample.fixLabel || "Apply Fix"
      : currentExample.brokenLabel || "Break E0404";
  } else {
    exclToggleBtn.hidden = true;
  }
}

exclToggleBtn.addEventListener("click", () => {
  if (!currentExample?.brokenSource) return;
  isBrokenMode = !isBrokenMode;
  codeInput.value = isBrokenMode ? currentExample.brokenSource : currentExample.source;
  syncExclToggle();
  syncEditorView();
  if (engine) runAll();
});

function loadExample(id, preserveTab = false) {
  const found = catalogEntries.find((e) => e.id === id) || catalogEntries[0];
  currentExample = found;
  isBrokenMode = false;
  exampleSelect.value = found.id;
  activeEdition = found.edition || "0.5";
  if (editionSelect) editionSelect.value = activeEdition;
  codeInput.value = found.source;
  syncExclToggle();
  syncEditorView();
  if (engine) {
    lastTrace = null;
    lastProve = null;
    runCheck(found.entry);
    if (!preserveTab && found.defaultTab) selectTab(found.defaultTab);
    if (found.id === "slimerun_rewind" && !lastTrace) {
      refreshRewind(found.entry);
    }
    runProgram(found.entry);
    if (activeTab === "rewind" && found.id !== "slimerun_rewind" && !lastTrace) {
      refreshRewind(found.entry);
    }
    if (activeTab === "mir") refreshMir();
    if (activeTab === "shaders") refreshShaders();
    if (activeTab === "tests") refreshTests();
  }
}

exampleSelect.addEventListener("change", () => loadExample(exampleSelect.value));
if (editionSelect) {
  editionSelect.addEventListener("change", () => {
    activeEdition = editionSelect.value === "0.4" ? "0.4" : "0.5";
    lastTrace = null;
    lastProve = null;
    if (engine) runAll();
  });
}

// Compiler operations
function setStatus(cls, text) {
  statusPill.className = `status-pill ${cls}`;
  statusPill.textContent = text;
}

function populateEntrySelect(functions, preferred) {
  const prev = preferred || entrySelect.value;
  const callable = (functions || []).filter((f) => !f.gpu_stage && f.params === 0);
  entrySelect.replaceChildren();
  for (const f of callable) {
    const opt = el("option", "", `${f.name}()`);
    opt.value = f.name;
    entrySelect.append(opt);
  }
  if (callable.some((f) => f.name === prev)) entrySelect.value = prev;
  else if (callable.length > 0) entrySelect.value = callable[0].name;
}

function runCheck(preferredEntry) {
  if (!engine) return null;
  const t0 = performance.now();
  const res = engine.check(codeInput.value, { edition: activeEdition });
  const ms = (performance.now() - t0).toFixed(1);
  lastDiags = res.diagnostics || [];
  const errs = lastDiags.filter((d) => d.severity === "error").length;
  const warns = lastDiags.length - errs;
  diagCountEl.textContent = String(lastDiags.length);
  diagCountEl.className = errs > 0 ? "tab-count is-err" : "tab-count";

  if (res.ok) {
    populateEntrySelect(res.functions, preferredEntry);
    const label = warns > 0 ? `OK · ${warns} warn · ${ms} ms` : `OK · ${ms} ms`;
    setStatus(warns > 0 ? "status-warn" : "status-ok", label);
  } else {
    const firstCode = lastDiags.find((d) => d.code)?.code || "error";
    setStatus("status-err", `${errs} error${errs === 1 ? "" : "s"} · ${firstCode}`);
  }
  renderGutter();
  renderDiagnosticsPanel(res);
  return res;
}

// Rewind & Prove panel (.slimerun)
function refreshRewind(explicitEntry) {
  if (!engine) return;
  const entry = explicitEntry || entrySelect.value || "main";
  const target = currentExample?.rewindTarget || "";
  if (!lastTrace || lastTrace.entry !== entry) {
    const source = codeInput.value;
    const trace = engine.recordTrace(source, entry, 200_000, { target, edition: activeEdition });
    lastTrace = { source, entry, caps: trace.caps || [] };
  }
  lastProve = engine.proveEdit(codeInput.value, entry, lastTrace.caps, 200_000, {
    target,
    edition: activeEdition,
    originalSource: lastTrace.source,
    expectValue: entry === currentExample?.entry ? currentExample.rewindExpected : undefined,
  });
  rewindStep = Math.max(1, lastProve.events?.length || 1);
  renderRewindPanel();
}

function renderRewindPanel() {
  const panel = panels.rewind;
  if (!panel) return;
  panel.replaceChildren();
  const events = lastProve?.events || [];
  const verdict = lastProve?.verdict || "inconclusive";
  const verdictCls = verdict === "fixed_for_case" ? "status-ok" : verdict === "still_broken" ? "status-err" : "status-warn";

  const top = el("div", "card");
  const head = el("div", "card-head");
  head.append(
    el("h3", "card-title", ".slimerun Rewind & slime prove"),
    el("span", `status-pill ${verdictCls}`, verdict.toUpperCase())
  );
  top.append(head);
  top.append(el("p", "empty-state", lastProve?.summary || lastProve?.error || currentExample?.summary || "Record and scrub through VM write events."));

  const actions = el("div", "rewind-actions");
  if (currentExample?.fixedSource) {
    const fixBtn = el("button", "btn btn-primary btn-sm", "Apply 1-Line Fix");
    fixBtn.type = "button";
    fixBtn.addEventListener("click", () => {
      codeInput.value = currentExample.fixedSource;
      syncEditorView();
      runCheck(currentExample.entry);
      runProgram(currentExample.entry);
      refreshRewind(currentExample.entry);
      showToast("Applied fix and re-ran slime prove");
    });
    actions.append(fixBtn);
  }
  if (currentExample?.divergedSource) {
    const divBtn = el("button", "btn btn-sm", "Test Diverged Edit");
    divBtn.type = "button";
    divBtn.addEventListener("click", () => {
      codeInput.value = currentExample.divergedSource;
      syncEditorView();
      runCheck(currentExample.entry);
      refreshRewind(currentExample.entry);
      showToast("Unrecorded Clock.delta_secs() -> diverged");
    });
    actions.append(divBtn);
  }
  const proveBtn = el("button", "btn btn-sm", "Re-run Prove");
  proveBtn.type = "button";
  proveBtn.addEventListener("click", () => {
    runCheck();
    refreshRewind();
  });
  actions.append(proveBtn);
  if (currentExample?.id === "slimerun_rewind") {
    const resetBtn = el("button", "btn btn-sm", "Reset Bug");
    resetBtn.type = "button";
    resetBtn.addEventListener("click", () => {
      codeInput.value = currentExample.source;
      syncEditorView();
      lastTrace = null;
      runCheck(currentExample.entry);
      runProgram(currentExample.entry);
      refreshRewind(currentExample.entry);
    });
    actions.append(resetBtn);
  }
  top.append(actions);
  panel.append(top);

  const timeline = el("div", "card");
  timeline.append(el("h3", "card-title", "Timeline Scrubber"));
  if (events.length === 0) {
    timeline.append(el("p", "empty-state", "No write events recorded for this run."));
    panel.append(timeline);
    return;
  }
  const clamped = Math.min(Math.max(1, rewindStep), events.length);
  const cur = events[clamped - 1];
  const sliderRow = el("div", "rewind-slider-row");
  const slider = document.createElement("input");
  slider.type = "range";
  slider.min = "1";
  slider.max = String(events.length);
  slider.value = String(clamped);
  slider.className = "rewind-slider";
  slider.setAttribute("aria-label", "Rewind execution step");
  const readout = el(
    "span",
    "mono rewind-readout",
    `Step ${clamped}/${events.length}${cur.line ? ` · Ln ${cur.line}` : ""} · ${cur.target} = ${cur.new_value}`
  );
  slider.addEventListener("input", () => {
    rewindStep = Number(slider.value);
    const ev = events[rewindStep - 1];
    if (ev?.line) jumpToLineCol(ev.line, ev.col || 1);
    renderRewindPanel();
  });
  sliderRow.append(slider, readout);
  timeline.append(sliderRow);

  const tblWrap = el("div", "table-wrap");
  const tbl = el("table");
  const thead = el("thead");
  const hr = el("tr");
  hr.append(el("th", "", "Variable / Field"), el("th", "", "Value at Step"));
  thead.append(hr);
  const tb = el("tbody");
  for (const [k, v] of Object.entries(cur.state || {})) {
    const tr = el("tr");
    if (k === cur.target) tr.className = "rewind-changed";
    tr.append(el("td", "mono", k), el("td", "mono", v));
    tb.append(tr);
  }
  tbl.append(thead, tb);
  tblWrap.append(tbl);
  timeline.append(tblWrap);
  panel.append(timeline);

  const lw = lastProve?.last_write;
  if (!lw) return;
  const prov = el("div", "card");
  prov.append(el("h3", "card-title", "last-write Provenance"));
  const provDetail = el(
    "p",
    "mono empty-state",
    `${lw.func}() · ${lw.target}: ${lw.old_value ?? "<init>"} -> ${lw.new_value}${lw.line ? ` (Ln ${lw.line}, Col ${lw.col || 1})` : ""}`
  );
  prov.append(provDetail);
  if (lw.line) {
    const jumpBtn = el("button", "btn btn-sm", `Jump to Ln ${lw.line}`);
    jumpBtn.type = "button";
    jumpBtn.addEventListener("click", () => jumpToLineCol(lw.line, lw.col || 1));
    prov.append(jumpBtn);
  }
  panel.append(prov);
}

function runProgram(explicitEntry) {
  if (!engine) return;
  const entry = explicitEntry || entrySelect.value || "main";
  const t0 = performance.now();
  lastRun = engine.run(codeInput.value, entry, 2_000_000, { edition: activeEdition });
  lastRun.elapsedMs = (performance.now() - t0).toFixed(1);
  if (lastRun.diagnostics) {
    lastDiags = lastRun.diagnostics;
    diagCountEl.textContent = String(lastDiags.length);
    const hasErr = lastDiags.some((d) => d.severity === "error");
    diagCountEl.className = hasErr ? "tab-count is-err" : "tab-count";
    renderGutter();
    renderDiagnosticsPanel(lastRun);
  }
  renderOutputPanel();
}

function runAll() {
  const chk = runCheck();
  if (chk?.ok) {
    runProgram(entrySelect.value);
    if (activeTab === "rewind") refreshRewind();
    if (activeTab === "mir") refreshMir();
    if (activeTab === "shaders") refreshShaders();
    if (activeTab === "tests") refreshTests();
  } else {
    lastRun = chk;
    renderOutputPanel();
    selectTab("diagnostics");
  }
}

function runFormat() {
  if (!engine) return;
  const res = engine.format(codeInput.value);
  if (res.ok) {
    codeInput.value = res.formatted;
    syncEditorView();
    runCheck();
    if (activeTab === "rewind") refreshRewind();
    showToast("Formatted");
  } else {
    lastDiags = res.diagnostics || [];
    renderGutter();
    renderDiagnosticsPanel(res);
    selectTab("diagnostics");
  }
}

$("btn-run").addEventListener("click", () => {
  if (activeTab === "demos" || activeTab === "ledger") selectTab("output");
  runAll();
});
$("btn-format").addEventListener("click", runFormat);
$("btn-test").addEventListener("click", () => {
  refreshTests();
  selectTab("tests");
});

// Output panel (+ real WebAudio DSP player & Canvas particle viz)
function drawOutputViz() {
  const canvas = document.getElementById("output-viz");
  if (!canvas || !lastRun?.ok) return;
  const ctx = canvas.getContext("2d");
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
  const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  canvas.width = w;
  canvas.height = h;
  const isLight = document.documentElement.dataset.theme === "light";
  const bg = isLight ? "#f1f4f4" : "#0d1113";
  const grid = isLight ? "#d4dcdd" : "#222a2d";
  const accent = isLight ? "#4d7808" : "#b8f35d";
  const blue = isLight ? "#186485" : "#5ec2db";

  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, w, h);

  const val = lastRun.value_json;
  if (Array.isArray(val) && val.length >= 16 && typeof val[0] === "number") {
    ctx.strokeStyle = grid;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, h / 2);
    ctx.lineTo(w, h / 2);
    ctx.stroke();

    ctx.strokeStyle = accent;
    ctx.lineWidth = 2 * dpr;
    ctx.beginPath();
    for (let i = 0; i < val.length; i++) {
      const x = (i / (val.length - 1)) * w;
      const y = h / 2 - val[i] * (h * 0.42);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.stroke();
  } else if (val && typeof val === "object" && Array.isArray(val.positions)) {
    const alive = Number(val.alive || 0);
    ctx.strokeStyle = grid;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(w / 2, 0); ctx.lineTo(w / 2, h);
    ctx.moveTo(0, h / 2); ctx.lineTo(w, h / 2);
    ctx.stroke();
    for (let i = 0; i < alive; i++) {
      const p = val.positions[i];
      if (!Array.isArray(p)) continue;
      const px = w / 2 + p[0] * (w * 0.42);
      const py = h / 2 - p[1] * (h * 0.42);
      ctx.fillStyle = i % 2 === 0 ? accent : blue;
      ctx.beginPath();
      ctx.arc(px, py, 6 * dpr, 0, Math.PI * 2);
      ctx.fill();
    }
  }
}

function playWaveform(samples) {
  const Ctx = window.AudioContext || window.webkitAudioContext;
  if (!Ctx) { showToast("WebAudio unavailable"); return; }
  if (!audioCtx) audioCtx = new Ctx();
  if (audioCtx.state === "suspended") audioCtx.resume();
  const duration = 0.65;
  const total = Math.floor(audioCtx.sampleRate * duration);
  const buffer = audioCtx.createBuffer(1, total, audioCtx.sampleRate);
  const ch = buffer.getChannelData(0);
  const cycleHz = 220;
  for (let i = 0; i < total; i++) {
    const phase = (i / audioCtx.sampleRate) * (cycleHz / 4) * samples.length;
    const idx = Math.floor(phase) % samples.length;
    const env = Math.min(1, i / 400) * Math.min(1, (total - i) / 3000);
    ch[i] = samples[idx] * 0.35 * env;
  }
  const src = audioCtx.createBufferSource();
  src.buffer = buffer;
  src.connect(audioCtx.destination);
  src.start();
  showToast("Playing VM-rendered PCM buffer");
}

function appendStdoutBlock(parent, stdout) {
  if (!stdout) return;
  const wrap = el("div", "stdout-wrap");
  wrap.append(el("span", "stat-label", "stdout"));
  wrap.append(el("pre", "code-block stdout-block", stdout));
  parent.append(wrap);
}

function renderOutputPanel() {
  const panel = panels.output;
  panel.replaceChildren();
  if (!lastRun) {
    panel.append(el("p", "empty-state", "Click Run to compile and execute in slime-vm."));
    return;
  }
  if (!lastRun.ok && lastRun.trap) {
    const card = el("div", "card");
    const head = el("div", "card-head");
    head.append(el("h3", "card-title", `VM Trap: ${lastRun.trap.code}`));
    head.append(el("span", "status-pill status-err", "Trapped"));
    card.append(head, el("p", "diag-msg", lastRun.trap.message));
    appendStdoutBlock(card, lastRun.stdout);
    if (lastRun.trap.line) {
      const locBtn = el("button", "btn btn-sm", `Jump to line ${lastRun.trap.line}`);
      locBtn.addEventListener("click", () => jumpToLineCol(lastRun.trap.line, lastRun.trap.col || 1));
      card.append(locBtn);
    }
    panel.append(card);
    return;
  }
  if (!lastRun.ok) {
    const card = el("div", "card");
    card.append(el("h3", "card-title", "Compilation failed"));
    card.append(el("pre", "code-block", lastRun.human || lastRun.error || "Unknown error"));
    panel.append(card);
    return;
  }

  const card = el("div", "card");
  const head = el("div", "card-head");
  head.append(el("h3", "card-title", `${lastRun.entry}() -> ${lastRun.value_type}`));
  head.append(el("span", "status-pill status-ok", `${lastRun.elapsedMs} ms`));
  card.append(head, el("p", "value-display", lastRun.value));
  appendStdoutBlock(card, lastRun.stdout);

  const pct = Math.min(100, (lastRun.steps / lastRun.max_steps) * 100);
  const fuel = el("div", "fuel-track");
  const fill = el("div", "fuel-fill");
  fill.style.width = `${Math.max(1.5, pct)}%`;
  fuel.append(fill);

  const grid = el("div", "stat-grid");
  for (const [label, val] of [
    ["VM Steps", `${lastRun.steps.toLocaleString()} / ${lastRun.max_steps.toLocaleString()}`],
    ["Allocs", String(lastRun.alloc_count)],
    ["Frees", String(lastRun.free_count)],
    ["Drops", String(lastRun.drop_count)],
  ]) {
    const box = el("div", "stat-box");
    box.append(el("span", "stat-label", label), el("span", "stat-value", val));
    grid.append(box);
  }
  card.append(fuel, grid);
  panel.append(card);

  const val = lastRun.value_json;
  if (Array.isArray(val) && val.length >= 16 && typeof val[0] === "number") {
    const vizCard = el("div", "card");
    const vHead = el("div", "card-head");
    vHead.append(el("h3", "card-title", `VM Waveform (${val.length} samples)`));
    const playBtn = el("button", "btn btn-primary btn-sm", "Play Tone");
    playBtn.addEventListener("click", () => playWaveform(val));
    vHead.append(playBtn);
    const canvas = el("canvas", "viz-canvas");
    canvas.id = "output-viz";
    vizCard.append(vHead, canvas);
    panel.append(vizCard);
    requestAnimationFrame(drawOutputViz);
  } else if (val && typeof val === "object" && Array.isArray(val.positions)) {
    const vizCard = el("div", "card");
    vizCard.append(el("h3", "card-title", `SoA Positions (${val.alive} alive after retain_mut)`));
    const canvas = el("canvas", "viz-canvas");
    canvas.id = "output-viz";
    vizCard.append(canvas);
    panel.append(vizCard);
    requestAnimationFrame(drawOutputViz);
  }
}

// Diagnostics panel
function renderDiagnosticsPanel(res) {
  const panel = panels.diagnostics;
  panel.replaceChildren();
  const diags = res?.diagnostics || [];
  if (diags.length === 0) {
    const card = el("div", "card");
    card.append(el("h3", "card-title", "Clean check"));
    card.append(el("p", "empty-state", "Zero syntax, type, exclusivity, @no_alloc, or @gpu diagnostics."));
    panel.append(card);
    return;
  }
  for (const d of diags) {
    const wrap = el("div", "diag-wrap");
    const btn = el("button", `diag-card${d.severity === "warning" ? " is-warning" : ""}`);
    btn.type = "button";
    const meta = el("div", "diag-meta");
    meta.append(el("span", "", `${d.severity}${d.code ? `[${d.code}]` : ""}`));
    const sp = d.primary_span;
    if (sp?.start_line) {
      meta.append(el("span", "diag-loc", `${sp.file || "main.slime"}:${sp.start_line}:${sp.start_col}`));
      btn.addEventListener("click", () => jumpToLineCol(sp.start_line, sp.start_col || 1));
    }
    btn.append(meta, el("div", "diag-msg", d.message));
    for (const note of d.notes || []) {
      btn.append(el("div", "diag-loc mono", `note: ${note}`));
    }
    for (const help of d.helps || []) {
      btn.append(el("div", "diag-loc mono", `help: ${help}`));
    }
    wrap.append(btn);
    if (d.code && engine?.explain) {
      const exp = engine.explain(d.code);
      if (exp?.kind === "error") {
        const det = el("details", "diag-explain");
        det.append(el("summary", "diag-explain-summary", `Explain ${exp.code} (${exp.phase}): ${exp.summary}`));
        det.append(el("p", "diag-explain-fix", `Fix: ${exp.fix}`));
        const pair = el("div", "diag-explain-pair");
        const failBox = el("div", "");
        failBox.append(el("span", "stat-label", "Failing"), el("pre", "diag-pre", exp.failing));
        const fixBox = el("div", "");
        fixBox.append(el("span", "stat-label", "Fixed"), el("pre", "diag-pre", exp.fixed));
        pair.append(failBox, fixBox);
        det.append(pair);
        wrap.append(det);
      }
    }
    panel.append(wrap);
  }
  if (res?.human) {
    const card = el("div", "card");
    card.append(el("h3", "card-title", "Renderer output"));
    card.append(el("pre", "diag-pre", res.human));
    panel.append(card);
  }
}

// MIR panel
function refreshMir() {
  if (!engine) return;
  lastMir = engine.inspectMir(codeInput.value, { edition: activeEdition });
  const panel = panels.mir;
  panel.replaceChildren();
  if (!lastMir.ok) {
    panel.append(el("pre", "code-block", lastMir.human || lastMir.error || "Unable to lower MIR."));
    return;
  }
  const s = lastMir.stats;
  const card = el("div", "card");
  const head = el("div", "card-head");
  head.append(el("h3", "card-title", `${s.functions} fns · ${s.blocks} blocks · ${s.statements} stmts`));
  const copyBtn = el("button", "btn btn-sm", "Copy MIR");
  copyBtn.addEventListener("click", async () => {
    try { await navigator.clipboard.writeText(lastMir.mir); showToast("MIR copied"); } catch {}
  });
  head.append(copyBtn);
  card.append(head, el("pre", "code-block", lastMir.mir));
  panel.append(card);
}

// Shaders panel (Naga WGSL/MSL/HLSL + pruned columns + WebGPU/Canvas2D preview)
async function startShaderPreview(canvas, statusEl) {
  let stopped = false;
  let raf = 0;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
  const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  canvas.width = w;
  canvas.height = h;

  if (navigator.gpu && lastShaders?.manifest) {
    try {
      const adapter = await navigator.gpu.requestAdapter();
      if (adapter && !stopped) {
        const device = await adapter.requestDevice();
        const ctx = canvas.getContext("webgpu");
        const format = navigator.gpu.getPreferredCanvasFormat();
        ctx.configure({ device, format, alphaMode: "opaque" });
        const module = device.createShaderModule({ code: lastShaders.wgsl });
        const info = await module.getCompilationInfo();
        const hasErr = info.messages.some((m) => m.type === "error");
        const vertEntry = lastShaders.manifest.entry_points?.find((e) => e.stage === "vertex");
        const fragEntry = lastShaders.manifest.entry_points?.find((e) => e.stage === "fragment");
        const activeCols = (lastShaders.manifest.vertex_columns || []).filter((c) => c.active && c.location != null);
        const uniformDesc = lastShaders.manifest.uniforms?.[0];
        const canDrawParticles =
          !hasErr &&
          vertEntry &&
          fragEntry &&
          uniformDesc &&
          uniformDesc.byte_size === 16 &&
          activeCols.length === 3 &&
          activeCols[0].column_name === "pos" &&
          activeCols[1].column_name === "life" &&
          activeCols[2].column_name === "color";

        if (canDrawParticles) {
          const count = 9;
          const posData = new Float32Array([
            -0.68, -0.22, -0.44, 0.34, -0.18, -0.05,
             0.05,  0.42,  0.22, -0.32,  0.42, 0.24,
             0.62, -0.14, -0.08, -0.46,  0.02, 0.06,
          ]);
          const lifeData = new Float32Array([0.92, 0.78, 0.96, 0.68, 0.85, 0.9, 0.74, 0.64, 1.0]);
          const colorData = new Float32Array(count * 4);
          for (let i = 0; i < count; i++) {
            const c = i % 2 === 0 ? [0.72, 0.95, 0.36, 0.95] : [0.37, 0.76, 0.86, 0.9];
            colorData.set(c, i * 4);
          }
          const makeBuf = (arr, usage) => {
            const b = device.createBuffer({ size: arr.byteLength, usage, mappedAtCreation: true });
            new Float32Array(b.getMappedRange()).set(arr);
            b.unmap();
            return b;
          };
          const posBuf = makeBuf(posData, GPUBufferUsage.VERTEX);
          const lifeBuf = makeBuf(lifeData, GPUBufferUsage.VERTEX);
          const colorBuf = makeBuf(colorData, GPUBufferUsage.VERTEX);
          const uniformBuf = device.createBuffer({
            size: 16,
            usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
          });
          const pipeline = device.createRenderPipeline({
            layout: "auto",
            vertex: {
              module,
              entryPoint: vertEntry.shader_name,
              buffers: [
                { arrayStride: 8, stepMode: "instance", attributes: [{ shaderLocation: activeCols[0].location, offset: 0, format: "float32x2" }] },
                { arrayStride: 4, stepMode: "instance", attributes: [{ shaderLocation: activeCols[1].location, offset: 0, format: "float32" }] },
                { arrayStride: 16, stepMode: "instance", attributes: [{ shaderLocation: activeCols[2].location, offset: 0, format: "float32x4" }] },
              ],
            },
            fragment: {
              module,
              entryPoint: fragEntry.shader_name,
              targets: [{
                format,
                blend: {
                  color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha", operation: "add" },
                  alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha", operation: "add" },
                },
              }],
            },
            primitive: { topology: "triangle-strip" },
          });
          const bindGroup = device.createBindGroup({
            layout: pipeline.getBindGroupLayout(0),
            entries: [{ binding: uniformDesc.binding, resource: { buffer: uniformBuf } }],
          });
          statusEl.textContent = "WebGPU pipeline live";
          statusEl.className = "status-pill status-ok";
          const tick = (t) => {
            if (stopped) return;
            device.queue.writeBuffer(uniformBuf, 0, new Float32Array([t / 700, 0.22, 0, 0]));
            const enc = device.createCommandEncoder();
            const pass = enc.beginRenderPass({
              colorAttachments: [{
                view: ctx.getCurrentTexture().createView(),
                clearValue: { r: 0.051, g: 0.067, b: 0.075, a: 1 },
                loadOp: "clear",
                storeOp: "store",
              }],
            });
            pass.setPipeline(pipeline);
            pass.setBindGroup(0, bindGroup);
            pass.setVertexBuffer(0, posBuf);
            pass.setVertexBuffer(1, lifeBuf);
            pass.setVertexBuffer(2, colorBuf);
            pass.draw(4, count);
            pass.end();
            device.queue.submit([enc.finish()]);
            raf = requestAnimationFrame(tick);
          };
          raf = requestAnimationFrame(tick);
          return () => {
            stopped = true;
            cancelAnimationFrame(raf);
            posBuf.destroy();
            lifeBuf.destroy();
            colorBuf.destroy();
            uniformBuf.destroy();
            device.destroy();
          };
        }
      }
    } catch {}
  }

  statusEl.textContent = "Canvas2D preview";
  statusEl.className = "status-pill status-idle";
  const ctx = canvas.getContext("2d");
  const pts = [
    [-0.55, -0.25, 0.25], [-0.25, 0.35, 0.18], [0.05, -0.1, 0.3],
    [0.32, 0.22, 0.22], [0.58, -0.28, 0.19], [0.0, 0.42, 0.14],
  ];
  const tick = (t) => {
    if (stopped) return;
    ctx.fillStyle = "#0d1113";
    ctx.fillRect(0, 0, w, h);
    for (let i = 0; i < pts.length; i++) {
      const [px, py, rad] = pts[i];
      const cx = w / 2 + (px + Math.sin(t / 800 + py * 3) * 0.04) * (w * 0.45);
      const cy = h / 2 - py * (h * 0.42);
      const r = rad * Math.min(w, h) * 0.48;
      const grad = ctx.createRadialGradient(cx, cy, 0, cx, cy, r);
      grad.addColorStop(0, i % 2 === 0 ? "rgba(184, 243, 93, 0.78)" : "rgba(94, 194, 219, 0.72)");
      grad.addColorStop(1, "rgba(13, 17, 19, 0)");
      ctx.fillStyle = grad;
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.fill();
    }
    raf = requestAnimationFrame(tick);
  };
  raf = requestAnimationFrame(tick);
  return () => { stopped = true; cancelAnimationFrame(raf); };
}

function refreshShaders() {
  if (!engine) return;
  if (gpuPreviewCleanup) { gpuPreviewCleanup(); gpuPreviewCleanup = null; }
  lastShaders = engine.emitShaders(codeInput.value, { edition: activeEdition });
  const panel = panels.shaders;
  panel.replaceChildren();
  if (!lastShaders.ok) {
    panel.append(el("pre", "code-block", lastShaders.human || lastShaders.error || "Shader emission failed."));
    return;
  }
  if (!lastShaders.has_shaders) {
    const card = el("div", "card");
    card.append(el("h3", "card-title", "No @gpu entry points"));
    card.append(el("p", "empty-state", "Switch to the @gpu Shader Pipeline example to inspect Naga-validated WGSL, MSL, HLSL, and pruned columns."));
    panel.append(card);
    return;
  }

  const entries = lastShaders.manifest?.entry_points || [];
  const hasRender = entries.some((e) => e.stage === "vertex" || e.stage === "fragment");
  const computeEntry = entries.find((e) => e.stage === "compute");
  if (hasRender) {
    const previewCard = el("div", "card");
    const pHead = el("div", "card-head");
    pHead.append(el("h3", "card-title", `Shader preview · ${fmtBytes(lastShaders.spirv_bytes)} SPIR-V`));
    const pStatus = el("span", "status-pill status-idle", "Checking GPU...");
    pHead.append(pStatus);
    const canvas = el("canvas", "viz-canvas");
    previewCard.append(pHead, canvas);
    panel.append(previewCard);
    startShaderPreview(canvas, pStatus).then((fn) => { gpuPreviewCleanup = fn; });
  } else if (computeEntry) {
    const infoCard = el("div", "card");
    const iHead = el("div", "card-head");
    iHead.append(el("h3", "card-title", `Compute shader validated · ${fmtBytes(lastShaders.spirv_bytes)} SPIR-V`));
    iHead.append(el("span", "status-pill status-ok", `@gpu(compute) · ${computeEntry.shader_name}`));
    const wgBytes = computeEntry.workgroup_storage_bytes || 0;
    const wgNote = wgBytes > 0
      ? `Workgroup shared memory: ${wgBytes} B. Barrier uniformity verified statically by slime-gpu + Naga 24.`
      : "Barrier uniformity verified statically by slime-gpu + Naga 24.";
    infoCard.append(iHead, el("p", "empty-state", wgNote));
    panel.append(infoCard);
  }

  const pruned = lastShaders.pruned_columns || [];
  const colCard = el("div", "card");
  colCard.append(el("h3", "card-title", `SoA Vertex Columns (${lastShaders.active_vertex_row_bytes} / ${lastShaders.total_vertex_row_bytes} B active)`));
  if (pruned.length > 0) {
    const pText = pruned.map((c) => `${c.table}.${c.column} (${c.stride_bytes} B)`).join(", ");
    colCard.append(el("p", "empty-state mono", `Pruned: ${pText}`));
  }
  const vcols = lastShaders.manifest?.vertex_columns || [];
  if (vcols.length > 0) {
    const tw = el("div", "table-wrap");
    const tbl = el("table");
    tbl.innerHTML = "<thead><tr><th>Column</th><th>Format</th><th class='num'>Stride</th><th>Status</th></tr></thead>";
    const tb = el("tbody");
    for (const v of vcols) {
      const tr = el("tr");
      tr.append(
        el("td", "mono", `${v.table_name}.${v.column_name}`),
        el("td", "mono", v.format || "—"),
        el("td", "num", `${v.stride_bytes} B`),
        el("td", "", v.active ? "Active" : "Pruned")
      );
      tb.append(tr);
    }
    tbl.append(tb);
    tw.append(tbl);
    colCard.append(tw);
  }
  panel.append(colCard);

  const codeCard = el("div", "card");
  const head = el("div", "card-head");
  const subtabs = el("div", "subtabs");
  const pre = el("pre", "code-block");
  const renderLang = () => {
    pre.textContent = lastShaders[activeShaderLang] || "";
    for (const b of subtabs.querySelectorAll("button")) {
      b.setAttribute("aria-pressed", String(b.dataset.lang === activeShaderLang));
    }
  };
  for (const lang of ["wgsl", "msl", "hlsl"]) {
    const b = el("button", "chip", lang.toUpperCase());
    b.type = "button";
    b.dataset.lang = lang;
    b.addEventListener("click", () => { activeShaderLang = lang; renderLang(); });
    subtabs.append(b);
  }
  const copyBtn = el("button", "btn btn-sm", "Copy");
  copyBtn.addEventListener("click", async () => {
    try { await navigator.clipboard.writeText(lastShaders[activeShaderLang] || ""); showToast(`${activeShaderLang.toUpperCase()} copied`); } catch {}
  });
  head.append(subtabs, copyBtn);
  codeCard.append(head, pre);
  panel.append(codeCard);
  renderLang();
}

// Tests panel
function refreshTests() {
  if (!engine) return;
  lastTests = engine.runTests(codeInput.value, 2_000_000, { edition: activeEdition });
  const panel = panels.tests;
  panel.replaceChildren();
  const tests = lastTests.tests || [];
  if (lastTests.diagnostics?.some((d) => d.severity === "error")) {
    panel.append(el("pre", "code-block", lastTests.human || lastTests.error));
    return;
  }
  if (tests.length === 0) {
    const card = el("div", "card");
    card.append(el("h3", "card-title", "No tests found"));
    card.append(el("p", "empty-state", 'Add a `test "name" { assert ... }` block to run it in slime-vm.'));
    panel.append(card);
    return;
  }
  const card = el("div", "card");
  const head = el("div", "card-head");
  head.append(el("h3", "card-title", `Unit tests: ${lastTests.passed} passed, ${lastTests.failed} failed`));
  head.append(el("span", `status-pill ${lastTests.failed === 0 ? "status-ok" : "status-err"}`, lastTests.failed === 0 ? "Pass" : "Fail"));
  card.append(head);
  for (const t of tests) {
    const row = el("div", "test-row");
    const top = el("div", "test-row-top");
    top.append(el("span", "test-name", t.name));
    const meta = t.forall
      ? `${t.passed ? "ok" : "fail"} · ${t.cases} cases · ${t.edges} edges`
      : `${t.passed ? "ok" : "fail"} · ${t.steps} steps`;
    top.append(el("span", `status-pill ${t.passed ? "status-ok" : "status-err"}`, meta));
    row.append(top);
    if (t.error) row.append(el("pre", "test-err", t.error));
    card.append(row);
  }
  panel.append(card);
}

// Byte Ledger panel (inspects REAL built .wasm files using slime-interop inside slime_wasm.wasm!)
async function refreshLedger() {
  const panel = panels.ledger;
  panel.replaceChildren();
  if (!demoManifest) {
    panel.append(el("p", "empty-state", "Run `bash tools/build_playground.sh` to generate WASM artifacts and byte ledger manifest."));
    return;
  }
  const card = el("div", "card");
  card.append(el("h3", "card-title", "Measured Artifact Sizes (slime-interop)"));
  const tw = el("div", "table-wrap");
  const tbl = el("table");
  tbl.innerHTML = "<thead><tr><th>Artifact</th><th class='num'>Raw</th><th class='num'>Gzip-9</th><th class='bar-cell'>Share</th></tr></thead>";
  const tb = el("tbody");
  const maxRaw = Math.max(...demoManifest.filter((m) => m.id !== "slime_wasm").map((m) => m.raw_bytes), 1);
  for (const m of demoManifest) {
    const tr = el("tr");
    tr.style.cursor = m.is_html ? "default" : "pointer";
    const pct = m.id === "slime_wasm" ? 100 : Math.min(100, (m.raw_bytes / maxRaw) * 100);
    const barTrack = el("div", "bar-track");
    const barFill = el("div", "bar-fill");
    barFill.style.width = `${Math.max(2, pct)}%`;
    barTrack.append(barFill);
    const barTd = el("td", "bar-cell");
    barTd.append(barTrack);
    tr.append(
      el("td", "", m.label),
      el("td", "num", `${m.raw_bytes.toLocaleString()} B`),
      el("td", "num", `${m.gzip_bytes.toLocaleString()} B`),
      barTd
    );
    if (!m.is_html) {
      if (m.id === activeLedgerId) tr.classList.add("is-selected");
      tr.addEventListener("click", () => {
        activeLedgerId = m.id;
        for (const r of tb.querySelectorAll("tr")) r.classList.remove("is-selected");
        tr.classList.add("is-selected");
        inspectLedgerArtifact(m);
      });
    }
    tb.append(tr);
  }
  tbl.append(tb);
  tw.append(tbl);
  card.append(tw);
  panel.append(card);

  const detail = el("div", "card");
  detail.id = "ledger-detail";
  panel.append(detail);

  const initial = demoManifest.find((m) => m.id === activeLedgerId && !m.is_html) || demoManifest.find((m) => !m.is_html);
  if (initial) inspectLedgerArtifact(initial);
}

async function inspectLedgerArtifact(item) {
  const box = document.getElementById("ledger-detail");
  if (!box || !engine) return;
  box.replaceChildren(el("h3", "card-title", `Inspecting ${item.path}...`));
  try {
    const bytes = new Uint8Array(await (await fetch(item.path)).arrayBuffer());
    const info = engine.inspectWasm(bytes);
    if (!info.ok) {
      box.replaceChildren(el("p", "empty-state", info.error));
      return;
    }
    box.replaceChildren(
      el("h3", "card-title", `${item.label} — ${info.raw_bytes.toLocaleString()} B raw / ${info.gzip_bytes.toLocaleString()} B gz-9 (${info.defined_funcs} funcs)`)
    );
    const tw = el("div", "table-wrap");
    const tbl = el("table");
    tbl.innerHTML = "<thead><tr><th>Section</th><th class='num'>Bytes</th><th class='bar-cell'>%</th></tr></thead>";
    const tb = el("tbody");
    for (const s of info.sections) {
      const pct = info.raw_bytes ? (s.total_bytes / info.raw_bytes) * 100 : 0;
      const track = el("div", "bar-track");
      const fill = el("div", "bar-fill");
      fill.style.width = `${Math.max(1.5, pct)}%`;
      track.append(fill);
      const tdBar = el("td", "bar-cell");
      tdBar.append(track);
      const tr = el("tr");
      tr.append(el("td", "mono", s.name), el("td", "num", `${s.total_bytes.toLocaleString()} B`), tdBar);
      tb.append(tr);
    }
    tbl.append(tb);
    tw.append(tbl);
    box.append(tw);
  } catch (err) {
    box.replaceChildren(el("p", "empty-state", `Failed to inspect ${item.path}: ${err.message}`));
  }
}

// Live Demos panel
const DEMO_DEFS = [
  { id: "physics", label: "Physics Lab", path: "demos/physics.wasm", desc: "36-body SoA gravity widget. Drag any particle to bend its orbit." },
  { id: "asteroids", label: "Asteroids", path: "demos/asteroids.wasm", desc: "Dual-target arcade game. Use Arrow keys + Space, or the buttons below." },
  { id: "synth", label: "Synth Clipper", path: "demos/synth.wasm", desc: "Interactive soft-clip transfer curve computed directly by synth.wasm." },
  { id: "order_policy", label: "Order Policy", path: "demos/order_policy.wasm", desc: "Compare incoming orders with saved amounts in a standalone WASM module." },
  { id: "lens", label: "Lens", path: "demos/lens/index.html", isFrame: true, desc: "Offline JSONL log inspector running Slime WASM in a Web Worker." },
  { id: "apex_vela", label: "Apex Vela", path: "demos/apex_vela.html", isFrame: true, desc: "3D single-seater WebGPU racing game compiled from Slime (< 0.5 MB WASM)." },
  { id: "studio", label: "Studio Cartridge", path: "demos/studio.html", isFrame: true, desc: "Multi-target v0.4 flagship cartridge: 8-voice @no_alloc synth, SDF scene, undo/scrub tape, and WebGPU shader in one locked offline HTML bundle." },
];

function renderDemosPanel() {
  if (unmountDemo) { unmountDemo(); unmountDemo = null; }
  const panel = panels.demos;
  panel.replaceChildren();

  const bar = el("div", "subtabs");
  for (const d of DEMO_DEFS) {
    const b = el("button", "chip", d.label);
    b.type = "button";
    b.setAttribute("aria-pressed", String(d.id === activeDemoId));
    b.addEventListener("click", () => { activeDemoId = d.id; renderDemosPanel(); });
    bar.append(b);
  }
  panel.append(bar);

  const def = DEMO_DEFS.find((d) => d.id === activeDemoId) || DEMO_DEFS[0];

  const card = el("div", "card");
  const head = el("div", "card-head");
  head.append(el("h3", "card-title", def.label));
  const status = el("span", "status-pill status-idle", "Loading...");
  if (def.isFrame) {
    const openLink = el("a", "btn btn-sm", "Open standalone");
    openLink.href = def.path;
    openLink.target = "_blank";
    openLink.rel = "noopener";
    head.append(openLink);
  } else {
    head.append(status);
  }
  card.append(head, el("p", "empty-state", def.desc));

  if (def.isFrame) {
    const frame = el("iframe", "demo-frame");
    frame.src = def.path;
    frame.title = `${def.label} live demo`;
    frame.setAttribute("loading", "eager");
    card.append(frame);
    panel.append(card);
    return;
  }

  const mount = el("div");
  mount.style.display = "flex";
  mount.style.flexDirection = "column";
  mount.style.gap = "10px";
  card.append(mount);
  panel.append(card);

  fetch(def.path)
    .then((r) => {
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      return r.arrayBuffer();
    })
    .then((bytes) => {
      if (activeTab !== "demos" || activeDemoId !== def.id) return;
      unmountDemo = mountDemoCanvas(def.id, mount, bytes, (msg) => {
        status.textContent = msg;
        status.className = "status-pill status-ok";
      });
    })
    .catch((err) => {
      status.textContent = "Not built";
      status.className = "status-pill status-warn";
      mount.append(el("p", "empty-state", `Could not load ${def.path} (${err.message}). Run bash tools/build_playground.sh.`));
    });
}

// Bootstrap
async function init() {
  syncEditorView();
  try {
    const hashParams = new URLSearchParams(location.hash.slice(1));
    const sharedCode = hashParams.get("code");
    let initialCode = null;
    if (sharedCode) initialCode = await decodeSnippet(sharedCode);

    const [eng, manifestRes, catalogRes] = await Promise.all([
      loadSlimeEngine("engine/slime_wasm.wasm"),
      fetch("demos/manifest.json").then((r) => (r.ok ? r.json() : null)).catch(() => null),
      fetch("onboarding/catalog.json").then((r) => (r.ok ? r.json() : null)).catch(() => null),
    ]);
    engine = eng;
    demoManifest = manifestRes;
    if (catalogRes?.starters?.length) {
      const loadedStarters = [];
      for (const s of catalogRes.starters) {
        const rawSrc = await fetchCatalogText(s.source);
        if (rawSrc !== null) {
          loadedStarters.push({
            id: `starter_${s.id}`,
            label: s.label,
            entry: s.id === "lib" ? "energy_x2" : "main",
            entryFile: s.entry,
            edition: s.edition || "0.5",
            defaultTab: s.id === "game" ? "shaders" : "tests",
            summary: s.summary,
            source: rawSrc.replaceAll("{name}", s.id),
            extra_files: s.extra_files || [],
            inputs: s.inputs || [],
          });
        }
      }
      if (loadedStarters.length) {
        catalogEntries = [...EXAMPLES, ...loadedStarters];
        const inputsByEx = new Map((catalogRes.examples || []).map((e) => [e.id, e.inputs || []]));
        for (const ex of EXAMPLES) {
          if (inputsByEx.has(ex.id)) ex.inputs = inputsByEx.get(ex.id);
        }
        populateExampleSelect();
      }
    }
    const engineMeta = demoManifest?.find((m) => m.id === "slime_wasm");
    engineSizeEl.textContent = engineMeta
      ? `slime_wasm.wasm · ${fmtBytes(engineMeta.raw_bytes)} raw / ${fmtBytes(engineMeta.gzip_bytes)} gz-9`
      : `slime_wasm.wasm · ${fmtBytes(engine.rawBytes)} raw`;

    if (initialCode) {
      currentExample = null;
      isBrokenMode = false;
      codeInput.value = initialCode;
      syncExclToggle();
      syncEditorView();
      selectTab("output");
      runAll();
    } else {
      selectTab(EXAMPLES[0].defaultTab || "rewind");
      loadExample(EXAMPLES[0].id, true);
    }
  } catch (err) {
    setStatus("status-err", "Engine load failed");
    const card = el("div", "card");
    card.append(
      el("h3", "card-title", "Could not load engine/slime_wasm.wasm"),
      el("p", "empty-state", `${err.message}. Run \`bash tools/build_playground.sh\` and serve \`site/\` over HTTP.`)
    );
    panels.output.replaceChildren(card);
  }
}

init();
