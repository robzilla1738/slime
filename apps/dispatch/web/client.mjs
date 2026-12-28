import { createDispatch } from "../compute/index.mjs";

const $ = (id) => document.getElementById(id);
const standalone =
  location.protocol === "file:" ||
  document.documentElement.hasAttribute("data-standalone");
const service = "http://127.0.0.1:8791";
const compute = await createDispatch();
const canvas = document.querySelector("canvas");
const theme = matchMedia("(prefers-color-scheme:dark)");
const storageKey = "dispatch.reservation.v1";
let active = standalone ? null : JSON.parse(localStorage.getItem(storageKey));
let points = [],
  input,
  result,
  generation = 0,
  busy = false,
  connected = false;
let visible = 8;
const synthetic = () => standalone || $("dataset").value === "large";
const query = () =>
  Object.fromEntries(
    ["x", "y", "radius"].map((id) => [id, $(id).valueAsNumber]),
  );

function draw() {
  const ctx = canvas.getContext("2d");
  const css = getComputedStyle(canvas);
  const color = (key) => css.getPropertyValue("--" + key);
  const { width: w, height: h } = canvas;
  const large = points.length > 100;
  const scale = large ? (h - 60) / 32767 : 172;
  const X = (x) => w / 2 + (x - (large ? 16384 : 10)) * scale;
  const Y = (y) => h / 2 - (y - (large ? 16384 : 10)) * scale;
  ctx.clearRect(0, 0, w, h);
  ctx.strokeStyle = color("line");
  ctx.beginPath();
  for (let i = -16; i <= 16; i++) {
    ctx.moveTo(w / 2 + i * 43, 0);
    ctx.lineTo(w / 2 + i * 43, h);
    ctx.moveTo(0, h / 2 + i * 43);
    ctx.lineTo(w, h / 2 + i * 43);
  }
  ctx.stroke();
  const q = query();
  if (!$("query").checkValidity()) return;
  ctx.strokeStyle = color("accent");
  ctx.setLineDash([10, 8]);
  ctx.beginPath();
  ctx.arc(X(q.x), Y(q.y), q.radius * scale, 0, Math.PI * 2);
  ctx.stroke();
  ctx.setLineDash([]);
  ctx.font = "600 " + (canvas.clientWidth < 480 ? 42 : 30) + "px system-ui";
  ctx.textAlign = "center";
  for (const p of points) {
    const x = X(p.x),
      y = Y(p.y);
    ctx.fillStyle = color(p.capacity ? "accent" : "muted");
    if (large) {
      ctx.fillRect(x, y, 1.4, 1.4);
      continue;
    }
    ctx.beginPath();
    ctx.arc(x, y, 24, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = color("card");
    ctx.fillText(p.capacity ? "•" : "×", x, y + 8);
    ctx.fillStyle = color("ink");
    ctx.fillText("#" + p.id, x, y + 67);
  }
  if (result) {
    ctx.strokeStyle = color("hot");
    ctx.lineWidth = 6;
    ctx.beginPath();
    ctx.arc(X(result.x), Y(result.y), 36, 0, Math.PI * 2);
    ctx.stroke();
    ctx.lineWidth = 1;
  }
}

function list() {
  const matches = points.filter((p) =>
    String(p.id).includes($("filter").value),
  );
  $("list").replaceChildren();
  for (const p of matches.slice(0, visible)) {
    const li = document.createElement("li");
    li.textContent = "#" + p.id + " · (" + p.x + ", " + p.y + ")";
    const label = document.createElement("span");
    label.textContent = p.capacity ? p.capacity + " available" : "Full";
    li.append(label);
    $("list").append(li);
  }
  if (!matches.length) $("list").textContent = "No matching locations";
  $("more").hidden = matches.length <= visible;
}

function controls() {
  const retry = active?.kind === "pending";
  $("reserve").textContent = retry ? "Retry same request" : "Reserve slot";
  $("reserve").disabled =
    busy || synthetic() || !connected || (!retry && (!result || !!active));
  $("cancel").hidden = active?.kind !== "confirmed";
  $("cancel").disabled = busy || synthetic() || !connected;
  $("dataset").disabled = standalone || busy;
  $("sync").disabled = busy;
}

async function search() {
  const token = ++generation;
  result = null;
  controls();
  $("timing").textContent = "Searching…";
  $("reason").textContent =
    $("bytes").textContent =
    $("details").textContent =
      "";
  try {
    if (!$("query").checkValidity())
      throw Error("Enter whole numbers within the displayed limits.");
    const q = query();
    const r = await compute.search(input, q, $("mode").value);
    if (token !== generation) return;
    const point = points.find((p) => p.id === r.id);
    if (point) result = { ...point, query: q };
    $("winner").textContent = point ? "Point #" + point.id : "No open slot";
    $("details").textContent = point
      ? "Distance " +
        Math.sqrt(r.distanceSquared).toFixed(2) +
        " · " +
        point.capacity +
        " available"
      : "Try a wider radius.";
    $("timing").textContent =
      r.backend.toUpperCase() + " · " + r.elapsedMs.toFixed(2) + " ms";
    $("bytes").textContent =
      r.uploadBytes.toLocaleString() +
      " B uploaded · " +
      r.readbackBytes.toLocaleString() +
      " B read back";
    if (r.backend === "workers") {
      $("bytes").textContent =
        r.workerCount +
        " workers · " +
        r.workerInputBytes.toLocaleString() +
        " B sent · " +
        r.workerOutputBytes +
        " B returned";
    }
    $("reason").textContent = r.reason;
  } catch (e) {
    if (token !== generation) return;
    $("winner").textContent = "Search unavailable";
    $("timing").textContent = e.message;
  }
  draw();
  controls();
}

async function request(path, body) {
  return fetch(service + path, {
    cache: "no-store",
    signal: AbortSignal.timeout(5000),
    ...(body ? { method: "POST", body: JSON.stringify(body) } : {}),
  });
}

async function refresh() {
  busy = true;
  controls();
  ++generation;
  connected = false;
  if (synthetic()) {
    points = [
      { id: 3, x: 10, y: 10, capacity: 0, version: 0 },
      { id: 7, x: 9, y: 10, capacity: 1, version: 0 },
      { id: 11, x: 11, y: 10, capacity: 1, version: 0 },
    ];
    for (let i = 0; i < 100000; i++)
      points.push({
        id: 100 + i,
        x: 32 + ((i * 1777 + 11) % 32736),
        y: 32 + ((i * 2347 + Math.floor(i / 32736)) % 32736),
        capacity: 1,
        version: 0,
      });
    $("network").textContent = "Simulation · read only";
  } else {
    try {
      const response = await request("/points");
      if (!response.ok) throw Error();
      points = (await response.json()).points;
      connected = true;
      $("network").textContent = "● Local service connected";
      try {
        localStorage.setItem("dispatch.points", JSON.stringify(points));
      } catch {}
    } catch {
      points = JSON.parse(localStorage.getItem("dispatch.points") || "[]");
      $("network").textContent = points.length
        ? "Offline · cached map"
        : "Offline · start the local service";
    }
  }
  input = compute.prepare && points.length ? compute.prepare(points) : points;
  visible = 8;
  $("count").textContent = points.length.toLocaleString() + " locations";
  list();
  await search();
  busy = false;
  controls();
}

function save(value) {
  localStorage.setItem(storageKey, JSON.stringify(value));
  active = value;
}
async function submit(cancel) {
  if (busy || synthetic() || !connected) return;
  busy = true;
  controls();
  try {
    if (!active) {
      const id = crypto.getRandomValues(new Uint32Array(1))[0] || 1;
      save({
        kind: "pending",
        body: {
          id,
          point: result.id,
          version: result.version,
          ...result.query,
        },
      });
    }
    const { body } = active;
    const response = await request(
      cancel ? "/cancel" : "/reserve",
      cancel ? { id: body.id } : body,
    );
    if (!cancel && response.status === 409) {
      save(null);
      $("notice").textContent =
        "The slot or version changed. Review the refreshed locations.";
    } else if (cancel && response.ok && (await response.json()).cancelled) {
      save(null);
      $("notice").textContent = "Reservation cancelled.";
    } else if (!cancel && response.status === 201) {
      const receipt = await response.json();
      if (receipt.id !== body.id || receipt.point !== body.point) throw Error();
      save({ kind: "confirmed", body });
      $("notice").textContent =
        "Confirmed #" + body.id + " at point #" + body.point;
    } else throw Error();
  } catch {
    $("notice").textContent =
      "No confirmation. Retry to check the same request.";
  } finally {
    await refresh();
  }
}

$("query").onsubmit = (e) => {
  e.preventDefault();
  search();
};
$("query").oninput = () => {
  ++generation;
  result = null;
  controls();
  $("winner").textContent = "Run search";
  $("details").textContent = "";
  draw();
};
$("mode").onchange = search;
$("filter").oninput = () => {
  visible = 8;
  list();
};
$("more").onclick = () => {
  visible += 25;
  list();
};
$("sync").onclick = refresh;
$("reserve").onclick = () => submit(false);
$("cancel").onclick = () => submit(true);
$("dataset").onchange = () => {
  [$("x").value, $("y").value, $("radius").value] = synthetic()
    ? [16384, 16384, 5000]
    : [10, 10, 1];
  refresh();
};
theme.onchange = draw;
if (standalone) {
  $("dataset").value = "large";
  $("dataset").disabled = true;
  [$("x").value, $("y").value, $("radius").value] = [16384, 16384, 5000];
}
if (active)
  $("notice").textContent =
    (active.kind === "pending" ? "Pending" : "Confirmed") +
    " #" +
    active.body.id +
    " at point #" +
    active.body.point;
await refresh();

if ($("evidence")) {
  const comparison = JSON.parse($("evidence").textContent);
  $("incident").hidden = false;
  $("download").href =
    "data:application/octet-stream;base64," + comparison.archive;
  const titles = {
    broken: "Receipt only",
    snapshot: "Copy map",
    fixed: "Fix write",
  };
  const notes = {
    broken:
      "The first reserve wrote version 2 instead of 1. The HTTP receipt and final state both look correct.",
    snapshot:
      "Correct result, but rebuilding the entire map opened extra database statements.",
    fixed:
      "The write matches the receipt. Retrying, cancelling and reopening the database preserved the expected state.",
  };
  const operation = $("operation");
  const descriptions = {
    reserve: "The receipt promised version 1 for point #7.",
    rival: "The slot was full. The second reservation was rejected.",
    retry: "The server returned the original receipt without booking again.",
    cancel: "Cancellation restored the slot.",
    repeat: "Repeating cancellation left the slot available.",
  };
  let selected;
  function showStep(index) {
    operation.selectedIndex = index;
    const step = selected.steps[index];
    const matches = step.version === step.expected;
    $("previous").disabled = index === 0;
    $("next").disabled = index === selected.steps.length - 1;
    $("response").textContent = step.status;
    $("expected").textContent = step.expected;
    $("actual").textContent = step.version;
    $("capacity").textContent = step.capacity;
    $("receipt").textContent = step.body;
    $("step-status").textContent =
      "Point #7 · " + (matches ? "Version matches" : "Version mismatch");
    $("observed").dataset.match = String(matches);
    const earlierError = selected.steps
      .slice(0, index)
      .some((s) => s.expected !== s.version);
    $("step-note").textContent =
      descriptions[step.name] +
      (matches && earlierError
        ? " The earlier write error is now hidden."
        : "");
  }
  operation.onchange = () => showStep(operation.selectedIndex);
  $("previous").onclick = () => showStep(operation.selectedIndex - 1);
  $("next").onclick = () => showStep(operation.selectedIndex + 1);
  for (const row of comparison.rows) {
    const tab = document.createElement("button");
    tab.textContent = titles[row.kind];
    $("variants").append(tab);
    tab.onclick = () => {
      selected = row;
      showStep(operation.selectedIndex);
      for (const item of $("variants").children)
        item.setAttribute("aria-pressed", String(item === tab));
      $("outcome").textContent =
        row.verdict !== "pass"
          ? "Incorrect write"
          : row.opened > comparison.budget
            ? "Over budget"
            : "Checks passed";
      $("explanation").textContent = notes[row.kind];
      $("cost").textContent =
        row.opened +
        " handle opens · limit " +
        comparison.budget +
        " for this replay";
      $("hashes").textContent =
        "Recorded locally. SHA-256 of case " +
        comparison.digest +
        " • Candidate " +
        row.sha;
    };
  }
  $("variants").firstElementChild.click();
}
