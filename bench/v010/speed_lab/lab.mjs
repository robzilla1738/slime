// Fair paired speed lab for Slime vs Rust (Q03 raised bar).
// Reuses bench/lib/stats.mjs and tracks compile time, setup/cold/steady runtime,
// peak RSS memory, binary size, chip energy (honestly unavailable when unexposed),
// and empirical log-log growth curves.

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  balancedBlockOrder,
  bootstrapPairedRatioCI,
  extractPairedBlockRatios,
  quantileType7,
  summarizeSeries,
} from "../../lib/stats.mjs";

/**
 * Deterministic xorshift32 PRNG for reproducible synthetic noise and seeds.
 */
export function makeRng(seed) {
  let s = seed >>> 0;
  if (s === 0) s = 2463534242;
  return () => {
    s ^= (s << 13) >>> 0;
    s ^= s >>> 17;
    s ^= (s << 5) >>> 0;
    return (s >>> 0) / 0x100000000;
  };
}

/**
 * Normal(0, 1) draw via Box-Muller transform.
 */
export function randNormal(rng) {
  const u1 = Math.max(rng(), 1e-12);
  const u2 = rng();
  return Math.sqrt(-2 * Math.log(u1)) * Math.cos(2 * Math.PI * u2);
}

/**
 * SHA-256 hex digest of a file.
 */
export function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

/**
 * Reports chip energy availability honestly without fabricating joules.
 */
export function probeEnergyMeter() {
  return {
    available: false,
    joules: null,
    reason:
      process.platform === "darwin"
        ? "unprivileged macOS user space exposes no calibrated per-process joule meter"
        : `no calibrated energy meter wired on ${process.platform}`,
  };
}

/**
 * Runs a single command, returning elapsed wall ns and peak RSS bytes.
 */
export function execTimed(cmd, args, { cwd, env = process.env, timeoutMs = 60_000 } = {}) {
  const useMacTime = process.platform === "darwin" && fs.existsSync("/usr/bin/time");
  const start = process.hrtime.bigint();
  const res = useMacTime
    ? spawnSync("/usr/bin/time", ["-l", cmd, ...args], {
        cwd,
        env,
        encoding: "utf8",
        timeout: timeoutMs,
        killSignal: "SIGKILL",
        maxBuffer: 16 * 1024 * 1024,
      })
    : spawnSync(cmd, args, {
        cwd,
        env,
        encoding: "utf8",
        timeout: timeoutMs,
        killSignal: "SIGKILL",
        maxBuffer: 16 * 1024 * 1024,
      });
  const wallNs = Number(process.hrtime.bigint() - start);
  if (res.error?.code === "ETIMEDOUT" || res.signal === "SIGKILL") {
    throw new Error(`timeout (${timeoutMs}ms): ${cmd} ${args.join(" ")}`);
  }
  if (res.status !== 0) {
    throw new Error(`command failed (${res.status}): ${cmd} ${args.join(" ")}\n${res.stderr || res.stdout}`);
  }
  let peakRssBytes = null;
  if (useMacTime && res.stderr) {
    const m = res.stderr.match(/(\d+)\s+maximum resident set size/);
    if (m) peakRssBytes = Number(m[1]);
  }
  return { stdout: res.stdout, stderr: res.stderr, wallNs, peakRssBytes };
}

/**
 * Parses `checksum,setup_ns,steady_ns` emitted by a Q03 speed-lab workload binary.
 */
export function parseWorkloadOutput(stdout, label) {
  const csvLines = stdout
    .trim()
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && l.includes(","));
  if (csvLines.length !== 1) {
    throw new Error(
      `invalid workload output for ${label}: expected exactly 1 CSV line, got ${csvLines.length}: ${JSON.stringify(stdout.trim())}`,
    );
  }
  const line = csvLines[0];
  const parts = line.split(",");
  if (parts.length !== 3) {
    throw new Error(`invalid workload output for ${label}: ${JSON.stringify(line)}`);
  }
  const [checksum, setupStr, steadyStr] = parts;
  const setupNs = Number(setupStr);
  const steadyNs = Number(steadyStr);
  if (!/^-?\d+$/.test(checksum) || !Number.isFinite(setupNs) || setupNs < 0 || !Number.isFinite(steadyNs) || steadyNs < 0) {
    throw new Error(`malformed workload metrics for ${label}: ${JSON.stringify(line)}`);
  }
  return { checksum, setupNs, steadyNs };
}

/**
 * Two-sided 99.96% (one-sided alpha = 0.0002) Student-t critical values by df.
 * At alpha = 0.0002, 100 unchanged trials expect 0.02 false alarms; using Student-t
 * avoids small-sample normal-approximation false-alarm inflation (e.g. at n = 6).
 */
export const REGRESSION_Z = 3.5401;
const STUDENT_T_9996 = [
  [3, 17.5979],
  [4, 10.9155],
  [5, 8.3634],
  [6, 7.0739],
  [7, 6.3108],
  [8, 5.8113],
  [9, 5.4608],
  [10, 5.2022],
  [12, 4.8474],
  [15, 4.5284],
  [20, 4.2415],
  [25, 4.0832],
  [30, 3.9831],
  [40, 3.8636],
  [60, 3.7502],
  [120, 3.6425],
];

export function studentTCrit9996(df) {
  if (df <= 3) return STUDENT_T_9996[0][1];
  for (let i = 0; i < STUDENT_T_9996.length; i++) {
    const [k, v] = STUDENT_T_9996[i];
    if (df === k) return v;
    if (df < k) {
      // Return the more conservative smaller-df knot.
      return STUDENT_T_9996[i - 1][1];
    }
  }
  return REGRESSION_Z;
}

/**
 * Computes paired block-ratio summary and verdict (`regression`, `improved`, `unchanged`,
 * or `inconclusive` when host noise exceeds the resolution floor).
 */
export function evaluatePairedRatios(ratios, { resamples = 2000, z = null, minEffect = 0.005, maxHalfWidth = 0.02 } = {}) {
  if (!Array.isArray(ratios) || ratios.length < 4) {
    throw new Error(`evaluatePairedRatios requires >= 4 paired ratios, got ${ratios?.length ?? 0}`);
  }
  for (const r of ratios) {
    if (!Number.isFinite(r) || r <= 0) {
      throw new Error(`invalid paired ratio: ${r}`);
    }
  }
  const crit = z ?? studentTCrit9996(ratios.length - 1);
  const logs = ratios.map((r) => Math.log(r));
  const meanLog = logs.reduce((a, b) => a + b, 0) / logs.length;
  const varLog = logs.reduce((a, b) => a + (b - meanLog) ** 2, 0) / Math.max(1, logs.length - 1);
  const seLog = Math.sqrt(varLog / logs.length);
  const ciLow = Math.exp(meanLog - crit * seLog);
  const ciHigh = Math.exp(meanLog + crit * seLog);
  const halfWidth = (ciHigh - ciLow) / 2;
  const boot = bootstrapPairedRatioCI(ratios, { resamples, margin: 0.02 });
  const median = quantileType7(ratios, 0.5);

  let verdict = "inconclusive";
  if (ciLow > 1.0 + minEffect) {
    verdict = "regression";
  } else if (ciHigh < 1.0 - minEffect) {
    verdict = "improved";
  } else if (
    ciLow >= 1.0 - maxHalfWidth &&
    ciHigh <= 1.0 + maxHalfWidth &&
    ciLow <= 1.0 &&
    ciHigh >= 1.0
  ) {
    verdict = "unchanged";
  }
  return {
    n_pairs: ratios.length,
    median_ratio: Number(median.toFixed(6)),
    ci_9996_low: Number(ciLow.toFixed(6)),
    ci_9996_high: Number(ciHigh.toFixed(6)),
    boot_95_low: boot.ci95_low,
    boot_95_high: boot.ci95_high,
    crit_t: Number(crit.toFixed(4)),
    half_width: Number(halfWidth.toFixed(6)),
    verdict,
  };
}

/**
 * Fits log(time) = slope * log(size) + intercept via ordinary least squares
 * to detect quadratic or super-linear growth regressions.
 */
export function fitGrowthCurve(points) {
  if (!Array.isArray(points) || points.length < 3) {
    throw new Error("fitGrowthCurve requires >= 3 (size, timeNs) points");
  }
  const xs = [];
  const ys = [];
  for (const pt of points) {
    if (!Number.isFinite(pt.size) || pt.size <= 0 || !Number.isFinite(pt.timeNs) || pt.timeNs <= 0) {
      throw new Error(`invalid growth point: ${JSON.stringify(pt)}`);
    }
    xs.push(Math.log(pt.size));
    ys.push(Math.log(pt.timeNs));
  }
  const meanX = xs.reduce((a, b) => a + b, 0) / xs.length;
  const meanY = ys.reduce((a, b) => a + b, 0) / ys.length;
  let num = 0;
  let den = 0;
  for (let i = 0; i < xs.length; i++) {
    const dx = xs[i] - meanX;
    num += dx * (ys[i] - meanY);
    den += dx * dx;
  }
  if (den === 0) {
    throw new Error("fitGrowthCurve requires distinct sizes");
  }
  const slope = num / den;
  const intercept = meanY - slope * meanX;
  let ssRes = 0;
  let ssTot = 0;
  for (let i = 0; i < xs.length; i++) {
    const pred = slope * xs[i] + intercept;
    ssRes += (ys[i] - pred) ** 2;
    ssTot += (ys[i] - meanY) ** 2;
  }
  const r2 = ssTot === 0 ? 1 : 1 - ssRes / ssTot;
  const classification =
    slope >= 1.65 && r2 >= 0.9
      ? "quadratic_or_worse"
      : slope >= 1.3 && r2 >= 0.9
        ? "superlinear"
        : "linear_or_sublinear";
  return {
    slope: Number(slope.toFixed(4)),
    r2: Number(r2.toFixed(4)),
    classification,
    points,
  };
}

/**
 * Alternates two executable commands in balanced AB/BA blocks, enforcing exact
 * checksum parity on every invocation and separating setup/cold/steady costs.
 */
export function runPairedExecutables({ label, lhsName, lhsCmd, rhsName, rhsCmd, blocks = 6, warmup = 1, timeoutMs = 60_000 }) {
  const cold = {};
  const rows = [];
  let expectedChecksum = null;

  const invoke = (name, spec) => {
    const res = execTimed(spec.cmd, spec.args, { cwd: spec.cwd, timeoutMs });
    const parsed = parseWorkloadOutput(res.stdout, `${label}/${name}`);
    if (expectedChecksum === null) {
      expectedChecksum = parsed.checksum;
    } else if (parsed.checksum !== expectedChecksum) {
      throw new Error(`PARITY_MISMATCH ${label}/${name}: got ${parsed.checksum}, expected ${expectedChecksum}`);
    }
    return { ...parsed, wallNs: res.wallNs, peakRssBytes: res.peakRssBytes };
  };

  // Cold first runs (process startup + uncached execution).
  for (const [name, spec] of [[lhsName, lhsCmd], [rhsName, rhsCmd]]) {
    cold[name] = invoke(name, spec);
  }
  for (let w = 0; w < warmup; w++) {
    for (const [name, spec] of balancedBlockOrder([[lhsName, lhsCmd], [rhsName, rhsCmd]], w)) {
      invoke(name, spec);
    }
  }
  for (let b = 0; b < blocks; b++) {
    const perm = balancedBlockOrder([[lhsName, lhsCmd], [rhsName, rhsCmd]], b);
    for (const [name, spec] of perm) {
      const r = invoke(name, spec);
      rows.push({
        block_idx: b,
        variant: name,
        elapsed_ns: Math.max(1, r.steadyNs),
        setup_ns: r.setupNs,
        wall_ns: r.wallNs,
        peak_rss_bytes: r.peakRssBytes,
      });
    }
  }

  const byVar = (name) => rows.filter((r) => r.variant === name);
  const lhsSteady = byVar(lhsName).map((r) => r.elapsed_ns);
  const rhsSteady = byVar(rhsName).map((r) => r.elapsed_ns);
  const lhsSetup = byVar(lhsName).map((r) => r.setup_ns);
  const rhsSetup = byVar(rhsName).map((r) => r.setup_ns);
  const lhsRss = byVar(lhsName).map((r) => r.peak_rss_bytes).filter((x) => x !== null);
  const rhsRss = byVar(rhsName).map((r) => r.peak_rss_bytes).filter((x) => x !== null);
  const paired = extractPairedBlockRatios(rows, lhsName, rhsName).map((x) => x.ratio);

  return {
    label,
    checksum: expectedChecksum,
    cold: {
      [lhsName]: { wall_ns: cold[lhsName].wallNs, setup_ns: cold[lhsName].setupNs, steady_ns: cold[lhsName].steadyNs, peak_rss_bytes: cold[lhsName].peakRssBytes },
      [rhsName]: { wall_ns: cold[rhsName].wallNs, setup_ns: cold[rhsName].setupNs, steady_ns: cold[rhsName].steadyNs, peak_rss_bytes: cold[rhsName].peakRssBytes },
    },
    setup: {
      [lhsName]: summarizeSeries(lhsSetup, { exact: true }),
      [rhsName]: summarizeSeries(rhsSetup, { exact: true }),
    },
    steady: {
      [lhsName]: summarizeSeries(lhsSteady, { exact: true }),
      [rhsName]: summarizeSeries(rhsSteady, { exact: true }),
    },
    peak_rss_bytes: {
      [lhsName]: lhsRss.length > 0 ? Math.max(...lhsRss) : null,
      [rhsName]: rhsRss.length > 0 ? Math.max(...rhsRss) : null,
    },
    paired_lhs_over_rhs: evaluatePairedRatios(paired, { resamples: 2000 }),
    energy: probeEnergyMeter(),
  };
}

/**
 * Captures sanitized host metadata (no usernames or personal paths).
 */
export function hostInfo() {
  return {
    platform: os.platform(),
    arch: os.arch(),
    release: os.release(),
    cpus: os.cpus().length,
    loadavg: os.loadavg().map((x) => Number(x.toFixed(2))),
  };
}
