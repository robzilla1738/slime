// Pure statistical, unit-conversion, permutation-blocking, bootstrap CI,
// and Holm-Bonferroni helpers for Slime v0.3 benchmarks (Ticket 01 & Ticket 03).
// Zero external dependencies; raw input arrays are never mutated in place.

/**
 * Type-7 linear-interpolated quantile (matches R/NumPy/SciPy default).
 * Does not mutate `values`.
 */
export function quantileType7(values, p) {
  if (!Array.isArray(values) || values.length === 0) {
    throw new Error("quantileType7 requires a non-empty array");
  }
  if (!Number.isFinite(p) || p < 0 || p > 1) {
    throw new Error(`quantile p must be in [0, 1], got ${p}`);
  }
  const sorted = [...values].sort((a, b) => a - b);
  if (sorted.length === 1) return sorted[0];
  const h = (sorted.length - 1) * p;
  const lo = Math.floor(h);
  const hi = Math.ceil(h);
  const frac = h - lo;
  return sorted[lo] + (sorted[hi] - sorted[lo]) * frac;
}

export function nsToMs(ns) {
  return ns / 1e6;
}

export function nsToUs(ns) {
  return ns / 1e3;
}

export function rowsPerSec(rows, elapsedNs) {
  if (!Number.isFinite(elapsedNs) || elapsedNs <= 0) {
    throw new Error(`elapsedNs must be > 0, got ${elapsedNs}`);
  }
  return (rows * 1e9) / elapsedNs;
}

export function bytesToDecimalMb(bytes) {
  return bytes / 1_000_000;
}

export function bytesToKiB(bytes) {
  return bytes / 1024;
}

export function roundTo(x, digits = 4) {
  const scale = 10 ** digits;
  return Math.round(x * scale) / scale;
}

/**
 * Summarizes an array of nanosecond timings without mutating input.
 */
export function summarizeSeries(samplesNs, { exact = false } = {}) {
  const integer = exact ? x => x : Math.round;
  const decimal = exact ? x => x : roundTo;
  if (!Array.isArray(samplesNs) || samplesNs.length === 0) {
    throw new Error("summarizeSeries requires at least one sample");
  }
  let sum = 0;
  let min = Infinity;
  let max = -Infinity;
  for (const x of samplesNs) {
    if (!Number.isFinite(x) || x < 0) {
      throw new Error(`invalid timing sample: ${x}`);
    }
    sum += x;
    if (x < min) min = x;
    if (x > max) max = x;
  }
  const mean = sum / samplesNs.length;
  const p50 = quantileType7(samplesNs, 0.5);
  const p95 = quantileType7(samplesNs, 0.95);
  const p99 = quantileType7(samplesNs, 0.99);
  const p999 = quantileType7(samplesNs, 0.999);
  return {
    n: samplesNs.length,
    min_ns: integer(min),
    p50_ns: integer(p50),
    p95_ns: integer(p95),
    p99_ns: integer(p99),
    p999_ns: integer(p999),
    max_ns: integer(max),
    mean_ns: integer(mean),
    min_ms: decimal(nsToMs(min), 4),
    p50_ms: decimal(nsToMs(p50), 4),
    p95_ms: decimal(nsToMs(p95), 4),
    p99_ms: decimal(nsToMs(p99), 4),
    p999_ms: decimal(nsToMs(p999), 4),
    max_ms: decimal(nsToMs(max), 4),
    mean_ms: decimal(nsToMs(mean), 4),
  };
}

/**
 * Generates all lexicographic permutations of `items` (for small k <= 6).
 */
export function permutationsOf(items) {
  if (items.length <= 1) return [[...items]];
  const out = [];
  for (let i = 0; i < items.length; i++) {
    const head = items[i];
    const rest = [...items.slice(0, i), ...items.slice(i + 1)];
    for (const tail of permutationsOf(rest)) {
      out.push([head, ...tail]);
    }
  }
  return out;
}

// Balanced 4x4 Williams Latin square (every item appears in each position once
// and every ordered adjacency occurs equally often across 4 blocks).
const WILLIAMS_4 = [
  [0, 1, 3, 2],
  [1, 2, 0, 3],
  [2, 3, 1, 0],
  [3, 0, 2, 1],
];

/**
 * Returns the balanced execution order for `blockIdx`:
 * - k == 1: [v0]
 * - k == 2: exact alternating [AB, BA]
 * - k == 3: exact 6-permutation Latin-complete rotation [ABC, ACB, BAC, BCA, CAB, CBA]
 * - k == 4: balanced 4x4 Williams Latin square (every position & first-order carryover balanced)
 * - k >= 5: cyclic rotation alternating forward/reverse
 */
export function balancedBlockOrder(variants, blockIdx) {
  const k = variants.length;
  if (k <= 1) return [...variants];
  if (k === 2) {
    return blockIdx % 2 === 0 ? [variants[0], variants[1]] : [variants[1], variants[0]];
  }
  if (k === 3) {
    const perms = permutationsOf(variants);
    return perms[blockIdx % 6];
  }
  if (k === 4) {
    const idxPerm = WILLIAMS_4[blockIdx % 4];
    return idxPerm.map((i) => variants[i]);
  }
  const shift = blockIdx % k;
  const rot = variants.map((_, i) => variants[(i + shift) % k]);
  return Math.floor(blockIdx / k) % 2 === 0 ? rot : rot.reverse();
}

export function blockCycleLength(variantCount) {
  if (variantCount <= 1) return 1;
  if (variantCount === 2) return 2;
  if (variantCount === 3) return 6;
  if (variantCount === 4) return 4;
  return variantCount * 2;
}

/**
 * Geometric mean of strictly positive ratios.
 */
export function geometricMean(ratios) {
  if (!Array.isArray(ratios) || ratios.length === 0) {
    throw new Error("geometricMean requires at least one positive ratio");
  }
  let logSum = 0;
  for (const r of ratios) {
    if (!Number.isFinite(r) || r <= 0) {
      throw new Error(`geometricMean requires positive finite ratios, got ${r}`);
    }
    logSum += Math.log(r);
  }
  return Math.exp(logSum / ratios.length);
}

/**
 * Deterministic xorshift64* PRNG (BigInt) returning a float in [0, 1).
 * Default seed `0x511AE_B007_0003n` matches `docs/v0.3-method.md` §6.2.
 */
export const DEFAULT_BOOTSTRAP_SEED = 0x511aeb0070003n;

export function makePrng(seedBigInt = DEFAULT_BOOTSTRAP_SEED) {
  let state = BigInt.asUintN(64, seedBigInt === 0n ? 0x9e3779b97f4a7c15n : seedBigInt);
  const MASK64 = (1n << 64n) - 1n;
  const MULT = 0x2545f4914f6cdd1dn;
  return {
    nextU64() {
      state ^= state >> 12n;
      state ^= (state << 25n) & MASK64;
      state ^= state >> 27n;
      return (state * MULT) & MASK64;
    },
    nextIndex(bound) {
      return Number(this.nextU64() % BigInt(bound));
    },
  };
}

/**
 * Computes paired block ratios `GM(slime_ns in block b) / GM(rival_ns in block b)`
 * matched strictly on `block_idx` per `docs/v0.3-method.md` §6.2.
 */
export function extractPairedBlockRatios(trials, slimeVariant, rivalVariant) {
  const byBlock = new Map();
  for (const row of trials) {
    if (row.variant !== slimeVariant && row.variant !== rivalVariant) continue;
    let entry = byBlock.get(row.block_idx);
    if (!entry) {
      entry = { [slimeVariant]: [], [rivalVariant]: [] };
      byBlock.set(row.block_idx, entry);
    }
    entry[row.variant].push(row.elapsed_ns);
  }
  const blockIds = [...byBlock.keys()].sort((a, b) => a - b);
  const ratios = [];
  for (const b of blockIds) {
    const e = byBlock.get(b);
    if (e[slimeVariant].length > 0 && e[rivalVariant].length > 0) {
      const sGm = geometricMean(e[slimeVariant]);
      const rGm = geometricMean(e[rivalVariant]);
      ratios.push({
        block_idx: b,
        slime_ns: sGm,
        rival_ns: rGm,
        invocations_per_variant: e[slimeVariant].length,
        ratio: sGm / rGm,
      });
    }
  }
  return ratios;
}

/**
 * Deterministic percentile bootstrap CI on paired block ratios (resampling whole blocks).
 * Computes the Phipson-Smyth finite-sample one-sided bootstrap p-value for
 * H0: GM(ratio) >= (1 - margin) against H1: GM(ratio) < (1 - margin).
 */
export function bootstrapPairedRatioCI(
  ratios,
  { resamples = 10000, alpha = 0.05, margin = 0.1, seed = DEFAULT_BOOTSTRAP_SEED,
    exactP = false, exact = false } = {},
) {
  if (!Array.isArray(ratios) || ratios.length === 0) {
    throw new Error("bootstrapPairedRatioCI requires at least one paired block ratio");
  }
  const n = ratios.length;
  const logRatios = ratios.map((r) => {
    if (!Number.isFinite(r) || r <= 0) {
      throw new Error(`invalid paired ratio: ${r}`);
    }
    return Math.log(r);
  });
  const pointGm = Math.exp(logRatios.reduce((a, b) => a + b, 0) / n);
  const pointMedian = quantileType7(ratios, 0.5);

  const prng = makePrng(seed);
  const bootGms = new Array(resamples);
  const threshold = 1 - margin;
  let geThresholdCount = 0;

  for (let b = 0; b < resamples; b++) {
    let sumLog = 0;
    for (let i = 0; i < n; i++) {
      sumLog += logRatios[prng.nextIndex(n)];
    }
    const gm = Math.exp(sumLog / n);
    bootGms[b] = gm;
    if (gm >= threshold) {
      geThresholdCount += 1;
    }
  }
  const ciLow = quantileType7(bootGms, alpha / 2);
  const ciHigh = quantileType7(bootGms, 1 - alpha / 2);
  // Continuity-corrected one-sided bootstrap p-value: (count(gm >= 1 - margin) + 1) / (B + 1)
  const pOneSided = (geThresholdCount + 1) / (resamples + 1);

  const report = exact ? x => x : roundTo;
  return {
    n_blocks: n,
    resamples,
    margin,
    threshold: report(threshold, 4),
    geomean_ratio: report(pointGm, 4),
    median_ratio: report(pointMedian, 4),
    ci95_low: report(ciLow, 4),
    ci95_high: report(ciHigh, 4),
    p_value_raw: report(pOneSided, 6),
    ...(exact ? { exceedances: geThresholdCount, p_denominator: resamples + 1 } : {}),
    ...(exactP ? { p_value_exact: pOneSided } : {}),
  };
}

/**
 * Holm-Bonferroni step-down family-wise error correction at level `alpha`.
 * Input: array of `{ id, p_value_raw }`.
 * Returns array preserving original input order with `p_value_holm` and `rejected`.
 */
export function holmBonferroni(hypotheses, alpha = 0.05, { exact = false } = {}) {
  const k = hypotheses.length;
  if (k === 0) return [];
  const indexed = hypotheses.map((h, origIdx) => ({ ...h, origIdx }));
  indexed.sort((a, b) => a.p_value_raw - b.p_value_raw);

  const results = new Array(k);
  let runningMax = 0;
  let stillRejecting = true;
  for (let i = 0; i < k; i++) {
    const mult = k - i;
    const h = indexed[i];
    // With discrete bootstrap counts multiply the numerator before division.
    const rawAdj = Math.min(1, exact && h.numerator !== undefined
      ? (h.numerator * mult) / h.denominator : h.p_value_raw * mult);
    runningMax = Math.max(runningMax, rawAdj);
    const crit = alpha / mult;
    if (exact ? rawAdj > alpha : indexed[i].p_value_raw > crit) {
      stillRejecting = false;
    }
    results[indexed[i].origIdx] = {
      id: indexed[i].id,
      p_value_raw: indexed[i].p_value_raw,
      p_value_holm: exact ? runningMax : roundTo(runningMax, 6),
      alpha_threshold: exact ? crit : roundTo(crit, 6),
      rejected: stillRejecting,
    };
  }
  return results;
}
