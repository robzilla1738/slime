import { createDispatchLiveCompute } from "./compute.mjs";

const $ = (id) => document.getElementById(id);
const standalone =
  location.protocol === "file:" ||
  document.documentElement.hasAttribute("data-standalone");
function resolveApiPort(search) {
  const raw = new URLSearchParams(search).get("apiPort");
  if (raw && /^\d{1,5}$/.test(raw)) {
    const n = Number(raw);
    if (n >= 1 && n <= 65535) return String(n);
  }
  return "8793";
}
function loadStoredPending() {
  if (standalone) return null;
  try {
    const raw = localStorage.getItem(storageKey);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (
      parsed &&
      typeof parsed === "object" &&
      (parsed.kind === "pending" || parsed.kind === "confirmed") &&
      parsed.body &&
      typeof parsed.body === "object"
    ) {
      return parsed;
    }
  } catch {}
  try { localStorage.removeItem(storageKey); } catch {}
  return null;
}
const apiPort = resolveApiPort(location.search);
const service = `http://127.0.0.1:${apiPort}`;
const storageKey = "dispatch-live.pending.v1";
const compute = await createDispatchLiveCompute();
$("wasm-size").textContent = `${compute.wasmByteLength.toLocaleString()} B (scalar, no GPU)`;

const SEEDS = {
  seven: { seed: 1007, count: 7, queries: 4 },
  old100k: { seed: 100003, count: 100003, queries: 4 },
  flagship: { seed: 1048579, count: 1048579, queries: 4 },
};

let connected = false;
let snapshot = { generation: 0, tick_seq: 0, locations: [] };
let lastResults = [];
let active = loadStoredPending();
let traceSteps = [];
let initialSnapshot = null;

const getQuery = () => ({
  x: $("qx").valueAsNumber,
  y: $("qy").valueAsNumber,
  radius: $("qr").valueAsNumber,
});

function savePending(value) {
  active = value;
  if (!standalone) {
    if (value) localStorage.setItem(storageKey, JSON.stringify(value));
    else localStorage.removeItem(storageKey);
  }
}

function drawMap(sampleLocations, q, topIds) {
  const canvas = $("map");
  const ctx = canvas.getContext("2d");
  const { width: w, height: h } = canvas;
  ctx.fillStyle = "#0e1218";
  ctx.fillRect(0, 0, w, h);
  ctx.strokeStyle = "#1d2531";
  ctx.lineWidth = 1;
  for (let i = 1; i < 8; i++) {
    ctx.beginPath();
    ctx.moveTo((w * i) / 8, 0);
    ctx.lineTo((w * i) / 8, h);
    ctx.moveTo(0, (h * i) / 8);
    ctx.lineTo(w, (h * i) / 8);
    ctx.stroke();
  }
  const X = (x) => (x * w) / 32768;
  const Y = (y) => (y * h) / 32768;
  const topSet = new Set(topIds);
  for (const loc of sampleLocations) {
    const px = X(loc.x);
    const py = Y(loc.y);
    if (loc.closed !== 0) ctx.fillStyle = "#783e3e";
    else if (loc.capacity === 0) ctx.fillStyle = "#606876";
    else ctx.fillStyle = "#2294d6";
    ctx.fillRect(px - 1.5, py - 1.5, 3, 3);
  }
  // Query marker
  ctx.strokeStyle = "#f5c242";
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.arc(X(q.x), Y(q.y), Math.max(4, Math.min(w, (q.radius * w) / 32768)), 0, Math.PI * 2);
  ctx.stroke();
  for (const loc of sampleLocations) {
    if (!topSet.has(loc.id)) continue;
    ctx.strokeStyle = loc.id === topIds[0] ? "#ff6848" : "#48e098";
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.arc(X(loc.x), Y(loc.y), loc.id === topIds[0] ? 10 : 7, 0, Math.PI * 2);
    ctx.stroke();
  }
}

function renderResults(results, compactionText) {
  lastResults = results;
  $("top8").replaceChildren();
  for (const r of results) {
    const li = document.createElement("li");
    li.textContent = `#${r.id} · distance² = ${r.distance_squared.toLocaleString()}`;
    $("top8").append(li);
  }
  if (!results.length) {
    const li = document.createElement("li");
    li.textContent = "No eligible locations within radius.";
    $("top8").append(li);
  }
  $("compaction").textContent = compactionText;
  $("winner").textContent = results.length ? `Top #${results[0].id}` : "No open slot";
  $("details").textContent = results.length
    ? `distance² = ${results[0].distance_squared.toLocaleString()} · ${results.length} of top 8 shown`
    : "Try a wider radius.";
  updateControls();
}

function renderTrace() {
  $("trace-list").replaceChildren();
  for (const [idx, step] of traceSteps.slice(-12).entries()) {
    const li = document.createElement("li");
    li.textContent = `${idx + 1}. ${step.op} -> HTTP ${step.response.status} (gen ${step.observation.generation})`;
    $("trace-list").append(li);
  }
}

function updateControls() {
  const isLocal = !standalone && $("dataset").value === "local";
  const retry = active?.kind === "pending";
  $("reserve").textContent = retry ? "Retry same request" : "Reserve top slot";
  $("reserve").disabled = !isLocal || !connected || (!retry && !lastResults.length);
  $("cancel").hidden = active?.kind !== "confirmed";
  $("cancel").disabled = !isLocal || !connected;
  $("apply-tick").disabled = !isLocal || !connected;
  $("dataset").disabled = standalone;
}

async function api(path, method = "GET", body = null) {
  const opts = {
    method,
    cache: "no-store",
    signal: AbortSignal.timeout(15000),
    headers: { "Content-Type": "application/json" },
  };
  if (body !== null) opts.body = typeof body === "string" ? body : JSON.stringify(body);
  return fetch(service + path, opts);
}

async function runQuery() {
  const q = getQuery();
  if (!compute.isValidQuery(q.x, q.y, q.radius)) {
    $("notice").textContent = "Query out of bounds (x,y in 0..32767, radius in 0..65535).";
    return;
  }
  const t0 = performance.now();
  const mode = standalone ? $("dataset").value : $("dataset").value;
  if (mode === "local" && connected) {
    const results = compute.queryTop8(snapshot.locations, q);
    const page = compute.compactPage16(snapshot.locations, q, 0);
    const dt = performance.now() - t0;
    $("timing").textContent = `Scalar Wasm · ${dt.toFixed(2)} ms · no GPU`;
    renderResults(
      results,
      `Stable compaction: ${page.totalEligible.toLocaleString()} eligible (first page IDs: [${page.eligibleIds.join(", ")}])`,
    );
    drawMap(snapshot.locations, q, results.map((r) => r.id));
    try {
      const f = await (
        await api(`/frame?x=${q.x}&y=${q.y}&radius=${q.radius}&width=16&height=16&frame_id=0`)
      ).json();
      $("state-sha").textContent = f.state_sha256;
      $("raster-sha").textContent = f.raster.sha256;
    } catch {}
    return;
  }
  const spec = SEEDS[mode] || SEEDS.seven;
  const results = compute.fixtureTop8(spec.seed, spec.count, q);
  const dt = performance.now() - t0;
  $("timing").textContent = `Scalar Wasm · ${dt.toFixed(2)} ms · ${spec.count.toLocaleString()} points · no GPU`;
  $("count").textContent = `${spec.count.toLocaleString()} locations (synthetic)`;
  $("meta").textContent = `seed ${spec.seed} · gen 0 · tick 0`;
  const digest = spec.count <= 100003 ? compute.fixtureDigest(spec.seed, spec.count, spec.queries) : "compute on demand";
  $("fixture-sha").textContent = digest;
  const sampleCount = Math.min(spec.count, 4096);
  const sample = [];
  for (let i = 0; i < sampleCount; i++) {
    sample.push(compute.fixtureLocationAt(spec.seed, i));
  }
  const topLocs = results.map((r) => compute.fixtureLocationAt(spec.seed, r.id));
  const page = compute.compactPage16(sample, q, 0);
  renderResults(
    results,
    `Sampled ${sampleCount.toLocaleString()} rows: ${page.totalEligible.toLocaleString()} eligible in sample (top 8 computed across all ${spec.count.toLocaleString()} rows).`,
  );
  drawMap([...sample, ...topLocs], q, results.map((r) => r.id));
}

async function refresh() {
  connected = false;
  if (standalone || $("dataset").value !== "local") {
    $("network").textContent = "Offline · scalar Wasm (no GPU)";
    await runQuery();
    updateControls();
    return;
  }
  try {
    const resp = await api("/snapshot");
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    snapshot = await resp.json();
    if (!initialSnapshot) initialSnapshot = structuredClone(snapshot);
    connected = true;
    $("network").textContent = "● Local durable service";
    $("count").textContent = `${snapshot.locations.length.toLocaleString()} locations`;
    $("meta").textContent = `gen ${snapshot.generation} · tick ${snapshot.tick_seq}`;
    $("fixture-sha").textContent = "live SQLite state";
    await runQuery();
  } catch {
    $("network").textContent = "Offline · start dispatch-live-server";
  }
  updateControls();
}

async function recordStep(op, reqObj, status, body) {
  try {
    const obs = await (await api("/observe")).json();
    traceSteps.push({ op, request: reqObj, response: { status, body }, observation: obs });
    renderTrace();
  } catch {}
}

async function submitReserve() {
  if (!connected) return;
  if (!active) {
    if (!lastResults.length) return;
    const targetId = lastResults[0].id;
    const loc = snapshot.locations.find((l) => l.id === targetId);
    if (!loc) return;
    const q = getQuery();
    const id = (crypto.getRandomValues(new Uint32Array(1))[0] || 1) >>> 0;
    savePending({
      kind: "pending",
      body: {
        generation: snapshot.generation,
        id,
        point: loc.id,
        radius: q.radius,
        version: loc.version,
        x: q.x,
        y: q.y,
      },
    });
  }
  const { body } = active;
  try {
    const resp = await api("/reserve", "POST", body);
    const text = await resp.text();
    await recordStep("reserve", body, resp.status, text);
    if (resp.status === 201) {
      savePending({ kind: "confirmed", body });
      $("notice").textContent = `Confirmed reservation #${body.id} at point #${body.point}.`;
    } else if (resp.status === 409 || resp.status === 404 || resp.status === 400) {
      savePending(null);
      const err = JSON.parse(text);
      $("notice").textContent = `Rejected (${err.error}); refreshed snapshot for retry.`;
    } else {
      throw new Error(`HTTP ${resp.status}`);
    }
  } catch {
    $("notice").textContent = "Lost response — click 'Retry same request' to recover receipt.";
  }
  await refresh();
}

async function submitCancel() {
  if (!connected || active?.kind !== "confirmed") return;
  const reqObj = { generation: snapshot.generation, id: active.body.id };
  try {
    const resp = await api("/cancel", "POST", reqObj);
    const text = await resp.text();
    await recordStep("cancel", reqObj, resp.status, text);
    if (resp.status === 200) {
      savePending(null);
      $("notice").textContent = `Cancelled reservation #${reqObj.id}.`;
    } else {
      const err = JSON.parse(text);
      $("notice").textContent = `Cancel rejected (${err.error}); refreshed snapshot.`;
    }
  } catch {
    $("notice").textContent = "Cancel response lost — refresh and retry.";
  }
  await refresh();
}

async function submitTick(e) {
  e.preventDefault();
  if (!connected) return;
  const id = $("tid").valueAsNumber;
  const dx = $("tdx").valueAsNumber;
  const dy = $("tdy").valueAsNumber;
  const reqObj = {
    count: 1,
    events: [{ dx, dy, id, kind: "move" }],
    generation: snapshot.generation,
    seq: snapshot.tick_seq + 1,
  };
  try {
    const resp = await api("/tick", "POST", reqObj);
    const text = await resp.text();
    await recordStep("tick", reqObj, resp.status, text);
    if (resp.status === 200) {
      $("tick-status").textContent = `Tick #${reqObj.seq} committed (reflected via dispatch_live).`;
    } else {
      $("tick-status").textContent = `Tick rejected: ${text}`;
    }
  } catch {
    $("tick-status").textContent = "Tick failed — check local service.";
  }
  await refresh();
}

$("query").onsubmit = (e) => {
  e.preventDefault();
  runQuery();
};
$("dataset").onchange = () => {
  const mode = $("dataset").value;
  if (mode === "local") {
    $("qx").value = 10; $("qy").value = 10; $("qr").value = 1;
  } else {
    const spec = SEEDS[mode] || SEEDS.seven;
    const q0 = compute.fixtureQueryAt(spec.seed, spec.count, 0);
    $("qx").value = q0.x; $("qy").value = q0.y; $("qr").value = q0.radius;
  }
  refresh();
};
$("reserve").onclick = submitReserve;
$("cancel").onclick = submitCancel;
$("sync").onclick = refresh;
$("tick-form").onsubmit = submitTick;
$("download-trace").onclick = async () => {
  const initSnap = initialSnapshot || { generation: 0, locations: [], tick_seq: 0 };
  let finalObs = traceSteps.length
    ? traceSteps[traceSteps.length - 1].observation
    : { generation: initSnap.generation, ledger: [], locations: initSnap.locations, reservations: [], tick_seq: initSnap.tick_seq };
  if (!traceSteps.length && connected) {
    try { finalObs = await (await api("/observe")).json(); } catch {}
  }
  const trace = {
    contract: "dispatch-live-receipt-trace/1",
    initial: initSnap,
    steps: traceSteps,
    final: finalObs,
  };
  const blob = new Blob([JSON.stringify(trace, null, 2)], { type: "application/json" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = "dispatch-live-trace.json";
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
};

if (standalone) {
  $("dataset").value = "flagship";
  const q0 = compute.fixtureQueryAt(1048579, 1048579, 0);
  $("qx").value = q0.x; $("qy").value = q0.y; $("qr").value = q0.radius;
} else if (active?.kind === "pending") {
  $("notice").textContent = `Pending reservation #${active.body.id} — retry same request.`;
}
await refresh();
