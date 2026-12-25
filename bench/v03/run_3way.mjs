#!/usr/bin/env node
// Three-way balanced 6-permutation benchmark runner & parity verifier for Slime v0.4 Ticket 12.
// Compares Slime vs Rust vs Blood (`ABC`, `ACB`, `BAC`, `BCA`, `CAB`, `CBA` Latin-complete blocks).
// Leaves all existing v0.3 two-way runners, contracts, manifests, and replay archives untouched.

import { execFileSync, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import { finished } from "node:stream/promises";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import {
  balancedBlockOrder,
  blockCycleLength,
  bootstrapPairedRatioCI,
  extractPairedBlockRatios,
  geometricMean,
  holmBonferroni,
  summarizeSeries,
} from "../lib/stats.mjs";
import {
  inspectGitProvenance,
  prepareRunDirectory,
  resolveTargetCpuInfo,
  sha256File,
} from "../lib/provenance.mjs";
import {
  oracleW1JsonlLog,
  oracleW2StableFilter,
  oracleW3Particles,
  oracleW4Legacy,
  oracleW4OrderPolicy,
  oracleW4ParseAndDecide,
  oracleW6Dijkstra,
} from "./oracles/oracles.mjs";
import { parserCases, parserWorkloads, verifyParserInputs } from "./w4_inputs.mjs";
import { developmentGraphs } from "./fixtures/w6_development.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..", "..");
const bloodRoot = path.join(__dirname, "blood");

function parseArgs(argv) {
  const opts = {
    pilot: false,
    blocks: null,
    warmup: null,
    fullStrata: false,
    resamples: 10000,
    timeoutMs: 60_000,
    slimeBin: path.join(repoRoot, "target", "release", "slime"),
    bloodBin: fs.existsSync("/tmp/blood-toolchain/v0.0.22-macos-arm64/blood")
      ? "/tmp/blood-toolchain/v0.0.22-macos-arm64/blood"
      : "blood",
    bloodDbRoot: path.join(os.tmpdir(), "blood-dbs"),
    targetCpu: null,
    workloads: ["w1", "w2", "w3", "w4", "w6", "w10"],
    wasmSizes: true,
    outDir: null,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--pilot") opts.pilot = true;
    else if (a === "--full-strata") opts.fullStrata = true;
    else if (a === "--no-wasm-sizes") opts.wasmSizes = false;
    else if (a === "--blocks" && i + 1 < argv.length) opts.blocks = Number(argv[++i]);
    else if (a === "--warmup" && i + 1 < argv.length) opts.warmup = Number(argv[++i]);
    else if (a === "--resamples" && i + 1 < argv.length) opts.resamples = Number(argv[++i]);
    else if (a === "--slime-bin" && i + 1 < argv.length) opts.slimeBin = path.resolve(argv[++i]);
    else if (a === "--blood-bin" && i + 1 < argv.length) opts.bloodBin = argv[++i];
    else if (a === "--blood-db-root" && i + 1 < argv.length) opts.bloodDbRoot = path.resolve(argv[++i]);
    else if (a === "--target-cpu" && i + 1 < argv.length) opts.targetCpu = argv[++i];
    else if (a === "--workloads" && i + 1 < argv.length) {
      opts.workloads = argv[++i].split(",").map((s) => s.trim().toLowerCase()).filter(Boolean);
    } else if (a === "--out-dir" && i + 1 < argv.length) opts.outDir = argv[++i];
    else if (a === "--help" || a === "-h") {
      console.log(
        "Usage: node bench/v03/run_3way.mjs [--pilot] [--blocks N] [--warmup N] [--full-strata] " +
          "[--workloads w1,w2,w3,w4,w6,w10] [--slime-bin PATH] [--blood-bin PATH] " +
          "[--blood-db-root DIR] [--target-cpu CPU] [--no-wasm-sizes] [--out-dir DIR]",
      );
      process.exit(0);
    } else {
      throw new Error(`unknown option: ${a}`);
    }
  }
  opts.blocks ??= opts.pilot ? 2 : 6;
  opts.warmup ??= opts.pilot ? 1 : 2;
  if (!Number.isInteger(opts.blocks) || opts.blocks < 2) {
    throw new Error(`--blocks must be an integer >= 2, got ${opts.blocks}`);
  }
  if (!Number.isInteger(opts.warmup) || opts.warmup < 0) {
    throw new Error(`--warmup must be an integer >= 0, got ${opts.warmup}`);
  }
  return opts;
}

function defaultTargetCpu() {
  if (process.arch === "x64") return "x86-64";
  if (process.platform === "darwin" && process.arch === "arm64") return "apple-m1";
  return "generic";
}

function execStrict(cmd, args, { cwd = repoRoot, env = process.env, timeoutMs = 120_000 } = {}) {
  const res = spawnSync(cmd, args, {
    cwd,
    env,
    encoding: "utf8",
    timeout: timeoutMs,
    killSignal: "SIGKILL",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (res.error?.code === "ETIMEDOUT" || res.signal === "SIGKILL") {
    throw new Error(`timeout (${timeoutMs}ms): ${cmd} ${args.join(" ")}`);
  }
  if (res.status !== 0) {
    throw new Error(`command failed (${res.status}): ${cmd} ${args.join(" ")}\n${res.stderr || res.stdout}`);
  }
  return res.stdout;
}

function tryVersion(cmd, args = ["--version"], env = process.env) {
  const res = spawnSync(cmd, args, { encoding: "utf8", env });
  return res.status === 0 ? res.stdout.trim().split("\n")[0] : null;
}

function parseHarnessLine(exe, args, timeoutMs, { allowZeroNs = false } = {}) {
  const line = execStrict(exe, args, { timeoutMs }).trim();
  const [chkStr, nsStr, rssStr, extra] = line.split(/\s+/);
  const rssBytes = Number(rssStr) * 1024;
  const ns = Number(nsStr);
  if (extra !== undefined || !/^-?\d+$/.test(chkStr) ||
      !Number.isSafeInteger(ns) || (allowZeroNs ? ns < 0 : ns <= 0) ||
      !Number.isSafeInteger(rssBytes) || rssBytes < 0) {
    throw new Error(`invalid harness output from ${exe} ${args.join(" ")}: ${line}`);
  }
  return { checksum: chkStr, elapsed_ns: ns, peak_rss_bytes: rssBytes };
}

function findWasmLd() {
  for (const cand of [
    process.env.BLOOD_WASM_LD,
    "/opt/homebrew/opt/lld/bin/wasm-ld",
    "/opt/homebrew/opt/llvm/bin/wasm-ld",
    "/usr/bin/wasm-ld",
  ]) {
    if (cand && fs.existsSync(cand)) return cand;
  }
  return tryVersion("which", ["wasm-ld"]) || null;
}

function run3WayBlock({
  trialStream,
  meta,
  exe,
  buildArgs,
  workloadId,
  phase,
  stratum,
  variants,
  seed,
  altBuildArgs,
  expectedChecksum,
  altExpectedChecksum,
  blocks,
  warmup,
  timeoutMs,
}) {
  if (variants.length !== 3) {
    throw new Error(`expected 3 variants for 6-permutation block, got ${variants.length}`);
  }
  const cycle = blockCycleLength(3);
  if (cycle !== 6) throw new Error(`unexpected cycle length ${cycle}`);

  // Pre-timing oracle & cross-language parity check on primary and alternate seeds.
  for (const v of variants) {
    const rec = parseHarnessLine(exe, buildArgs(v), timeoutMs, { allowZeroNs: true });
    if (rec.checksum !== String(expectedChecksum)) {
      throw new Error(
        `PARITY_MISMATCH ${workloadId}/${phase}/${stratum}/${v}: got ${rec.checksum} != oracle ${expectedChecksum}`,
      );
    }
  }
  if (altBuildArgs && altExpectedChecksum !== undefined) {
    for (const v of variants) {
      const rec = parseHarnessLine(exe, altBuildArgs(v), timeoutMs, { allowZeroNs: true });
      if (rec.checksum !== String(altExpectedChecksum)) {
        throw new Error(
          `PARITY_MISMATCH_ALT ${workloadId}/${phase}/${stratum}/${v}: got ${rec.checksum} != oracle ${altExpectedChecksum}`,
        );
      }
    }
  }

  for (let w = 0; w < warmup * cycle; w++) {
    const perm = balancedBlockOrder(variants, w);
    for (const v of perm) {
      const rec = parseHarnessLine(exe, buildArgs(v), timeoutMs, { allowZeroNs: true });
      if (rec.checksum !== String(expectedChecksum)) {
        throw new Error(`WARMUP_DRIFT ${workloadId}/${phase}/${stratum}/${v}`);
      }
    }
  }

  const groupRows = [];
  for (let b = 0; b < blocks; b++) {
    for (let p = 0; p < cycle; p++) {
      const globalPerm = b * cycle + p;
      const perm = balancedBlockOrder(variants, globalPerm);
      for (let pos = 0; pos < perm.length; pos++) {
        const v = perm[pos];
        const rec = parseHarnessLine(exe, buildArgs(v), timeoutMs);
        if (rec.checksum !== String(expectedChecksum)) {
          throw new Error(`TRIAL_DRIFT ${workloadId}/${phase}/${stratum}/${v}`);
        }
        const row = {
          contract_revision: meta.protocol_id,
          run_id: meta.run_id,
          host_id: meta.host_id,
          workload_id: workloadId,
          phase,
          stratum,
          seed,
          block_idx: b,
          perm_idx: p,
          order_perm: perm,
          pos_in_block: pos,
          variant: v,
          process_mode: "cold_process",
          status: "ok",
          checksum: rec.checksum,
          elapsed_ns: rec.elapsed_ns,
          peak_rss_bytes: rec.peak_rss_bytes,
          timestamp_ns: Number(process.hrtime.bigint()),
        };
        trialStream.write(`${JSON.stringify(row)}\n`);
        groupRows.push(row);
      }
    }
  }
  return groupRows;
}

function summarize3WayGroups(allGroups, resamples) {
  const summaries = [];
  const holmInputs = [];
  for (const g of allGroups) {
    const byVar = new Map();
    for (const row of g.rows) {
      if (!byVar.has(row.variant)) byVar.set(row.variant, []);
      byVar.get(row.variant).push(row.elapsed_ns);
    }
    const variantStats = {};
    for (const [v, samples] of byVar.entries()) {
      variantStats[v] = summarizeSeries(samples);
    }
    const [slimeVar, rustVar, bloodVar] = g.variants;
    const pairs = {};
    for (const [lhs, rhs] of [[slimeVar, rustVar], [slimeVar, bloodVar], [bloodVar, rustVar]]) {
      const paired = extractPairedBlockRatios(g.rows, lhs, rhs);
      const boot = bootstrapPairedRatioCI(paired.map((x) => x.ratio), { resamples, margin: 0.1 });
      const key = `${lhs}_vs_${rhs}`;
      pairs[key] = { lhs, rhs, ...boot };
      if (g.primary && lhs === slimeVar) {
        holmInputs.push({ id: `${g.workloadId}|${g.phase}|${g.stratum}|${key}`, p_value_raw: boot.p_value_raw });
      }
    }
    summaries.push({
      workload_id: g.workloadId,
      phase: g.phase,
      stratum: g.stratum,
      variants: variantStats,
      checksum: g.rows[0].checksum,
      paired_comparisons: pairs,
    });
  }
  return { groups: summaries, holm: holmBonferroni(holmInputs, 0.05) };
}

function encodeW6Binary(graph) {
  const eCount = graph.edges.length;
  const buf = Buffer.alloc(12 + eCount * 16);
  buf.writeUInt32LE(graph.v_count, 0);
  buf.writeUInt32LE(graph.source, 4);
  buf.writeUInt32LE(eCount, 8);
  for (let i = 0; i < eCount; i++) {
    const [u, v, w] = graph.edges[i];
    const off = 12 + i * 16;
    buf.writeUInt32LE(u, off);
    buf.writeUInt32LE(v, off + 4);
    buf.writeBigInt64LE(BigInt(w), off + 8);
  }
  return buf;
}

function buildBloodPkg(bloodBin, dbRoot, pkgName, buildTmp, bloodEnv, { emitExe = false, wasm = false } = {}) {
  const pkgDir = path.join(bloodRoot, pkgName);
  const dbDir = path.join(dbRoot, pkgName);
  fs.mkdirSync(dbRoot, { recursive: true });
  fs.rmSync(dbDir, { recursive: true, force: true });
  const t0 = performance.now();
  execStrict(bloodBin, ["--db", dbDir, "load", pkgDir], { env: bloodEnv });
  const loadMs = Math.round(performance.now() - t0);
  const t1 = performance.now();
  execStrict(bloodBin, ["--db", dbDir, "check", pkgDir], { env: bloodEnv });
  const checkMs = Math.round(performance.now() - t1);

  const out = { load_ms: loadMs, check_ms: checkMs };
  if (emitExe) {
    const exePath = path.join(buildTmp, `blood_${pkgName}`);
    const t2 = performance.now();
    execStrict(bloodBin, ["--db", dbDir, "build", "--release", "--opt", "3", "-o", exePath], {
      cwd: pkgDir,
      env: bloodEnv,
    });
    out.build_exe_ms = Math.round(performance.now() - t2);
    out.exe_path = exePath;
    out.exe_bytes = fs.statSync(exePath).size;
  } else {
    const bloodInc = path.join(buildTmp, "blood_inc");
    fs.mkdirSync(bloodInc, { recursive: true });
    const libPath = path.join(buildTmp, `libblood_${pkgName}.a`);
    const hdrPath = path.join(bloodInc, `blood_${pkgName}.h`);
    const t2 = performance.now();
    execStrict(
      bloodBin,
      ["--db", dbDir, "build", "--release", "--opt", "3", "--emit", "staticlib", "--emit-header", hdrPath, "-o", libPath],
      { cwd: pkgDir, env: bloodEnv },
    );
    out.build_staticlib_ms = Math.round(performance.now() - t2);
    out.lib_path = libPath;
    out.header_path = hdrPath;
    out.staticlib_bytes = fs.statSync(libPath).size;
  }

  if (wasm) {
    const wasmLd = findWasmLd();
    const clangBin = fs.existsSync("/opt/homebrew/opt/llvm/bin/clang")
      ? "/opt/homebrew/opt/llvm/bin/clang"
      : "clang";
    if (wasmLd) {
      const wasmPath = path.join(buildTmp, `blood_${pkgName}.wasm`);
      execStrict(
        bloodBin,
        [
          "--db", dbDir, "build", "--release", "--opt", "3",
          "--emit", "cdylib", "--target", "wasm32-unknown-unknown",
          "-o", wasmPath,
        ],
        {
          cwd: pkgDir,
          env: { ...bloodEnv, BLOOD_CC: clangBin, BLOOD_WASM_LD: wasmLd },
        },
      );
      const bytes = fs.readFileSync(wasmPath);
      out.wasm_bytes = bytes.length;
      out.wasm_gzip9_bytes = gzipSync(bytes, { level: 9 }).length;
    } else {
      out.wasm_bytes = null;
      out.wasm_note = "wasm-ld not found";
    }
  }
  return out;
}

function measureSlimeWasm(slimeBin, srcPath, buildTmp, name) {
  const wdir = path.join(buildTmp, `slime_wasm_${name}`);
  fs.mkdirSync(wdir, { recursive: true });
  execStrict(slimeBin, ["build", srcPath, "--lib", "--target", "web", "--release", "--out", wdir]);
  const stem = path.basename(srcPath, ".slime");
  const wasmPath = path.join(wdir, `${stem}.wasm`);
  const bytes = fs.readFileSync(wasmPath);
  return { raw_bytes: bytes.length, gzip9_bytes: gzipSync(bytes, { level: 9 }).length };
}

function verifyBloodW1(exePath) {
  const samplePath = path.join(__dirname, "fixtures", "w1_dev_sample.jsonl");
  const sampleText = fs.readFileSync(samplePath, "utf8");
  const oracle = oracleW1JsonlLog(sampleText, { minLevel: 2, bucketMs: 1000 });
  const gotSummary = JSON.parse(execStrict(exePath, ["--summary-only", samplePath]));
  const summaryEq =
    gotSummary.matched_count === oracle.matched_count &&
    gotSummary.error_count === oracle.error_count &&
    JSON.stringify(gotSummary.bins) === JSON.stringify(oracle.bins) &&
    JSON.stringify(gotSummary.errors) === JSON.stringify(oracle.errors);
  if (!summaryEq) {
    throw new Error(`W1 Blood mismatch: got=${JSON.stringify(gotSummary)} oracle=${JSON.stringify(oracle)}`);
  }
  // Check streaming output order and exact fields before EOF, and BrokenPipe exit 0.
  const rowsOut = execStrict(exePath, [samplePath]).trim().split("\n").map((l) => JSON.parse(l));
  if (rowsOut.length !== oracle.matched_count) {
    throw new Error(`W1 streaming row count mismatch: ${rowsOut.length} != ${oracle.matched_count}`);
  }
  const pipeRes = spawnSync("sh", ["-c", `yes '{"ts_ms":1000,"level":"ERROR","component":"x","msg":"y"}' | "${exePath}" | head -n 5`], {
    encoding: "utf8",
  });
  const pipeRows = pipeRes.stdout.trim().split("\n").filter(Boolean);
  if (pipeRes.status !== 0 || pipeRows.length !== 5) {
    throw new Error(`W1 SIGPIPE check failed: rc=${pipeRes.status} rows=${pipeRows.length}`);
  }
  return {
    parity: "exact",
    matched_count: gotSummary.matched_count,
    error_count: gotSummary.error_count,
    bins: gotSummary.bins,
    errors: gotSummary.errors,
    oracle_digest: oracle.digest,
    sigpipe_clean: true,
    exe_bytes: fs.statSync(exePath).size,
  };
}

function verifyBloodW4EdgeCases(exePath, buildTmp) {
  const max = 9223372036854775807n;
  const edgeInputs = [
    ["", []],
    ["0,1\r\n1,5\n2,3\n0,-1\n18446744073709551615,7", [-1, 5, 6]],
    ["0,-9223372036854775808\n0,-0", [1]],
    ["0,1\r\n1,x\n2,3,4\n-1,12\n2,2", []],
    [`1,${max}\n1,2\n0,${max}\n0,2\n0,9`, [0]],
    ["0,0\n1,0\n0,1", [max, 1]],
    ["\n", []], ["oops", []], ["a,x,y", []], ["\xff,1", []], ["0,1\r", []],
    ["1,-", []], ["1,", []], [",2", []], ["18446744073709551616,0", []],
    ["1,9223372036854775808", []], ["1,-9223372036854775809", []], ["0".repeat(65), []],
  ];
  let checked = 0;
  for (let i = 0; i < edgeInputs.length; i++) {
    const [text, old] = edgeInputs[i];
    const csv = Buffer.from(text, "latin1");
    const prior = Buffer.alloc(old.length * 8);
    old.forEach((v, j) => prior.writeBigInt64LE(BigInt(v), j * 8));
    const expected = oracleW4ParseAndDecide(csv, prior);
    const csvPath = path.join(buildTmp, `w4_edge_${i}.csv`);
    const binPath = path.join(buildTmp, `w4_edge_${i}.bin`);
    fs.writeFileSync(csvPath, csv);
    fs.writeFileSync(binPath, prior);
    for (const arm of ["slime_native", "rust_native", "blood_native"]) {
      const got = JSON.parse(execStrict(exePath, ["verify_parse_tuple", arm, csvPath, binPath]));
      if (got.tuple.join(",") !== expected.tuple.join(",") ||
          got.first_error.join(",") !== expected.first_error.join(",")) {
        throw new Error(`W4 edge ${i} mismatch on ${arm}: got=${JSON.stringify(got)} exp=${JSON.stringify(expected)}`);
      }
    }
    checked++;
  }
  return checked;
}

function verifyBloodW6(exePath, buildTmp) {
  const devJson = JSON.parse(fs.readFileSync(path.join(__dirname, "fixtures", "w6_dev_graphs.json"), "utf8"));
  const results = [];
  for (const [idx, g] of devJson.graphs.entries()) {
    const oracle = oracleW6Dijkstra(g.v_count, g.edges, g.source);
    const binPath = path.join(buildTmp, `w6_smoke_${idx}.bin`);
    fs.writeFileSync(binPath, encodeW6Binary(g));
    const got = JSON.parse(execStrict(exePath, ["verify_solve", binPath]));
    if (got.reachable !== oracle.reachable ||
        got.unreachable !== oracle.unreachable ||
        got.overflow_detected !== oracle.overflow_detected ||
        got.checksum !== oracle.checksum) {
      throw new Error(`W6 smoke ${g.family} mismatch: got=${JSON.stringify(got)} oracle=${JSON.stringify(oracle)}`);
    }
    results.push({ suite: "w6_dev_graphs.json", family: g.family, v: g.v_count, e: g.edges.length, elapsed_ns: got.elapsed_ns, checksum: got.checksum });
  }
  let devCount = 0;
  for (const g of developmentGraphs()) {
    const oracle = oracleW6Dijkstra(g.v_count, g.edges, g.source);
    const binPath = path.join(buildTmp, `w6_dev_${devCount}.bin`);
    fs.writeFileSync(binPath, encodeW6Binary(g));
    const got = JSON.parse(execStrict(exePath, ["verify_solve", binPath]));
    if (got.reachable !== oracle.reachable ||
        got.unreachable !== oracle.unreachable ||
        got.overflow_detected !== oracle.overflow_detected ||
        got.checksum !== oracle.checksum) {
      throw new Error(`W6 dev ${g.family}/${g.seed} mismatch: got=${JSON.stringify(got)} oracle=${JSON.stringify(oracle)}`);
    }
    if (devCount < 5) {
      results.push({ suite: "w6_development.mjs", family: g.family, seed: g.seed, v: g.v_count, e: g.edges.length, elapsed_ns: got.elapsed_ns, checksum: got.checksum });
    }
    devCount++;
  }
  return { parity: "exact", smoke_graphs: devJson.graphs.length, dev_graphs: devCount, samples: results };
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const targetCpu = opts.targetCpu ?? defaultTargetCpu();
  const resolvedCpuInfo = resolveTargetCpuInfo(targetCpu, repoRoot);
  const bloodEnv = { ...process.env, BLOOD_CPU: targetCpu };
  const tsStamp = new Date().toISOString().replace(/[-:]/g, "").replace(/\.\d+Z$/, "Z");
  const outDir = prepareRunDirectory(
    opts.outDir ?? path.join(os.tmpdir(), "slime_v04_3way", tsStamp),
    [repoRoot],
  );
  const buildTmp = path.join(outDir, "build");
  fs.mkdirSync(buildTmp, { recursive: true });
  const bloodInc = path.join(buildTmp, "blood_inc");
  fs.mkdirSync(bloodInc, { recursive: true });

  const git = inspectGitProvenance(repoRoot);
  const slimeVersion = tryVersion(opts.slimeBin);
  const bloodVersion = tryVersion(opts.bloodBin, ["--version"], bloodEnv);
  if (!slimeVersion) throw new Error(`slime CLI not executable at ${opts.slimeBin}`);
  if (!bloodVersion) throw new Error(`blood CLI not executable at ${opts.bloodBin}`);

  const rustFlags = ["--crate-type=staticlib", "-C", "opt-level=3", "-C", "overflow-checks=on", "-C", `target-cpu=${targetCpu}`];
  const clangCpuFlag = process.arch === "x64" ? `-march=${targetCpu}` : `-mcpu=${targetCpu}`;
  const clangFlags = ["-std=c11", "-O2", "-ffp-contract=off", clangCpuFlag, "-Wall", "-Wextra", "-Werror"];
  const runId = `${tsStamp}-${git.git_rev_short}`;
  const hostId = `${os.platform()}-${os.arch()}-${(os.cpus()[0]?.model ?? "unknown").toLowerCase().replace(/[^a-z0-9]+/g, "").slice(0, 18)}`;

  const meta = {
    protocol_id: "v0.4-3way-pilot",
    run_id: runId,
    host_id: hostId,
  };
  const trialsPath = path.join(outDir, "trials.jsonl");
  const trialStream = fs.createWriteStream(trialsPath, { encoding: "utf8" });
  const allGroups = [];
  const bloodBuilds = {};
  const byteSizes = { blood_wasm: {}, slime_wasm: {}, blood_staticlib_bytes: {} };
  let w1Result = null;
  let w6Result = null;
  let w4EdgeCount = null;
  let w3FieldParityWords = null;
  let w10ZeroAllocs = null;

  const needRustV03 = opts.workloads.some((w) => ["w2", "w3", "w4"].includes(w));
  const rustV03Lib = path.join(buildTmp, "libv03_rust.a");
  if (needRustV03) {
    execStrict("rustc", [...rustFlags, path.join(__dirname, "rust", "v03_benches.rs"), "-o", rustV03Lib]);
  }
  const rustLegacyLib = path.join(buildTmp, "librust_legacy.a");
  if (opts.workloads.includes("w10")) {
    execStrict("rustc", [...rustFlags, path.join(repoRoot, "bench", "rust", "benches.rs"), "-o", rustLegacyLib]);
  }

  function link3Way(macro, slimeSrc, rustLib, bloodPkgName, outName) {
    execStrict(opts.slimeBin, ["build", slimeSrc, "--lib", "--target", "c", "--target-cpu", targetCpu, "--release", "--out", buildTmp]);
    const stem = path.basename(slimeSrc, ".slime");
    const slimeObj = path.join(buildTmp, `lib${stem}.o`);
    const exe = path.join(buildTmp, outName);
    execStrict("clang", [
      ...clangFlags, `-D${macro}`, "-I", buildTmp, "-I", bloodInc,
      path.join(bloodRoot, "harness_3way.c"),
      slimeObj, rustLib, path.join(buildTmp, `libblood_${bloodPkgName}.a`),
      "-lm", "-lpthread", "-ldl", "-o", exe,
    ]);
    return exe;
  }

  try {
    if (opts.workloads.includes("w1")) {
      process.stdout.write("[w1] Building & verifying Blood streaming JSONL CLI ... ");
      bloodBuilds.w1 = buildBloodPkg(opts.bloodBin, opts.bloodDbRoot, "w1_stream_log", buildTmp, bloodEnv, { emitExe: true });
      w1Result = verifyBloodW1(bloodBuilds.w1.exe_path);
      console.log(`OK digest=${w1Result.oracle_digest.slice(0, 12)} exe=${w1Result.exe_bytes} B`);
    }

    if (opts.workloads.includes("w3")) {
      process.stdout.write("[w3] Building Slime + Rust + Blood ... ");
      bloodBuilds.w3 = buildBloodPkg(opts.bloodBin, opts.bloodDbRoot, "w3_particles", buildTmp, bloodEnv, { wasm: opts.wasmSizes });
      byteSizes.blood_staticlib_bytes.w3 = bloodBuilds.w3.staticlib_bytes;
      if (opts.wasmSizes) {
        byteSizes.blood_wasm.w3 = { raw_bytes: bloodBuilds.w3.wasm_bytes, gzip9_bytes: bloodBuilds.w3.wasm_gzip9_bytes };
        byteSizes.slime_wasm.w3 = measureSlimeWasm(opts.slimeBin, path.join(__dirname, "slime", "w3_particles.slime"), buildTmp, "w3");
      }
      const exe = link3Way("V04_W3", path.join(__dirname, "slime", "w3_particles.slime"), rustV03Lib, "w3_particles", "harness_3way_w3");
      console.log("OK");

      // Exact IEEE-754 bit parity check on N=1024, ticks=10, seed=1234567 vs independent JS Float32 oracle.
      const parityPath = path.join(buildTmp, "w3_blood_bits.bin");
      const bitBuf = spawnSync(exe, ["field_bits", "blood_soa", "1024", "10", "1234567"], { maxBuffer: 16 * 1024 * 1024 });
      if (bitBuf.status !== 0) throw new Error(`w3 field_bits failed: ${bitBuf.stderr?.toString()}`);
      fs.writeFileSync(parityPath, bitBuf.stdout);
      w3FieldParityWords = bitBuf.stdout.length / 4;
      if (w3FieldParityWords !== 1024 * 5) throw new Error(`unexpected w3 word count ${w3FieldParityWords}`);
      {
        const f32 = Math.fround;
        const xs = (s) => { s >>>= 0; s = (s ^ ((s << 13) >>> 0)) >>> 0; s = (s ^ (s >>> 17)) >>> 0; return (s ^ ((s << 5) >>> 0)) >>> 0; };
        const uf = (s) => f32(f32(s & 65535) * f32(1 / 65536));
        let rng = 1234567 >>> 0;
        const px = new Float32Array(1024), py = new Float32Array(1024);
        const vx = new Float32Array(1024), vy = new Float32Array(1024), lf = new Float32Array(1024);
        for (let i = 0; i < 1024; i++) {
          rng = xs(rng); px[i] = f32(uf(rng) * f32(1000));
          rng = xs(rng); py[i] = f32(uf(rng) * f32(1000));
          rng = xs(rng); vx[i] = f32(f32(uf(rng) - f32(0.5)) * f32(120));
          rng = xs(rng); vy[i] = f32(f32(uf(rng) - f32(0.5)) * f32(120));
          lf[i] = f32(10);
        }
        const dt = f32(0.016), gdt = f32(f32(-9.81) * dt);
        for (let t = 0; t < 10; t++) {
          for (let i = 0; i < 1024; i++) {
            let xvx = vx[i], xvy = f32(vy[i] + gdt);
            let xpx = f32(px[i] + f32(xvx * dt)), xpy = f32(py[i] + f32(xvy * dt));
            if (xpx < 0) { xpx = f32(-xpx); xvx = f32(-xvx); }
            if (xpx > 1000) { xpx = f32(f32(2000) - xpx); xvx = f32(-xvx); }
            if (xpy < 0) { xpy = f32(-xpy); xvy = f32(-xvy); }
            if (xpy > 1000) { xpy = f32(f32(2000) - xpy); xvy = f32(-xvy); }
            px[i] = xpx; py[i] = xpy; vx[i] = xvx; vy[i] = xvy; lf[i] = f32(lf[i] - dt);
          }
        }
        const expectedBuf = Buffer.alloc(1024 * 5 * 4);
        for (let i = 0; i < 1024; i++) {
          expectedBuf.writeFloatLE(px[i], i * 20);
          expectedBuf.writeFloatLE(py[i], i * 20 + 4);
          expectedBuf.writeFloatLE(vx[i], i * 20 + 8);
          expectedBuf.writeFloatLE(vy[i], i * 20 + 12);
          expectedBuf.writeFloatLE(lf[i], i * 20 + 16);
        }
        for (let w = 0; w < w3FieldParityWords; w++) {
          const gotW = bitBuf.stdout.readUInt32LE(w * 4);
          const expW = expectedBuf.readUInt32LE(w * 4);
          if (gotW !== expW) {
            throw new Error(`W3_FIELD_BITS_MISMATCH at word ${w} (row ${Math.floor(w / 5)} field ${w % 5}): blood=0x${gotW.toString(16)} oracle=0x${expW.toString(16)}`);
          }
        }
      }

      const sizes = opts.fullStrata ? [63, 64, 65, 1023, 1024, 16384, 100000] : [100000];
      for (const n of sizes) {
        const oMain = oracleW3Particles(n, 40, 1234567);
        const oAlt = oracleW3Particles(n, 5, 9876543);
        const configs = [
          { workloadId: "W3_particles_scalar_3way", phase: "combined_full", variants: ["slime_soa", "rust_scalar_soa", "blood_soa"], primary: n === 100000 },
          { workloadId: "W3_particles_scalar_3way", phase: "update_only", variants: ["slime_soa", "rust_scalar_soa", "blood_soa"], primary: n === 100000 },
          { workloadId: "W3_particles_aos_3way", phase: "combined_full", variants: ["slime_soa", "rust_aos", "blood_aos"], primary: false },
          { workloadId: "W3_particles_id_3way", phase: "combined_full", variants: ["slime_soa", "rust_id_soa", "blood_id_soa"], primary: false },
        ];
        for (const c of configs) {
          const stratum = `n=${n}_ticks=40`;
          process.stdout.write(`  [w3] ${c.workloadId}/${c.phase} (${stratum}) ... `);
          const rows = run3WayBlock({
            trialStream, meta, exe,
            workloadId: c.workloadId, phase: c.phase, stratum, variants: c.variants, seed: 1234567,
            buildArgs: (v) => [c.phase, v, String(n), "40", "1234567"],
            altBuildArgs: (v) => [c.phase, v, String(n), "5", "9876543"],
            expectedChecksum: oMain.checksum, altExpectedChecksum: oAlt.checksum,
            blocks: opts.blocks, warmup: opts.warmup, timeoutMs: opts.timeoutMs,
          });
          allGroups.push({ ...c, stratum, rows });
          console.log(`OK chk=${oMain.checksum}`);
        }
      }
    }

    if (opts.workloads.includes("w2")) {
      process.stdout.write("[w2] Building Slime + Rust + Blood ... ");
      bloodBuilds.w2 = buildBloodPkg(opts.bloodBin, opts.bloodDbRoot, "w2_stable_filter", buildTmp, bloodEnv, { wasm: opts.wasmSizes });
      byteSizes.blood_staticlib_bytes.w2 = bloodBuilds.w2.staticlib_bytes;
      if (opts.wasmSizes) {
        byteSizes.blood_wasm.w2 = { raw_bytes: bloodBuilds.w2.wasm_bytes, gzip9_bytes: bloodBuilds.w2.wasm_gzip9_bytes };
        byteSizes.slime_wasm.w2 = measureSlimeWasm(opts.slimeBin, path.join(__dirname, "slime", "w2_stable_filter.slime"), buildTmp, "w2");
      }
      const exe = link3Way("V04_W2", path.join(__dirname, "slime", "w2_stable_filter.slime"), rustV03Lib, "w2_stable_filter", "harness_3way_w2");
      console.log("OK");

      const w2 = JSON.parse(fs.readFileSync(path.join(__dirname, "contracts", "w2_stable_filter.json"), "utf8"));
      const pctList = opts.fullStrata ? w2.survival_pct_strata : [0, 50, 100];
      for (const pct of pctList) {
        const patterns = opts.fullStrata ? w2.patterns_by_survival_pct[pct] : w2.patterns_by_survival_pct[pct].slice(0, 1);
        for (const pat of patterns) {
          const oMain = oracleW2StableFilter(50000, pct, pat.id, 424242);
          const oAlt = oracleW2StableFilter(503, pct, pat.id, 77777);
          const stratum = `n=50000_pct=${pct}_pat=${pat.name}`;
          for (const hv of ["slime_soa", "rust_handle_soa", "blood_handle_soa"]) {
            const hrec = parseHarnessLine(exe, ["verify_handles", hv, "50000", String(pct), String(pat.id), "424242"], opts.timeoutMs, { allowZeroNs: true });
            if (hrec.checksum !== oMain.handle_checksum) {
              throw new Error(`W2_HANDLE_MISMATCH ${hv} ${stratum}: ${hrec.checksum} != ${oMain.handle_checksum}`);
            }
          }
          for (const [label, variants, primary] of [
            ["W2_scalar_3way", ["slime_soa", "rust_scalar_soa", "blood_scalar_soa"], !opts.fullStrata && pct === 50],
            ["W2_handle_3way", ["slime_soa", "rust_handle_soa", "blood_handle_soa"], false],
          ]) {
            process.stdout.write(`  [w2] ${label}/predicate_and_compact (${stratum}) ... `);
            const rows = run3WayBlock({
              trialStream, meta, exe,
              workloadId: label, phase: "predicate_and_compact", stratum, variants, seed: 424242,
              buildArgs: (v) => ["predicate_and_compact", v, "50000", String(pct), String(pat.id), "424242"],
              altBuildArgs: (v) => ["predicate_and_compact", v, "503", String(pct), String(pat.id), "77777"],
              expectedChecksum: oMain.plain_checksum, altExpectedChecksum: oAlt.plain_checksum,
              blocks: opts.blocks, warmup: opts.warmup, timeoutMs: opts.timeoutMs,
            });
            allGroups.push({ workloadId: label, phase: "predicate_and_compact", stratum, variants, primary, rows });
            console.log(`OK chk=${oMain.plain_checksum} handles=VERIFIED`);
          }
        }
      }
    }

    if (opts.workloads.includes("w4")) {
      process.stdout.write("[w4] Building Slime + Rust + Blood ... ");
      bloodBuilds.w4 = buildBloodPkg(opts.bloodBin, opts.bloodDbRoot, "w4_order_policy", buildTmp, bloodEnv, { wasm: opts.wasmSizes });
      byteSizes.blood_staticlib_bytes.w4 = bloodBuilds.w4.staticlib_bytes;
      if (opts.wasmSizes) {
        byteSizes.blood_wasm.w4 = { raw_bytes: bloodBuilds.w4.wasm_bytes, gzip9_bytes: bloodBuilds.w4.wasm_gzip9_bytes };
        byteSizes.slime_wasm.w4 = measureSlimeWasm(opts.slimeBin, path.join(__dirname, "slime", "w4_order_policy.slime"), buildTmp, "w4");
      }
      const exe = link3Way("V04_W4", path.join(__dirname, "slime", "w4_order_policy.slime"), rustV03Lib, "w4_order_policy", "harness_3way_w4");
      console.log("OK");

      w4EdgeCount = verifyBloodW4EdgeCases(exe, buildTmp);
      const cases = parserCases();
      const threeWayCases = cases.map((c) => ({ ...c, variants: ["slime_native", "rust_native", "blood_native"] }));
      verifyParserInputs(buildTmp, threeWayCases, (args) => execStrict(exe, args, { timeoutMs: opts.timeoutMs }));
      for (const wl of parserWorkloads(buildTmp, threeWayCases)) {
        process.stdout.write(`  [w4] parse_and_decide (${wl.stratum}) ... `);
        const rows = run3WayBlock({
          trialStream, meta, exe,
          workloadId: wl.workloadId, phase: wl.phase, stratum: wl.stratum,
          variants: wl.variants, seed: wl.seed,
          buildArgs: wl.buildArgs, altBuildArgs: wl.altBuildArgs,
          expectedChecksum: wl.expectedOracleChecksum, altExpectedChecksum: wl.altExpectedOracleChecksum,
          blocks: opts.blocks, warmup: opts.warmup, timeoutMs: opts.timeoutMs,
        });
        allGroups.push({ workloadId: wl.workloadId, phase: wl.phase, stratum: wl.stratum, variants: wl.variants, primary: true, rows });
        console.log(`OK chk=${wl.expectedOracleChecksum} (${w4EdgeCount} edge cases)`);
      }

      for (const sk of [{ id: 0, name: "balanced" }, { id: 1, name: "skewed_90_10" }]) {
        const oMain = oracleW4OrderPolicy(100000, sk.id, 314159);
        const oAlt = oracleW4OrderPolicy(10000, sk.id, 271828);
        const stratum = `n=100000_${sk.name}`;
        process.stdout.write(`  [w4] decision_kernel_only (${stratum}) ... `);
        const variants = ["slime_native", "rust_native", "blood_native"];
        const rows = run3WayBlock({
          trialStream, meta, exe,
          workloadId: "W4_order_policy", phase: "decision_kernel_only", stratum, variants, seed: 314159,
          buildArgs: (v) => ["decision_kernel_only", v, "100000", String(sk.id), "314159"],
          altBuildArgs: (v) => ["decision_kernel_only", v, "10000", String(sk.id), "271828"],
          expectedChecksum: oMain.checksum, altExpectedChecksum: oAlt.checksum,
          blocks: opts.blocks, warmup: opts.warmup, timeoutMs: opts.timeoutMs,
        });
        allGroups.push({ workloadId: "W4_order_policy", phase: "decision_kernel_only", stratum, variants, primary: false, rows });
        console.log(`OK chk=${oMain.checksum}`);
      }

      const oLeg = oracleW4Legacy(100000, 314159);
      const oLegAlt = oracleW4Legacy(10000, 271828);
      process.stdout.write("  [w4] combined_legacy ... ");
      const legVariants = ["slime_native", "rust_native", "blood_native"];
      const legRows = run3WayBlock({
        trialStream, meta, exe,
        workloadId: "W4_order_policy", phase: "combined_legacy", stratum: "n=100000_legacy",
        variants: legVariants, seed: 314159,
        buildArgs: (v) => ["combined_legacy", v, "100000", "0", "314159"],
        altBuildArgs: (v) => ["combined_legacy", v, "10000", "0", "271828"],
        expectedChecksum: oLeg.checksum, altExpectedChecksum: oLegAlt.checksum,
        blocks: opts.blocks, warmup: opts.warmup, timeoutMs: opts.timeoutMs,
      });
      allGroups.push({ workloadId: "W4_order_policy", phase: "combined_legacy", stratum: "n=100000_legacy", variants: legVariants, primary: false, rows: legRows });
      console.log(`OK chk=${oLeg.checksum}`);
    }

    if (opts.workloads.includes("w6")) {
      process.stdout.write("[w6] Building & verifying Blood Dijkstra (5 families) ... ");
      bloodBuilds.w6 = buildBloodPkg(opts.bloodBin, opts.bloodDbRoot, "w6_graph_pq", buildTmp, bloodEnv, { wasm: opts.wasmSizes });
      byteSizes.blood_staticlib_bytes.w6 = bloodBuilds.w6.staticlib_bytes;
      if (opts.wasmSizes) {
        byteSizes.blood_wasm.w6 = { raw_bytes: bloodBuilds.w6.wasm_bytes, gzip9_bytes: bloodBuilds.w6.wasm_gzip9_bytes };
      }
      const w6Exe = path.join(buildTmp, "harness_3way_w6");
      execStrict("clang", [
        ...clangFlags, "-DV04_W6", "-I", bloodInc,
        path.join(bloodRoot, "harness_3way.c"),
        path.join(buildTmp, "libblood_w6_graph_pq.a"),
        "-lm", "-lpthread", "-ldl", "-o", w6Exe,
      ]);
      w6Result = verifyBloodW6(w6Exe, buildTmp);
      console.log(`OK (${w6Result.smoke_graphs} smoke + ${w6Result.dev_graphs} dev graphs matched oracle)`);
    }

    if (opts.workloads.includes("w10")) {
      process.stdout.write("[w10] Building Slime + Rust + Blood DSP ... ");
      bloodBuilds.w10 = buildBloodPkg(opts.bloodBin, opts.bloodDbRoot, "w10_dsp", buildTmp, bloodEnv, { wasm: opts.wasmSizes });
      byteSizes.blood_staticlib_bytes.w10 = bloodBuilds.w10.staticlib_bytes;
      if (opts.wasmSizes) {
        byteSizes.blood_wasm.w10 = { raw_bytes: bloodBuilds.w10.wasm_bytes, gzip9_bytes: bloodBuilds.w10.wasm_gzip9_bytes };
        byteSizes.slime_wasm.w10 = measureSlimeWasm(opts.slimeBin, path.join(repoRoot, "bench", "slime", "dsp.slime"), buildTmp, "w10");
      }
      const exe = link3Way("V04_W10", path.join(repoRoot, "bench", "slime", "dsp.slime"), rustLegacyLib, "w10_dsp", "harness_3way_w10");
      w10ZeroAllocs = Number(execStrict(exe, ["verify_zero_alloc", "blood_native", "128", "1", "220"]).trim());
      if (w10ZeroAllocs !== 0) throw new Error(`W10 Blood callback allocated ${w10ZeroAllocs} times`);
      console.log("OK (zero_alloc=0)");

      const variants = ["slime_native", "rust_native", "blood_native"];
      for (const [frames, expChk] of [[128, "1677797323"], [256, "-1647122140"]]) {
        const stratum = `frames=${frames}_blocks=200`;
        process.stdout.write(`  [w10] dsp (${stratum}) ... `);
        const rows = run3WayBlock({
          trialStream, meta, exe,
          workloadId: "W10_dsp_48khz", phase: "dsp", stratum, variants, seed: 220,
          buildArgs: (v) => ["dsp", v, String(frames), "200", "220"],
          expectedChecksum: expChk,
          blocks: opts.blocks, warmup: opts.warmup, timeoutMs: opts.timeoutMs,
        });
        allGroups.push({ workloadId: "W10_dsp_48khz", phase: "dsp", stratum, variants, primary: true, rows });
        console.log(`OK chk=${expChk}`);
      }
    }

    trialStream.end();
    await finished(trialStream);

    const { groups, holm } = summarize3WayGroups(allGroups, opts.resamples);
    const manifest = {
      schema_version: 6,
      protocol_id: meta.protocol_id,
      run_id: meta.run_id,
      timestamp_utc: new Date().toISOString(),
      input_class: "public_development",
      formal_claims: false,
      comparators: ["slime", "rust", "blood"],
      git_sha: git.git_rev,
      git_dirty: git.git_dirty,
      host: { host_id: hostId, platform: os.platform(), arch: os.arch(), cpus: os.cpus().length },
      toolchains: {
        slime_version: slimeVersion,
        slime_sha256: sha256File(opts.slimeBin),
        blood_version: bloodVersion,
        blood_sha256: fs.existsSync(opts.bloodBin) ? sha256File(opts.bloodBin) : null,
        rustc: tryVersion("rustc"),
        clang: tryVersion("clang"),
        node: process.version,
      },
      flags: {
        target_cpu: targetCpu,
        resolved_cpu: resolvedCpuInfo.resolved_cpu,
        target_features: resolvedCpuInfo.target_features,
        rust_flags: rustFlags,
        clang_flags: clangFlags,
        blood_flags: ["build", "--release", "--opt", "3", "--emit", "staticlib"],
        blood_cpu_env: targetCpu,
        slime_flags: ["build", "<file>", "--lib", "--target", "c", "--target-cpu", targetCpu, "--release"],
      },
      config: {
        pilot: opts.pilot,
        blocks_6perm: opts.blocks,
        warmup_6perm_blocks: opts.warmup,
        full_strata: opts.fullStrata,
        bootstrap_resamples: opts.resamples,
      },
      trials_sha256: sha256File(trialsPath),
      blood_builds: bloodBuilds,
    };
    const summary = {
      protocol_id: meta.protocol_id,
      run_id: meta.run_id,
      input_class: "public_development",
      formal_claims: false,
      comparators: ["slime", "rust", "blood"],
      parity: {
        w1: w1Result,
        w3_field_bits_words: w3FieldParityWords,
        w4_edge_cases_matched: w4EdgeCount,
        w6: w6Result,
        w10_blood_callback_allocs: w10ZeroAllocs,
      },
      byte_sizes: byteSizes,
      groups,
      holm_bonferroni_pilot: holm,
    };
    fs.writeFileSync(path.join(outDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
    fs.writeFileSync(path.join(outDir, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);

    console.log(`\n3-way run dir: ${outDir}`);
    for (const g of groups) {
      const comps = Object.entries(g.paired_comparisons)
        .map(([k, v]) => `${k}=${v.geomean_ratio}x [${v.ci95_low}..${v.ci95_high}]`)
        .join(" | ");
      console.log(`  ${g.workload_id} [${g.phase} ${g.stratum}] ${comps}`);
    }
    if (Object.keys(byteSizes.blood_wasm).length > 0) {
      console.log("  WASM sizes (raw / gz-9 B):");
      for (const [k, bv] of Object.entries(byteSizes.blood_wasm)) {
        const sv = byteSizes.slime_wasm[k];
        const slimeStr = sv ? `${sv.raw_bytes} / ${sv.gzip9_bytes}` : "n/a";
        console.log(`    ${k}: slime=${slimeStr} | blood=${bv.raw_bytes} / ${bv.gzip9_bytes}`);
      }
    }
  } catch (err) {
    trialStream.end();
    throw err;
  }
}

try {
  await main();
} catch (err) {
  console.error(err?.stack || String(err));
  process.exit(1);
}
