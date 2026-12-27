// Each path starts from a fresh browser profile. The dataset already exists
// in memory when the first query clock starts. Time every user-visible step.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { browser } from "./browser.mjs";

async function run(mode, plan) {
  const points = Array.from({ length: plan.points }, (_, i) => ({
    id: i + 100,
    x: 32 + ((i * 1777 + 11) % 32736),
    y: 32 + ((i * 2347 + Math.floor(i / 32736)) % 32736),
    capacity: 1,
    closed: false,
  }));
  const queries = Array.from({ length: plan.warmup + plan.blocks }, (_, i) => ({
    x: (i * 4903 + 837) % 32768,
    y: (i * 9151 + 2049) % 32768,
    radius: 65535,
  }));
  const start = performance.now();
  const api = await import(
    mode === "previousCPU" ? "./previous.mjs" : "./index.mjs"
  );
  const loaded = performance.now();
  const once = mode === "once";
  const runner = once
    ? null
    : await api.createDispatch({ autoWorkers: mode === "autoWorkers" });
  const created = performance.now();
  const snapshot = once ? points : runner.prepare(points);
  const prepared = performance.now();
  const forced =
    mode === "previousCPU" ? "cpu" : mode === "autoWorkers" ? "auto" : mode;
  const samples = [];
  try {
    for (const query of queries) {
      const begin = performance.now();
      const result = once
        ? await api.searchOnce(snapshot, query)
        : await runner.search(snapshot, query, forced);
      const end = performance.now();
      samples.push({
        ...result,
        query,
        callMs: end - begin,
        totalMs: end - start,
      });
    }
  } finally {
    await runner?.destroy();
  }
  // Validate after timing, without warming the candidate from another path.
  for (const sample of samples) {
    let id = null,
      best = Infinity;
    for (const point of points) {
      const d =
        (point.x - sample.query.x) ** 2 + (point.y - sample.query.y) ** 2;
      if (d < best || (d === best && point.id < id)) {
        id = point.id;
        best = d;
      }
    }
    if (sample.id !== id || sample.distanceSquared !== best)
      throw Error("Incorrect first-use result");
    if (
      (once && sample.backend !== "cpu") ||
      (!once && forced !== "auto" && sample.backend !== forced)
    )
      throw Error("Forced backend not exercised");
    if (/fallback|unavailable|cooldown/.test(sample.reason))
      throw Error(sample.reason);
  }
  const first = samples[0];
  return {
    mode,
    isolated: crossOriginIsolated,
    runtime: navigator.userAgent,
    importMs: loaded - start,
    createMs: created - loaded,
    prepareMs: prepared - created,
    firstMs: first.totalMs,
    firstBackend: first.backend,
    samples,
  };
}

function median(series) {
  const sorted = series.slice().sort((a, b) => a - b);
  if (!sorted.length || sorted.some((v) => !Number.isFinite(v) || v < 0))
    throw Error("Bad observations");
  return (
    sorted[Math.floor(sorted.length / 2)] / 2 +
    sorted[Math.floor((sorted.length - 1) / 2)] / 2
  );
}

function summarize(plan, trials) {
  const rows = plan.modes.map((mode) => {
    const group = trials.filter((t) => t.mode === mode);
    if (
      group.length !== plan.trials ||
      group.some((t) => t.samples.length !== plan.warmup + plan.blocks)
    )
      throw Error("Incomplete first-use evidence");
    const mid = (fn) => median(group.map(fn));
    return {
      mode,
      importMs: mid((t) => t.importMs),
      setupMs: mid((t) => t.createMs + (t.samples[0].setupWaitMs ?? 0)),
      packMs: mid((t) => t.prepareMs + (t.samples[0].prepareMs ?? 0)),
      firstMs: mid((t) => t.firstMs),
      afterImportMs: mid((t) => t.firstMs - t.importMs),
      firstComputeMs: mid((t) => t.samples[0].computeMs),
      calibrationMs: mid((t) =>
        t.samples
          .filter((r) => r.reason === "calibration")
          .reduce((sum, r) => sum + r.callMs, 0),
      ),
      firstEightMs: mid((t) => t.samples[plan.warmup - 1].totalMs),
      warmMs: mid((t) =>
        median(t.samples.slice(plan.warmup).map((r) => r.callMs)),
      ),
      totalMs: mid((t) => t.samples.at(-1).totalMs),
    };
  });
  const cpu = rows.find((r) => r.mode === "cpu");
  for (const row of rows) {
    const excess = row.firstEightMs - cpu.firstEightMs;
    const saving = cpu.warmMs - row.warmMs;
    row.extraQueriesVsPreparedCPU =
      excess <= 0 ? 0 : saving > 0 ? Math.ceil(excess / saving) : null;
  }
  return rows;
}

const out = process.argv[2];
if (!out || out.startsWith("-"))
  throw Error("node first-use.mjs REPORT.json [--baseline=previous-index.mjs]");
const old = process.argv.find((a) => a.startsWith("--baseline="))?.slice(11);
const files = new Map(
  ["index.mjs", "generated/kernel.mjs"].map((file) => [
    "/" + file,
    readFileSync(new URL(file, import.meta.url)),
  ]),
);
if (old) files.set("/previous.mjs", readFileSync(old));
const digests = Object.fromEntries(
  [...files].map(([key, data]) => [
    key,
    createHash("sha256").update(data).digest("hex"),
  ]),
);
const plan = {
  points: 100003,
  warmup: 8,
  blocks: 30,
  trials: 5,
  seed: 0x6982327f,
  modes: ["once", "cpu", "workers", "gpu", "auto", "autoWorkers"],
};
if (old) plan.modes.push("previousCPU");
const trials = [];
let seed = plan.seed;
for (let block = 0; block < plan.trials; block++) {
  const order = plan.modes.slice();
  for (let i = order.length - 1; i > 0; i--) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    const j = seed % (i + 1);
    [order[i], order[j]] = [order[j], order[i]];
  }
  for (const mode of order) {
    const page = `<script type=module>
      let data;
      try {data=await (${run.toString()})(${JSON.stringify(mode)},${JSON.stringify(plan)});}
      catch(error){data={error:error.message,stack:error.stack};}
      await fetch("/result",{method:"POST",body:JSON.stringify(data)});
    </script>`;
    const trial = await browser(page, files);
    if (
      !trial.isolated ||
      (trials.length && trial.runtime !== trials[0].runtime)
    )
      throw Error("Browser conditions changed");
    trials.push({ ...trial, block });
    console.log(block, mode, trial.firstMs);
  }
}
const summary = summarize(plan, trials);
writeFileSync(
  out,
  JSON.stringify({ plan, digests, trials, summary }, null, 2),
  { flag: "wx" },
);
console.table(summary);
