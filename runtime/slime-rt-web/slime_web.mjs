// Zero-dependency progressive-enhancement runtime for Slime web apps.
const UNSAFE_TAGS = new Set(["SCRIPT", "IFRAME", "OBJECT", "EMBED", "BASE", "META", "STYLE", "FOREIGNOBJECT", "ANIMATE", "SET"]);
const URL_ATTRS = new Set(["href", "src", "action", "formaction", "xlink:href", "data"]);

export const hasJspi = () =>
  typeof WebAssembly === "object" &&
  typeof WebAssembly.Suspending === "function" &&
  typeof WebAssembly.promising === "function";

export const hasWorkers = () => typeof Worker === "function";
export const hasWebGpu = () => typeof navigator !== "undefined" && Boolean(navigator.gpu);

export async function probeWebGpu() {
  if (!hasWebGpu()) return { available: false, vendor: null };
  try {
    const adapter = await navigator.gpu.requestAdapter();
    return { available: Boolean(adapter), vendor: adapter?.info?.vendor ?? null };
  } catch (e) {
    return { available: false, vendor: null, error: String(e?.message ?? e) };
  }
}

export function isSafeRelativeUrl(raw) {
  if (typeof raw !== "string" || !raw.startsWith("/")) return false;
  if (raw.startsWith("//") || raw.startsWith("/\\")) return false;
  for (let i = 0; i < raw.length; i++) {
    const c = raw.charCodeAt(i);
    if (c <= 32 || c === 127 || c === 92) return false;
  }
  return true;
}

export function isSafeAttrUrl(raw) {
  if (typeof raw !== "string" || raw.length === 0) return false;
  for (let i = 0; i < raw.length; i++) {
    const c = raw.charCodeAt(i);
    if (c <= 32 || c === 127 || c === 92) return false;
  }
  if (raw[0] === "#" || raw[0] === "?") return true;
  if (raw[0] === "/") return !raw.startsWith("//");
  if (raw.startsWith("./") || raw.startsWith("../")) return true;
  const low = raw.toLowerCase();
  if (low.startsWith("http://") || low.startsWith("https://") || low.startsWith("mailto:")) return true;
  const cut = raw.search(/[/?#]/);
  const head = cut === -1 ? raw : raw.slice(0, cut);
  return !head.includes(":") && !head.includes("&");
}

function sanitizeSubtree(root) {
  for (const el of Array.from(root.querySelectorAll("*"))) {
    const tag = el.tagName.toUpperCase();
    if (UNSAFE_TAGS.has(tag)) { el.remove(); continue; }
    if (tag === "TEMPLATE" && el.content) sanitizeSubtree(el.content);
    for (const attr of Array.from(el.attributes)) {
      const name = attr.name.toLowerCase();
      if (name.startsWith("on") || name === "srcdoc") {
        el.removeAttribute(attr.name);
      } else if (URL_ATTRS.has(name) && !isSafeAttrUrl(attr.value)) {
        el.removeAttribute(attr.name);
      }
    }
  }
}

function nodeKey(node) {
  if (node.nodeType !== 1) return null;
  return node.getAttribute("data-key") || node.getAttribute("id") || null;
}

function syncAttrs(dst, src) {
  const keepDirty = dst.dataset?.slimeDirty === "1" && !src.hasAttribute("data-slime-reset");
  for (const attr of Array.from(dst.attributes)) {
    if (!src.hasAttribute(attr.name) && !(keepDirty && attr.name === "data-slime-dirty")) {
      dst.removeAttribute(attr.name);
    }
  }
  for (const attr of Array.from(src.attributes)) {
    if (dst.getAttribute(attr.name) !== attr.value) dst.setAttribute(attr.name, attr.value);
  }
  if (dst.tagName === "INPUT" || dst.tagName === "TEXTAREA") {
    if (dst.type === "checkbox" || dst.type === "radio") {
      if (!keepDirty) dst.checked = src.hasAttribute("checked");
    } else if (!keepDirty && dst !== document.activeElement && dst.value !== src.value) {
      dst.value = src.value;
    }
  } else if (dst.tagName === "SELECT" && !keepDirty && dst !== document.activeElement) {
    dst.value = src.value;
  } else if (dst.tagName === "DETAILS" && dst.open && !src.hasAttribute("data-slime-reset")) {
    dst.open = true;
  }
}

function patchNode(dst, src) {
  if (dst.nodeType !== src.nodeType || dst.nodeName !== src.nodeName) {
    const clone = src.cloneNode(true);
    dst.replaceWith(clone);
    return clone;
  }
  if (dst.nodeType === 3 || dst.nodeType === 8) {
    if (dst.nodeValue !== src.nodeValue) dst.nodeValue = src.nodeValue;
    return dst;
  }
  if (dst.nodeType !== 1) return dst;
  syncAttrs(dst, src);
  patchChildren(dst, src);
  return dst;
}

function patchChildren(dst, src) {
  const oldByKey = new Map();
  for (const child of Array.from(dst.childNodes)) {
    const k = nodeKey(child);
    if (k) oldByKey.set(k, child);
  }
  let cursor = dst.firstChild;
  for (const wanted of Array.from(src.childNodes)) {
    const wk = nodeKey(wanted);
    if (wk && oldByKey.has(wk)) {
      const match = oldByKey.get(wk);
      oldByKey.delete(wk);
      if (match !== cursor) dst.insertBefore(match, cursor);
      patchNode(match, wanted);
      cursor = match.nextSibling;
      continue;
    }
    if (cursor && !nodeKey(cursor) && !wk && cursor.nodeType === wanted.nodeType && cursor.nodeName === wanted.nodeName) {
      const next = cursor.nextSibling;
      patchNode(cursor, wanted);
      cursor = next;
    } else {
      const inserted = wanted.cloneNode(true);
      dst.insertBefore(inserted, cursor);
    }
  }
  while (cursor) {
    const next = cursor.nextSibling;
    cursor.remove();
    cursor = next;
  }
}

function captureFocus() {
  const el = document.activeElement;
  if (!el || el === document.body) return null;
  const sel = typeof el.selectionStart === "number"
    ? [el.selectionStart, el.selectionEnd, el.selectionDirection]
    : null;
  return { id: el.id || null, name: el.getAttribute?.("name") || null, sel };
}

function restoreFocus(snap) {
  if (!snap) return;
  const target = (snap.id && document.getElementById(snap.id))
    || (snap.name && document.querySelector(`[name="${CSS.escape(snap.name)}"]`));
  if (!target || typeof target.focus !== "function") return;
  if (document.activeElement !== target) target.focus({ preventScroll: true });
  if (snap.sel && typeof target.setSelectionRange === "function") {
    try { target.setSelectionRange(snap.sel[0], snap.sel[1], snap.sel[2] ?? "none"); } catch {}
  }
}

export function morph(target, html) {
  if (!target) return false;
  const tpl = document.createElement("template");
  tpl.innerHTML = html;
  sanitizeSubtree(tpl.content);
  const focus = captureFocus();
  const scrollY = window.scrollY;
  const rootMatch = tpl.content.children.length === 1 && tpl.content.firstElementChild.id === target.id && target.id;
  if (rootMatch) patchNode(target, tpl.content.firstElementChild);
  else patchChildren(target, tpl.content);
  restoreFocus(focus);
  if (window.scrollY !== scrollY) window.scrollTo({ top: scrollY });
  return true;
}

export function readState(id = "__slime_state__") {
  const el = document.getElementById(id);
  if (!el?.textContent) return null;
  try { return JSON.parse(el.textContent); } catch { return null; }
}

export async function loadWasm(source, imports = {}, options = {}) {
  const useJspi = hasJspi() && options.suspending?.length > 0;
  const wrapped = {};
  const sus = new Set(options.suspending ?? []);
  for (const [mod, table] of Object.entries(imports)) {
    wrapped[mod] = {};
    for (const [k, v] of Object.entries(table ?? {})) {
      wrapped[mod][k] = useJspi && typeof v === "function" && sus.has(`${mod}.${k}`)
        ? new WebAssembly.Suspending(v)
        : v;
    }
  }
  let res;
  if (source instanceof WebAssembly.Module) {
    res = { module: source, instance: await WebAssembly.instantiate(source, wrapped) };
  } else if (ArrayBuffer.isView(source) || source instanceof ArrayBuffer) {
    res = await WebAssembly.instantiate(source, wrapped);
  } else {
    const resp = source instanceof Response ? source : await fetch(source);
    if (!resp.ok) throw new Error(`Wasm HTTP ${resp.status}`);
    const ct = (resp.headers.get("content-type") ?? "").toLowerCase();
    if (typeof WebAssembly.instantiateStreaming === "function" && ct.startsWith("application/wasm")) {
      res = await WebAssembly.instantiateStreaming(resp, wrapped);
    } else {
      res = await WebAssembly.instantiate(await resp.arrayBuffer(), wrapped);
    }
  }
  const exports = res.instance.exports;
  return {
    module: res.module,
    instance: res.instance,
    exports,
    jspi: useJspi,
    callAsync(name, ...args) {
      const fn = exports[name];
      if (typeof fn !== "function") throw new Error(`Missing Wasm export: ${name}`);
      return useJspi ? WebAssembly.promising(fn)(...args) : Promise.resolve().then(() => fn(...args));
    },
  };
}

export function createPageApi(opts = {}) {
  const target = opts.target ?? document.getElementById("app") ?? document.body;
  const state = opts.state ?? readState();
  const announce = (msg) => {
    let live = document.getElementById("slime-live");
    if (!live) {
      live = document.createElement("div");
      live.id = "slime-live";
      live.setAttribute("aria-live", "polite");
      live.style.cssText = "position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)";
      document.body.appendChild(live);
    }
    live.textContent = String(msg);
  };
  return {
    state,
    target,
    hasJspi,
    hasWorkers,
    hasWebGpu,
    probeWebGpu,
    $: (sel, root = document) => root.querySelector(sel),
    setText: (el, v) => { if (el) el.textContent = String(v); },
    setAttr: (el, k, v) => {
      const low = k.toLowerCase();
      if (!el || low.startsWith("on") || low === "srcdoc") return;
      if (URL_ATTRS.has(low) && !isSafeAttrUrl(String(v))) return;
      el.setAttribute(k, String(v));
    },
    on: (el, ev, fn, o) => { el?.addEventListener(ev, fn, o); return () => el?.removeEventListener(ev, fn, o); },
    focus: (sel) => { const e = typeof sel === "string" ? document.querySelector(sel) : sel; e?.focus?.(); },
    announce,
    morph: (html, el = target) => morph(el, html),
  };
}

export function hydrate(root = document, factories = {}, opts = {}) {
  const api = createPageApi(opts);
  const mounted = [];
  for (const el of Array.from(root.querySelectorAll("[data-slime-island]"))) {
    if (el.dataset.slimeHydrated === "1") continue;
    const name = el.getAttribute("data-slime-island");
    const factory = factories[name];
    if (typeof factory !== "function") continue;
    let props = {};
    if (el.dataset.slimeProps) {
      try { props = JSON.parse(el.dataset.slimeProps); } catch {}
    }
    el.dataset.slimeHydrated = "1";
    mounted.push(factory(el, props, api));
  }
  return { api, mounted };
}

export function enhance(opts = {}) {
  const root = opts.root ?? document;
  const targetSel = opts.target ?? "#main";
  const getTarget = () => document.querySelector(targetSel) ?? document.body;
  let ctrl = null;
  let navSeq = 0;

  const swapFromResponse = async (resp, url, push, mySeq, beforeMorph) => {
    if (mySeq !== navSeq) return false;
    const redir = resp.headers.get("x-slime-redirect");
    if (redir) {
      if (!isSafeRelativeUrl(redir)) throw new Error("Unsafe redirect blocked");
      return runNavigate(redir, push, beforeMorph);
    }
    const html = await resp.text();
    if (mySeq !== navSeq) return false;
    if (resp.ok) beforeMorph?.();
    const target = getTarget();
    morph(target, html);
    if (push && isSafeRelativeUrl(url)) {
      history.pushState({ url, scrollY: window.scrollY }, "", url);
    }
    if (url.includes("#")) {
      try {
        const id = decodeURIComponent(url.slice(url.indexOf("#") + 1));
        document.getElementById(id)?.focus?.({ preventScroll: false });
      } catch {}
    } else if (resp.status >= 400) {
      target.querySelector('[aria-invalid="true"],[data-slime-focus]')?.focus?.();
    }
    opts.onSwap?.({ url, status: resp.status });
    return true;
  };

  const runNavigate = async (rawUrl, push = true, beforeMorph) => {
    let parsed;
    try { parsed = new URL(rawUrl, location.href); } catch { return false; }
    if (parsed.origin !== location.origin || !["http:", "https:"].includes(parsed.protocol)) return false;
    const rel = parsed.pathname + parsed.search + parsed.hash;
    ctrl?.abort();
    const myCtrl = new AbortController();
    ctrl = myCtrl;
    const mySeq = ++navSeq;
    const target = getTarget();
    target.setAttribute("aria-busy", "true");
    try {
      const resp = await fetch(rel, {
        headers: { "X-Slime-Fragment": "1" },
        credentials: "same-origin",
        signal: myCtrl.signal,
      });
      if (mySeq !== navSeq) return false;
      return await swapFromResponse(resp, rel, push, mySeq, beforeMorph);
    } finally {
      if (mySeq === navSeq) getTarget().removeAttribute("aria-busy");
    }
  };

  const navigate = (rawUrl, push = true) => runNavigate(rawUrl, push);

  const onInput = (e) => {
    const t = e.target;
    if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT")) {
      t.dataset.slimeDirty = "1";
    }
  };

  const onClick = (e) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const a = e.target?.closest?.("a[data-slime-nav]");
    if (!a || a.hasAttribute("download") || (a.target && a.target !== "_self")) return;
    const href = a.getAttribute("href");
    if (!href) return;
    let u;
    try { u = new URL(href, location.href); } catch { return; }
    if (u.origin !== location.origin) return;
    e.preventDefault();
    navigate(u.pathname + u.search + u.hash, true).catch((err) => {
      if (err?.name !== "AbortError") opts.onError?.(err);
    });
  };

  const onSubmit = (e) => {
    const form = e.target;
    if (!form?.matches?.("form[data-slime-enhance]")) return;
    if (e.defaultPrevented) return;
    const action = form.getAttribute("action") || location.pathname;
    let u;
    try { u = new URL(action, location.href); } catch { return; }
    if (u.origin !== location.origin) return;
    e.preventDefault();
    if (form.getAttribute("aria-busy") === "true") return;
    ctrl?.abort();
    const myCtrl = new AbortController();
    ctrl = myCtrl;
    const mySeq = ++navSeq;
    const target = getTarget();
    form.setAttribute("aria-busy", "true");
    target.setAttribute("aria-busy", "true");
    const method = (form.getAttribute("method") || "GET").toUpperCase();
    const isMultipart = (form.getAttribute("enctype") || "").toLowerCase().includes("multipart/form-data");
    const fd = new FormData(form);
    const reqInit = { method, headers: { "X-Slime-Fragment": "1" }, credentials: "same-origin", signal: myCtrl.signal };
    let reqUrl = u.pathname + u.search;
    if (method === "GET") {
      const sp = new URLSearchParams();
      for (const [k, v] of fd.entries()) if (typeof v === "string") sp.append(k, v);
      reqUrl = u.pathname + (sp.toString() ? "?" + sp.toString() : "");
    } else if (isMultipart) {
      reqInit.body = fd;
    } else {
      const sp = new URLSearchParams();
      for (const [k, v] of fd.entries()) if (typeof v === "string") sp.append(k, v);
      reqInit.headers["Content-Type"] = "application/x-www-form-urlencoded";
      reqInit.body = sp.toString();
    }
    const clearDirty = () => {
      for (const inp of form.querySelectorAll("[data-slime-dirty]")) delete inp.dataset.slimeDirty;
    };
    fetch(reqUrl, reqInit)
      .then(async (resp) => {
        if (mySeq !== navSeq) return;
        const finalUrl = resp.redirected ? new URL(resp.url).pathname + new URL(resp.url).search : reqUrl;
        await swapFromResponse(resp, finalUrl, method === "GET" || resp.redirected, mySeq, clearDirty);
      })
      .catch((err) => {
        if (err?.name !== "AbortError") opts.onError?.(err);
      })
      .finally(() => {
        form.removeAttribute("aria-busy");
        if (mySeq === navSeq) getTarget().removeAttribute("aria-busy");
      });
  };

  const onPop = (e) => {
    const dest = e.state?.url || (location.pathname + location.search + location.hash);
    navigate(dest, false)
      .then((ok) => { if (ok && typeof e.state?.scrollY === "number") window.scrollTo({ top: e.state.scrollY }); })
      .catch((err) => { if (err?.name !== "AbortError") opts.onError?.(err); });
  };

  history.replaceState({ url: location.pathname + location.search + location.hash, scrollY: window.scrollY }, "");
  root.addEventListener("input", onInput);
  root.addEventListener("click", onClick);
  root.addEventListener("submit", onSubmit);
  window.addEventListener("popstate", onPop);
  return {
    navigate,
    dispose() {
      ctrl?.abort();
      root.removeEventListener("input", onInput);
      root.removeEventListener("click", onClick);
      root.removeEventListener("submit", onSubmit);
      window.removeEventListener("popstate", onPop);
    },
  };
}

export function connectEvents(url, opts = {}) {
  let closed = false, es = null, retryMs = 250, timer = 0;
  const maxMs = opts.maxRetryMs ?? 5000;
  const open = () => {
    if (closed) return;
    es = new EventSource(url, { withCredentials: opts.withCredentials ?? false });
    es.onopen = () => { retryMs = 250; opts.onOpen?.(); };
    es.onmessage = (ev) => opts.onMessage?.(ev);
    for (const name of opts.events ?? ["order", "reload", "css"]) {
      es.addEventListener(name, (ev) => {
        if (name === "reload") { location.reload(); return; }
        if (name === "css") {
          for (const link of document.querySelectorAll('link[rel="stylesheet"]')) {
            const u = new URL(link.href, location.href);
            if (u.origin === location.origin) { u.searchParams.set("_r", String(Date.now())); link.href = u.toString(); }
          }
          return;
        }
        opts.onEvent?.(name, ev);
      });
    }
    es.onerror = () => {
      opts.onError?.();
      if (!closed && es?.readyState === EventSource.CLOSED) {
        es.close();
        timer = setTimeout(open, retryMs);
        retryMs = Math.min(maxMs, retryMs * 2);
      }
    };
  };
  const onUnload = () => { closed = true; clearTimeout(timer); es?.close(); };
  if (typeof window !== "undefined") window.addEventListener("pagehide", onUnload, { once: true });
  open();
  return {
    close() {
      if (typeof window !== "undefined") window.removeEventListener("pagehide", onUnload);
      onUnload();
    },
  };
}

export function connectSocket(pathOrUrl, opts = {}) {
  const u = new URL(pathOrUrl, location.href);
  if (u.origin !== location.origin && !opts.allowCrossOrigin) throw new Error("Cross-origin WebSocket refused");
  u.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  let closed = false, ws = null, retryMs = 250, timer = 0;
  const queue = [];
  const maxQueue = opts.maxQueue ?? 32;
  const open = () => {
    if (closed) return;
    ws = new WebSocket(u.toString());
    ws.onopen = () => {
      retryMs = 250;
      while (queue.length && ws.readyState === 1) ws.send(queue.shift());
      opts.onOpen?.();
    };
    ws.onmessage = (ev) => opts.onMessage?.(ev.data);
    ws.onclose = () => {
      opts.onClose?.();
      if (!closed) {
        timer = setTimeout(open, retryMs);
        retryMs = Math.min(opts.maxRetryMs ?? 5000, retryMs * 2);
      }
    };
    ws.onerror = () => opts.onError?.();
  };
  open();
  return {
    send(data) {
      if (ws?.readyState === 1) { ws.send(data); return true; }
      if (queue.length >= maxQueue) return false;
      queue.push(data);
      return true;
    },
    close() { closed = true; clearTimeout(timer); ws?.close(1000, "client close"); },
  };
}
