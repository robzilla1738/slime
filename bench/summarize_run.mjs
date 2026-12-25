#!/usr/bin/env node
// Standalone, deterministic report regenerator for Slime v0.3 benchmark runs (Ticket 01).
// Reads ONLY `<run_dir>/manifest.json` and `<run_dir>/trials.jsonl` — never executes any benchmark binary.
// Produces `<run_dir>/summary.json` with per-variant quantiles, paired block ratios,
// deterministic 10,000-resample 95% bootstrap CIs, and Holm-Bonferroni adjusted p-values.

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import {
  bootstrapPairedRatioCI,
  balancedBlockOrder,
  blockCycleLength,
  extractPairedBlockRatios,
  geometricMean,
  holmBonferroni,
  quantileType7,
  roundTo,
  summarizeSeries,
} from "./lib/stats.mjs";

import { correctPrimaryFamily, kernelHypotheses, protocol, verifyProtocolManifest } from "./v03/protocol.mjs";

export function parseTrialsJsonl(jsonlText) {
  const rows = [];
  const lines = jsonlText.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) continue;
    let obj;
    try {
      obj = JSON.parse(line);
    } catch (e) {
      throw new Error(`malformed JSONL at line ${i + 1}: ${e.message}`);
    }
    if (obj.exit_code !== 0) {
      throw new Error(
        `non-zero exit_code (${obj.exit_code}) in trials.jsonl line ${i + 1} (${obj.workload_id}/${obj.variant})`,
      );
    }
    rows.push(obj);
  }
  return rows;
}

// Version 3 records the permutation and repeat separately from the resampling unit.
function verifyBalancedGroup(rows, config) {
  const first = rows[0].order_perm;
  const cycle = blockCycleLength(first.length);
  if (new Set(first).size !== first.length) throw new Error("duplicate benchmark arm");
  const variants = [];
  // Invert the first ordering (the four-arm Williams design starts nontrivially).
  const indices = balancedBlockOrder(first.map((_, i) => i), 0);
  indices.forEach((index, pos) => { variants[index] = first[pos]; });
  const repeats = rows[0].process_mode === "warm_process" ? config.warm_process_reps : 1;
  const expected = config.blocks_requested * cycle * first.length * repeats;
  if (rows.length !== expected) throw new Error(`incomplete balanced blocks: ${rows.length}/${expected}`);
  for (const [index, row] of rows.entries()) {
    const pos = Math.floor(index / repeats) % first.length;
    const perm = Math.floor(index / (repeats * first.length));
    const order = balancedBlockOrder(variants, perm);
    if (row.block_idx !== Math.floor(perm / cycle) || row.permutation_idx !== perm % cycle ||
        row.pos_in_block !== pos || row.variant !== order[pos] ||
        JSON.stringify(row.order_perm) !== JSON.stringify(order) ||
        (row.repeat_idx ?? 0) !== index % repeats) {
      throw new Error(`invalid balanced ordering at row ${index}`);
    }
  }
}

/**
 * Deterministically summarizes a benchmark run directory from raw chronological JSONL trials.
 */
export function summarizeRunData(manifest, trials, { resamples = 10000, alpha = 0.05 } = {}) {
  const revised = manifest.schema_version >= 5;
  if (revised || manifest.protocol_id !== undefined) {
    verifyProtocolManifest(manifest);
    if (alpha !== protocol.family_alpha || resamples !== manifest.config.bootstrap_resamples) {
      throw new Error("unregistered protocol alpha or resample count");
    }
  }
  const report = revised ? x => x : roundTo;
  const integer = revised ? x => x : Math.round;
  if (manifest.schema_version >= 4 && trials.length === 0) throw new Error("empty trial set");
  // Group chronologically by (workload_id, phase, stratum, process_mode).
  const groups = new Map();
  for (const row of trials) {
    const key = `${row.workload_id}||${row.phase}||${row.stratum}||${row.process_mode}`;
    let g = groups.get(key);
    if (!g) {
      g = {
        workload_id: row.workload_id,
        phase: row.phase,
        stratum: row.stratum,
        process_mode: row.process_mode,
        seed: row.seed,
        rows: [],
      };
      groups.set(key, g);
    }
    if (manifest.schema_version >= 4 && (
      row.run_id !== manifest.run_id || row.contract_revision !== manifest.contract_revision ||
      row.host_id !== manifest.host.host_id || row.status !== "ok" || row.exit_code !== 0 ||
      row.seed !== g.seed || row.perm_idx !== row.permutation_idx ||
      !["cold_process", "warm_process"].includes(row.process_mode) ||
      !Number.isSafeInteger(row.elapsed_ns) || row.elapsed_ns <= 0 ||
      !Number.isSafeInteger(row.peak_rss_bytes) || row.peak_rss_bytes < 0 ||
      row.peak_rss_bytes !== row.peak_rss_kb * 1024 ||
      typeof row.checksum !== "string" || !/^-?\d+$/.test(row.checksum)
    )) throw new Error(`invalid trial in ${key} at index ${g.rows.length}`);
    g.rows.push(row);
  }

  const summaries = [];
  const rawRatios = new Map();
  const familyHypotheses = [];

  for (const g of groups.values()) {
    if (manifest.schema_version >= 3) verifyBalancedGroup(g.rows, manifest.config);
    // Checksum agreement across EVERY variant and EVERY trial in this group.
    const expectedChecksum = g.rows[0].checksum;
    const byVariant = new Map();
    for (const r of g.rows) {
      if (r.checksum !== expectedChecksum) {
        throw new Error(
          `checksum mismatch in ${g.workload_id}/${g.phase}/${g.stratum}: expected ${expectedChecksum}, got ${r.checksum} for ${r.variant} block ${r.block_idx}`,
        );
      }
      let arr = byVariant.get(r.variant);
      if (!arr) {
        arr = [];
        byVariant.set(r.variant, arr);
      }
      arr.push(r);
    }

    const variantNames = [...byVariant.keys()];
    const variantStats = {};
    for (const v of variantNames) {
      const vRows = byVariant.get(v);
      const timing = summarizeSeries(vRows.map((x) => x.elapsed_ns), { exact: revised });
      const rssVals = vRows.map((x) => x.peak_rss_kb ?? 0);
      const bytes = vRows.map(x => x.peak_rss_bytes);
      variantStats[v] = {
        ...(manifest.schema_version >= 4 ? {
          peak_rss_bytes_p50: integer(quantileType7(bytes, 0.5)),
          peak_rss_bytes_max: Math.max(...bytes),
        } : {}),
        ...timing,
        peak_rss_kb_p50: integer(quantileType7(rssVals, 0.5)),
        peak_rss_kb_max: Math.max(...rssVals),
      };
    }

    // Identify Slime primary arm (first variant starting with "slime") vs each rival arm.
    const slimeArm = variantNames.find((v) => v.startsWith("slime")) ?? variantNames[0];
    const pairedComparisons = {};
    for (const rival of variantNames) {
      if (rival === slimeArm) continue;
      const paired = extractPairedBlockRatios(g.rows, slimeArm, rival);
      if (paired.length === 0) continue;
      const ratiosOnly = paired.map((p) => p.ratio);
      const margin = 0.1;
      const boot = bootstrapPairedRatioCI(ratiosOnly, {
        resamples,
        alpha,
        margin, exact: revised,
      });
      const compKey = `${slimeArm}_vs_${rival}`;
      pairedComparisons[compKey] = {
        slime_variant: slimeArm,
        rival_variant: rival,
        ...boot,
        p50_ratio_unpaired: report(
          variantStats[slimeArm].p50_ns / Math.max(variantStats[rival].p50_ns, 1),
          4,
        ),
      };
      rawRatios.set(pairedComparisons[compKey], ratiosOnly);
      if (!revised && g.process_mode === "cold_process") {
        familyHypotheses.push({
          id: `${g.workload_id}|${g.phase}|${g.stratum}|${compKey}`,
          p_value_raw: boot.p_value_raw,
        });
      }
    }

    // Verify balanced position counts across blocks for cold_process.
    const positionCounts = {};
    for (const v of variantNames) positionCounts[v] = {};
    for (const r of g.rows) {
      const pos = String(r.pos_in_block ?? 0);
      positionCounts[r.variant][pos] = (positionCounts[r.variant][pos] ?? 0) + 1;
    }

    summaries.push({
      workload_id: g.workload_id,
      phase: g.phase,
      stratum: g.stratum,
      process_mode: g.process_mode,
      seed: g.seed,
      checksum: expectedChecksum,
      trial_count: g.rows.length,
      variants: variantStats,
      paired_comparisons: pairedComparisons,
      position_balance: positionCounts,
    });
  }

  // Multi-stratum equal-weight geometric mean aggregation per (workload_id, phase, process_mode, comparison).
  const multiStratum = {};
  const byWorkloadPhase = new Map();
  for (const s of summaries) {
    const k = `${s.workload_id}||${s.phase}||${s.process_mode}`;
    let list = byWorkloadPhase.get(k);
    if (!list) {
      list = [];
      byWorkloadPhase.set(k, list);
    }
    list.push(s);
  }
  for (const [k, list] of byWorkloadPhase.entries()) {
    if (list.length <= 1) continue;
    const compKeys = new Set();
    for (const item of list) {
      for (const ck of Object.keys(item.paired_comparisons)) compKeys.add(ck);
    }
    const agg = {};
    for (const ck of compKeys) {
      if (manifest.schema_version >= 3 && list[0].workload_id === "W2_stable_filter") {
        const fractions = new Map();
        for (const item of list) {
          const pct = item.stratum.match(/_pct=(\d+)_pat=/)?.[1];
          const samples = rawRatios.get(item.paired_comparisons[ck]);
          if (!pct || !samples) throw new Error("missing W2 stratum or arm");
          if (!fractions.has(pct)) fractions.set(pct, []);
          fractions.get(pct).push(samples);
        }
        const byFraction = {};
        for (const pct of [0, 1, 10, 50, 90, 99, 100]) {
          const patterns = fractions.get(String(pct));
          const expected = manifest.config.full_strata && pct > 0 && pct < 100 ? 3 : 1;
          if (patterns?.length !== expected) throw new Error(`incomplete W2 fraction ${pct}`);
          byFraction[pct] = patterns[0].map((_, i) => geometricMean(patterns.map((p) => p[i])));
        }
        const blocks = byFraction[0].map((_, i) =>
          geometricMean(Object.values(byFraction).map((samples) => samples[i])),
        );
        agg[ck] = {
          strata_count: list.length,
          fraction_geomeans: Object.fromEntries(Object.entries(byFraction).map(
            ([pct, samples]) => [pct, report(geometricMean(samples), 4)],
          )),
          equal_weight_geomean_ratio: report(geometricMean(blocks), 4),
          paired_blocks: bootstrapPairedRatioCI(blocks, { resamples, alpha, margin: 0.1, exact: revised }),
        };
        continue;
      }
      if (revised) {
        const samples = list.map(item => rawRatios.get(item.paired_comparisons[ck]));
        if (samples.some(s => !s || s.length !== manifest.config.blocks_requested)) {
          throw new Error("unpaired strata in " + k);
        }
        const blocks = samples[0].map((_, i) => geometricMean(samples.map(s => s[i])));
        agg[ck] = {
          strata_count: samples.length,
          equal_weight_geomean_ratio: geometricMean(blocks),
          paired_blocks: bootstrapPairedRatioCI(blocks, { resamples, alpha, margin: 0.1, exact: true }),
        };
        continue;
      }
      const gms = list
        .map((item) => item.paired_comparisons[ck]?.geomean_ratio)
        .filter((x) => Number.isFinite(x));
      if (gms.length === list.length) {
        agg[ck] = {
          strata_count: gms.length,
          equal_weight_geomean_ratio: report(geometricMean(gms), 4),
        };
      }
    }
    multiStratum[k] = agg;
  }

  const holm = revised
    ? correctPrimaryFamily(kernelHypotheses(summaries, multiStratum, manifest.config.full_strata))
    : holmBonferroni(familyHypotheses, alpha);

  return {
    schema_version: revised ? 3 : 2,
    ...(revised ? {
      protocol_id: manifest.protocol_id,
      protocol_sha256: manifest.protocol_sha256,
      primary_family_size: holm.length,
      primary_family_complete: holm.every(row => row.status === "measured"),
      formal_claims: false,
    } : {}),
    contract_revision: manifest.contract_revision,
    run_id: manifest.run_id,
    publishable: manifest.publishable,
    run_class: manifest.run_class,
    git_rev: manifest.provenance?.git?.git_rev ?? null,
    git_tree_sha: manifest.provenance?.git?.git_tree_sha ?? null,
    git_dirty: manifest.provenance?.git?.git_dirty ?? true,
    cli_version: manifest.provenance?.cli?.version ?? null,
    cli_sha256: manifest.provenance?.cli?.sha256 ?? null,
    host_id: manifest.host?.host_id ?? null,
    comparators_available: ["slime", "rust"],
    comparators_unavailable: ["blood"],
    total_trials: trials.length,
    bootstrap_resamples: resamples,
    family_alpha: alpha,
    groups: summaries,
    multi_stratum_aggregates: multiStratum,
    holm_bonferroni_family: holm,
    cranelift_jit_dsp_release: manifest.cranelift_jit_dsp_release ?? null,
  };
}

export function summarizeRunDir(runDir, { outPath = null, resamples = null } = {}) {
  const manifestPath = path.join(runDir, "manifest.json");
  const trialsPath = path.join(runDir, "trials.jsonl");
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const raw = fs.readFileSync(trialsPath);
  if (manifest.schema_version >= 4 &&
      createHash("sha256").update(raw).digest("hex") !== manifest.trials_sha256) {
    throw new Error("trial digest mismatch: raw evidence changed or is incomplete");
  }
  resamples ??= manifest.config?.bootstrap_resamples ?? 10000;
  if (!Number.isSafeInteger(resamples) || resamples < 1) throw new Error("invalid resample count");
  const trials = parseTrialsJsonl(raw.toString("utf8"));
  const summary = summarizeRunData(manifest, trials, { resamples });
  const target = outPath ?? path.join(runDir, "summary.json");
  fs.writeFileSync(target, `${JSON.stringify(summary, null, 2)}\n`);
  return { summary, outPath: target };
}

// CLI entry point
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  let runDir = null;
  let outPath = null;
  let resamples = null;
  let quiet = false;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--out" && i + 1 < args.length) {
      outPath = args[++i];
    } else if (args[i] === "--resamples" && i + 1 < args.length) {
      resamples = Number(args[++i]);
    } else if (args[i] === "--quiet") {
      quiet = true;
    } else if (!args[i].startsWith("-")) {
      runDir = args[i];
    } else {
      console.error(`unknown option: ${args[i]}`);
      process.exit(2);
    }
  }
  if (!runDir) {
    console.error("usage: node bench/summarize_run.mjs <run_dir> [--out path] [--resamples N] [--quiet]");
    process.exit(2);
  }
  const { summary, outPath: written } = summarizeRunDir(runDir, { outPath, resamples });
  if (!quiet) {
    console.log(
      `Regenerated ${written} (${summary.total_trials} raw trials, ${summary.groups.length} groups, publishable=${summary.publishable})`,
    );
    for (const g of summary.groups) {
      if (g.process_mode !== "cold_process") continue;
      const comps = Object.entries(g.paired_comparisons)
        .map(
          ([k, c]) =>
            `${k}: GM=${c.geomean_ratio}x [95% CI ${c.ci95_low}..${c.ci95_high}]`,
        )
        .join(" | ");
      console.log(`  ${g.workload_id} [${g.phase} ${g.stratum}] ${comps}`);
    }
  }
}
