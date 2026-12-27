// No samples from a forced path may train auto. Each mode has its own instance.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { browser } from "./browser.mjs";

async function compare(createDispatch, plan) {
  const modes = [...plan.forced, "auto"];
  const rows = [];
  let seed = plan.seed;
  function random() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed;
  }
  function dataset(n) {
    return Array.from({ length: n }, (_, id) => ({
      id,
      x: random() >>> 17,
      y: random() >>> 17,
      capacity: random() >>> 30,
      closed: random() >>> 29 === 0,
    }));
  }
  // Binary64 arithmetic provides an independent exact integer oracle for these bounded coordinates.
  function oracle(points, q) {
    let id = null,
      distanceSquared = null;
    for (const p of points) {
      if (p.capacity === 0 || p.closed) continue;
      const d = (p.x - q.x) ** 2 + (p.y - q.y) ** 2;
      if (d > q.radius * q.radius) continue;
      if (
        id === null ||
        d < distanceSquared ||
        (d === distanceSquared && p.id < id)
      ) {
        id = p.id;
        distanceSquared = d;
      }
    }
    return { id, distanceSquared };
  }
  for (const n of plan.counts) {
    for (const residency of ["resident", "stream"]) {
      const runners = {};
      try {
        for (const mode of modes)
          runners[mode] = await createDispatch({
            autoWorkers: plan.forced.includes("workers"),
          });
        const a = dataset(n);
        // Alternate two maps with a changed first point for a forced full upload.
        const b = residency === "stream" ? a.slice() : a;
        if (b !== a) b[0] = { ...a[0], x: a[0].x ^ 1 };
        const snapshots = {};
        for (const mode of modes) {
          const first = runners[mode].prepare(a);
          snapshots[mode] = [first, a === b ? first : runners[mode].prepare(b)];
        }
        for (let block = -plan.warmup; block < plan.blocks; block++) {
          const query = {
            x: random() >>> 17,
            y: random() >>> 17,
            radius: random() >>> 18,
          };
          const reference = oracle(block & 1 ? b : a, query);
          const order = modes.slice();
          for (let i = order.length - 1; i > 0; i--) {
            const j = random() % (i + 1);
            [order[i], order[j]] = [order[j], order[i]];
          }
          for (const mode of order) {
            const r = await runners[mode].search(
              snapshots[mode][block & 1],
              query,
              mode,
            );
            if (
              r.id !== reference.id ||
              r.distanceSquared !== reference.distanceSquared ||
              (mode !== "auto" && r.backend !== mode)
            )
              throw Error(
                JSON.stringify({ block, mode, n, query, reference, r }),
              );
            if (
              mode === "gpu" &&
              block >= 0 &&
              r.uploadBytes !== (a === b ? 16 : 16 + n * 20)
            )
              throw Error("Unexpected forced GPU residency");
            if (mode === "workers" && block >= 0) {
              const lanes = Math.min(4, n);
              if (
                r.workerCount !== lanes ||
                r.workerInputBytes !== lanes * 16 + (a === b ? 0 : n * 20) ||
                r.workerOutputBytes !== lanes * 8
              )
                throw Error("Unexpected forced worker residency");
            }
            rows.push({ n, residency, block, mode, query, ...r });
          }
        }
      } finally {
        for (const runner of Object.values(runners)) await runner.destroy();
      }
    }
  }
  const info = (await navigator.gpu.requestAdapter()).info;
  return {
    nextSeed: seed,
    runtime: navigator.userAgent,
    vendor: info.vendor,
    architecture: info.architecture,
    isolated: crossOriginIsolated,
    rows,
  };
}

function median(samples) {
  const x = samples.toSorted((a, b) => a - b);
  return (x[Math.floor(x.length / 2)] + x[Math.floor((x.length - 1) / 2)]) / 2;
}

// Resample whole blocks to keep identical queries paired across backends.
function interval(forced, auto, seed) {
  const ratios = [];
  const indexes = Array(auto.length);
  for (let draw = 0; draw < 2000; draw++) {
    for (let i = 0; i < indexes.length; i++) {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      indexes[i] = Math.floor((seed / 4294967296) * auto.length);
    }
    const sample = (values) => median(indexes.map((i) => values[i].elapsedMs));
    const baseline = Math.min(...forced.map(sample));
    if (!baseline) return null;
    ratios.push(sample(auto) / baseline);
  }
  ratios.sort((a, b) => a - b);
  return [ratios[49], ratios[1949]];
}

function summarize(rows, plan) {
  const cells = [];
  for (const n of plan.counts) {
    for (const residency of ["resident", "stream"]) {
      const all = rows.filter((r) => r.n === n && r.residency === residency);
      const matches = all.filter((r) => r.block >= 0);
      for (const mode of [...plan.forced, "auto"]) {
        const samples = all.filter((r) => r.mode === mode);
        if (
          samples.length !== plan.blocks + plan.warmup ||
          samples.some(
            (r, i) =>
              r.block !== i - plan.warmup ||
              !Number.isFinite(r.elapsedMs) ||
              r.elapsedMs < 0,
          )
        )
          throw Error("Missing, invalid or out-of-order " + mode + " samples");
      }
      const byMode = (mode) => matches.filter((r) => r.mode === mode);
      const ms = (mode) => median(byMode(mode).map((r) => r.elapsedMs));
      const cpu = ms("cpu"),
        gpu = ms("gpu"),
        auto = ms("auto");
      const fastest = Math.min(...plan.forced.map(ms));
      const ratio = fastest > 0 ? auto / fastest : null;
      const meaningful = fastest >= plan.timerFloorMs;
      // The warmup represents eight real queries, including cold initialization.
      // Estimate payback relative to a caller pinning the fastest steady path.
      const fastestMode = plan.forced.find((mode) => ms(mode) === fastest);
      const warmMs = (mode) =>
        all
          .filter((r) => r.mode === mode && r.block < 0)
          .reduce((sum, r) => sum + r.elapsedMs, 0);
      const premium = warmMs("auto") - warmMs(fastestMode);
      const calibrations = all.filter(
        (r) => r.mode === "auto" && r.reason === "calibration",
      );
      const cost = {
        fastestMode,
        autoWarmupMs: warmMs("auto"),
        forcedWarmupMs: warmMs(fastestMode),
        calibrationQueries: calibrations.length,
        calibrationMs: calibrations.reduce((sum, r) => sum + r.elapsedMs, 0),
        extraQueriesToRecover: !meaningful
          ? null
          : premium <= 0
            ? 0
            : auto < fastest
              ? Math.ceil(premium / (fastest - auto))
              : null,
      };
      cells.push({
        n,
        residency,
        cpu,
        gpu,
        auto,
        workers: plan.forced.includes("workers") ? ms("workers") : null,
        ratio,
        meaningful,
        cost,
        autoStartupMs: all.find((r) => r.mode === "auto").elapsedMs,
        ratio95:
          meaningful && !plan.smoke
            ? interval(plan.forced.map(byMode), byMode("auto"), plan.seed ^ n)
            : null,
        workerSelections: byMode("auto").filter((r) => r.backend === "workers")
          .length,
        gpuSelections: byMode("auto").filter((r) => r.backend === "gpu").length,
        fallbacks: all.filter(
          (r) =>
            r.mode === "auto" && /fallback|unavailable|cooldown/.test(r.reason),
        ).length,
      });
    }
  }
  const valid = cells.filter((c) => c.meaningful);
  const fraction = valid.length
    ? valid.filter((c) => c.ratio <= 1.1).length / valid.length
    : null;
  const worst = valid.length ? Math.max(...valid.map((c) => c.ratio)) : null;
  const verdict = plan.smoke
    ? "smoke"
    : !valid.length
      ? "inconclusive"
      : fraction >= 0.9 && worst <= 1.25 && cells.every((c) => !c.fallbacks)
        ? "pass"
        : "miss";
  const sum = (mode) => cells.reduce((total, c) => total + c[mode], 0);
  const fixed = Math.min(...plan.forced.map(sum));
  return {
    cells,
    withinTenPercent: fraction,
    worstRatio: worst,
    autoVsBestFixed: fixed > 0 ? sum("auto") / fixed : null,
    verdict,
  };
}

const smoke = process.argv.includes("--smoke");
const out = process.argv[2];
if (!out || out.startsWith("-"))
  throw Error("node compare.mjs OUTPUT.json [--smoke] [--workers] [--seed=N]");
const requested = process.argv.find((arg) => arg.startsWith("--seed="));
if (
  requested &&
  (!/^--seed=[0-9]+$/.test(requested) ||
    Number(requested.slice(7)) > 0xffffffff)
)
  throw Error("Expected unsigned 32-bit seed");
const plan = {
  forced: process.argv.includes("--workers")
    ? ["cpu", "gpu", "workers"]
    : ["cpu", "gpu"],
  smoke,
  seed: requested
    ? Number(requested.slice(7))
    : smoke
      ? 0x597181ef
      : 0x23a5c08b,
  blocks: smoke ? 3 : 30,
  warmup: 8,
  timerFloorMs: 0.025,
  counts: smoke
    ? [37, 100003]
    : [1, 37, 63, 64, 65, 127, 128, 129, 4096, 100003, 1000000],
};
const files = new Map(
  ["index.mjs", "generated/kernel.mjs"].map((name) => [
    "/" + name,
    readFileSync(new URL(name, import.meta.url)),
  ]),
);
const digests = Object.fromEntries(
  [...files].map(([k, v]) => [k, createHash("sha256").update(v).digest("hex")]),
);
// Each count gets its own browser. A terminated worker may retain its Wasm
// address space until GC. Carry the RNG across processes so the ordered
// corpus and paired mode permutations remain exactly reproducible.
let seed = plan.seed;
let result;
for (const n of plan.counts) {
  const subset = { ...plan, seed, counts: [n] };
  const page = `<script type=module>
let data;
try {
  const {createDispatch}=await import("./index.mjs");
  data=await (${compare.toString()})(createDispatch,${JSON.stringify(subset)});
} catch(e){data={error:e.message,stack:e.stack};}
await fetch("/result",{method:"POST",body:JSON.stringify(data)});
</script>`;
  const { nextSeed, rows, ...host } = await browser(page, files);
  if (!host.isolated) throw Error("High-resolution timers unavailable");
  seed = nextSeed;
  result ??= { ...host, rows: [] };
  if (Object.keys(host).some((k) => result[k] !== host[k]))
    throw Error("Browser or device changed during comparison");
  result.rows.push(...rows);
}
const summary = summarize(result.rows, plan);
writeFileSync(
  out,
  JSON.stringify({ plan, digests, summary, ...result }, null, 2),
  { flag: "wx" },
);
console.table(summary.cells);
console.log(summary.verdict);
if (!["pass", "smoke"].includes(summary.verdict)) process.exitCode = 1;
