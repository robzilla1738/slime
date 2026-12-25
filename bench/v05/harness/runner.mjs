#!/usr/bin/env node
// T25 Phase A reproducible 3-language benchmark harness & baseline corpus profiler.
// Usage:
//   node bench/v05/harness/runner.mjs --verify-all
//   node bench/v05/harness/runner.mjs --verify-all --pilot
//   node bench/v05/harness/runner.mjs --task G01_clamp_remap
//   node bench/v05/harness/runner.mjs --agent-cmd "<cmd>" --condition slime-with-slimerun --pilot

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BENCH_ROOT = path.resolve(__dirname, "..");
const REPO_ROOT = path.resolve(BENCH_ROOT, "..", "..");
const TASKS_DIR = path.join(BENCH_ROOT, "tasks");
const HELD_OUT_DIR = path.join(TASKS_DIR, "held_out");
const RESULTS_DIR = path.join(BENCH_ROOT, "results");

const PILOT_PREFIXES = [
  "G01_", "G02_", "G03_",
  "R01_", "R02_", "R03_",
  "B01_", "B02_", "B03_", "B04_",
];

function findSlimeBin() {
  for (const rel of ["target/release/slime", "target/debug/slime"]) {
    const p = path.join(REPO_ROOT, rel);
    if (fs.existsSync(p)) return p;
  }
  throw new Error("slime binary not found; run `cargo build --release -p slime-cli`");
}

function hasCmd(cmd) {
  const res = spawnSync(cmd, ["--version"], { stdio: "ignore" });
  return res.status === 0;
}

function countTokensApprox(text) {
  const bytes = Buffer.byteLength(text, "utf8");
  const byteEst = Math.ceil(bytes / 3.5);
  const lexMatches = text.match(/[A-Za-z_][A-Za-z0-9_]*|\d+|[^\sA-Za-z0-9_]/g);
  return { bytes, est_tokens: byteEst, lex_tokens: lexMatches ? lexMatches.length : 0 };
}

function countLoc(text) {
  return text.split(/\r?\n/).filter((l) => {
    const t = l.trim();
    return t.length > 0 && !t.startsWith("//");
  }).length;
}

function readTreeSource(dir) {
  if (!fs.existsSync(dir)) return "";
  const st = fs.statSync(dir);
  if (st.isFile()) return fs.readFileSync(dir, "utf8");
  const files = fs.readdirSync(dir).sort();
  return files
    .filter((f) => /\.(slime|rs|ts|toml)$/.test(f))
    .map((f) => readTreeSource(path.join(dir, f)))
    .join("\n");
}

function copyDir(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    const sp = path.join(src, ent.name);
    const dp = path.join(dst, ent.name);
    if (ent.isDirectory()) copyDir(sp, dp);
    else fs.copyFileSync(sp, dp);
  }
}

function runSlime(slimeBin, taskDir, langDir, variant, acceptFile) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "slime-t25-"));
  const t0 = performance.now();
  try {
    const variantPath = path.join(langDir, variant);
    let target;
    let checkTarget;
    if (fs.existsSync(variantPath) && fs.statSync(variantPath).isDirectory()) {
      copyDir(variantPath, tmp);
      const libPath = path.join(tmp, "src", "lib.slime");
      const acceptSrc = fs.readFileSync(acceptFile, "utf8");
      const cur = fs.readFileSync(libPath, "utf8");
      fs.writeFileSync(libPath, `${cur}\n\n${acceptSrc}\n`);
      target = tmp;
      checkTarget = tmp;
    } else {
      const code = fs.readFileSync(path.join(langDir, `${variant}.slime`), "utf8");
      const acceptSrc = fs.readFileSync(acceptFile, "utf8");
      target = path.join(tmp, "task.slime");
      fs.writeFileSync(target, `${code}\n\n${acceptSrc}\n`);
      checkTarget = target;
    }
    const chk = spawnSync(slimeBin, ["check", checkTarget], { encoding: "utf8", timeout: 30000 });
    const res = chk.status === 0
      ? spawnSync(slimeBin, ["test", target], { encoding: "utf8", timeout: 30000 })
      : chk;
    const ms = performance.now() - t0;
    return {
      ok: res.status === 0,
      ms,
      stdout: res.stdout || "",
      stderr: res.stderr || "",
      diag_bytes: Buffer.byteLength((res.stdout || "") + (res.stderr || ""), "utf8"),
    };
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function runRust(taskDir, langDir, variant, acceptFile) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "rust-t25-"));
  const bin = path.join(tmp, "accept_bin");
  const t0 = performance.now();
  try {
    const variantPath = path.join(langDir, variant);
    let entry;
    if (fs.existsSync(variantPath) && fs.statSync(variantPath).isDirectory()) {
      copyDir(variantPath, tmp);
      const libPath = path.join(tmp, "lib.rs");
      const cur = fs.readFileSync(libPath, "utf8");
      const acceptSrc = fs.readFileSync(acceptFile, "utf8");
      entry = path.join(tmp, "harness.rs");
      fs.writeFileSync(entry, `${cur}\n\n${acceptSrc}\n`);
    } else {
      const code = fs.readFileSync(path.join(langDir, `${variant}.rs`), "utf8");
      const acceptSrc = fs.readFileSync(acceptFile, "utf8");
      entry = path.join(tmp, "task.rs");
      fs.writeFileSync(entry, `${code}\n\n${acceptSrc}\n`);
    }
    const cmp = spawnSync(
      "rustc",
      ["--edition", "2021", "--test", "-O", entry, "-o", bin],
      { encoding: "utf8", timeout: 30000 },
    );
    const res = cmp.status === 0
      ? spawnSync(bin, ["--quiet"], { encoding: "utf8", timeout: 30000 })
      : cmp;
    const ms = performance.now() - t0;
    return {
      ok: res.status === 0,
      ms,
      stdout: (cmp.stdout || "") + (res.stdout || ""),
      stderr: (cmp.stderr || "") + (res.stderr || ""),
      diag_bytes: Buffer.byteLength((cmp.stderr || "") + (res.stdout || "") + (res.stderr || ""), "utf8"),
    };
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function runTs(hasTsc, taskDir, langDir, variant, acceptFile) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ts-t25-"));
  const t0 = performance.now();
  try {
    const variantPath = path.join(langDir, variant);
    let entry;
    if (fs.existsSync(variantPath) && fs.statSync(variantPath).isDirectory()) {
      copyDir(variantPath, tmp);
      entry = path.join(tmp, "accept.ts");
      fs.copyFileSync(acceptFile, entry);
    } else {
      const code = path.join(langDir, `${variant}.ts`);
      fs.copyFileSync(code, path.join(tmp, "solution.ts"));
      entry = path.join(tmp, "accept.ts");
      fs.copyFileSync(acceptFile, entry);
    }
    if (hasTsc) {
      const tc = spawnSync("tsc", ["--noEmit", "--strict", "--target", "ES2022", "--module", "NodeNext", "--moduleResolution", "NodeNext", entry], { encoding: "utf8", timeout: 30000 });
      if (tc.status !== 0) {
        const ms = performance.now() - t0;
        return {
          ok: false,
          ms,
          stdout: tc.stdout || "",
          stderr: tc.stderr || "",
          diag_bytes: Buffer.byteLength((tc.stdout || "") + (tc.stderr || ""), "utf8"),
        };
      }
    }
    const res = spawnSync("node", ["--test", entry], { encoding: "utf8", timeout: 30000 });
    const ms = performance.now() - t0;
    return {
      ok: res.status === 0,
      ms,
      stdout: res.stdout || "",
      stderr: res.stderr || "",
      diag_bytes: Buffer.byteLength((res.stdout || "") + (res.stderr || ""), "utf8"),
    };
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function median(vals) {
  if (vals.length === 0) return 0;
  const s = [...vals].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 === 1 ? s[m] : (s[m - 1] + s[m]) / 2;
}

function p95(vals) {
  if (vals.length === 0) return 0;
  const s = [...vals].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor(0.95 * s.length))];
}

function listTasks(dir, filterTask, pilotOnly) {
  if (!fs.existsSync(dir)) return [];
  let names = fs.readdirSync(dir)
    .filter((n) => n !== "held_out" && fs.statSync(path.join(dir, n)).isDirectory())
    .sort();
  if (filterTask) names = names.filter((n) => n === filterTask || n.startsWith(filterTask));
  if (pilotOnly) names = names.filter((n) => PILOT_PREFIXES.some((p) => n.startsWith(p)));
  return names;
}

function solutionSourcePath(langDir, lang) {
  const dir = path.join(langDir, "oracle");
  if (fs.existsSync(dir) && fs.statSync(dir).isDirectory()) return dir;
  return path.join(langDir, `oracle.${lang === "slime" ? "slime" : lang === "rust" ? "rs" : "ts"}`);
}

function main() {
  const args = process.argv.slice(2);
  const verifyAll = args.includes("--verify-all");
  const writeResults = args.includes("--write-results");
  const pilotOnly = args.includes("--pilot");
  const taskIdx = args.indexOf("--task");
  const filterTask = taskIdx >= 0 ? args[taskIdx + 1] : null;
  const agentIdx = args.indexOf("--agent-cmd");
  const agentCmd = agentIdx >= 0 ? args[agentIdx + 1] : null;
  const condIdx = args.indexOf("--condition");
  const condition = condIdx >= 0 ? args[condIdx + 1] : "slime-with-slimerun";

  const slimeBin = findSlimeBin();
  const hasTsc = hasCmd("tsc");
  const mainTasks = listTasks(TASKS_DIR, filterTask, pilotOnly);
  const heldOutTasks = pilotOnly ? [] : listTasks(HELD_OUT_DIR, filterTask, false);

  if (agentCmd) {
    // Pluggable live-model evaluation driver (passes workspace path, spec path, and optional crash.slimerun.json).
    let passed = 0;
    const runs = [];
    for (const name of mainTasks) {
      const taskDir = path.join(TASKS_DIR, name);
      const specPath = path.join(taskDir, "spec.md");
      const crashPath = path.join(taskDir, "crash.slimerun.json");
      const useCrash = condition === "slime-with-slimerun" && fs.existsSync(crashPath);
      const lang = condition === "rust" ? "rust" : condition === "ts" ? "ts" : "slime";
      const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "t25-agent-"));
      try {
        const langDir = path.join(taskDir, lang);
        const ext = lang === "slime" ? "slime" : lang === "rust" ? "rs" : "ts";
        const acceptFile = path.join(langDir, `accept.${ext}`);
        const starterDir = path.join(langDir, "starter");
        const starterFile = path.join(langDir, `starter.${ext}`);
        const isDir = fs.existsSync(starterDir) && fs.statSync(starterDir).isDirectory();
        if (isDir) copyDir(starterDir, tmp);
        else if (fs.existsSync(starterFile)) fs.copyFileSync(starterFile, path.join(tmp, `starter.${ext}`));
        const env = {
          ...process.env,
          T25_TASK: name,
          T25_CONDITION: condition,
          T25_SPEC: specPath,
          T25_WORKSPACE: tmp,
          T25_SLIME_BIN: slimeBin,
          T25_SLIMERUN: useCrash ? crashPath : "",
        };
        const t0 = performance.now();
        const ares = spawnSync(agentCmd, { shell: true, env, encoding: "utf8", timeout: 120000 });
        const agentMs = performance.now() - t0;
        // Grade mutated workspace against hidden acceptance suite (kept outside tmp during agent run).
        let grade;
        if (isDir) {
          grade = lang === "slime"
            ? runSlime(slimeBin, taskDir, path.dirname(tmp), path.basename(tmp), acceptFile)
            : lang === "rust"
              ? runRust(taskDir, path.dirname(tmp), path.basename(tmp), acceptFile)
              : runTs(hasTsc, taskDir, path.dirname(tmp), path.basename(tmp), acceptFile);
        } else {
          const solName = fs.existsSync(path.join(tmp, `solution.${ext}`)) ? "solution" : "starter";
          const solPath = path.join(tmp, `${solName}.${ext}`);
          if (!fs.existsSync(solPath)) {
            grade = { ok: false, ms: 0, diag_bytes: 0 };
          } else {
            grade = lang === "slime"
              ? runSlime(slimeBin, taskDir, tmp, solName, acceptFile)
              : lang === "rust"
                ? runRust(taskDir, tmp, solName, acceptFile)
                : runTs(hasTsc, taskDir, tmp, solName, acceptFile);
          }
        }
        const ok = grade.ok;
        if (ok) passed += 1;
        runs.push({
          task: name,
          condition,
          agent_exit: ares.status,
          ok,
          ms: Number((agentMs + grade.ms).toFixed(2)),
          agent_ms: Number(agentMs.toFixed(2)),
          grade_ms: Number(grade.ms.toFixed(2)),
          diag_bytes: grade.diag_bytes,
          stdout_bytes: Buffer.byteLength(ares.stdout || ""),
        });
      } finally {
        fs.rmSync(tmp, { recursive: true, force: true });
      }
    }
    console.log(JSON.stringify({ condition, passed, total: mainTasks.length, runs }, null, 2));
    return;
  }

  if (!verifyAll && !filterTask) {
    console.error("Specify --verify-all or --task <ID> or --agent-cmd <CMD>");
    process.exit(2);
  }

  const cells = [];
  const failures = [];
  let startersChecked = 0;
  let startersFailedAsRequired = 0;
  let crashDiagBytesSum = 0;
  let slimerunBytesSum = 0;
  let bugCount = 0;

  for (const name of mainTasks) {
    const taskDir = path.join(TASKS_DIR, name);
    const kind = name.startsWith("G") ? "greenfield" : name.startsWith("R") ? "refactor" : "bugfix";
    const isBug = kind === "bugfix";
    const needsStarterFail = kind === "refactor" || kind === "bugfix";

    for (const lang of ["slime", "rust", "ts"]) {
      const langDir = path.join(taskDir, lang);
      const ext = lang === "slime" ? "slime" : lang === "rust" ? "rs" : "ts";
      const acceptFile = path.join(langDir, `accept.${ext}`);
      const runFn = (v) =>
        lang === "slime"
          ? runSlime(slimeBin, taskDir, langDir, v, acceptFile)
          : lang === "rust"
            ? runRust(taskDir, langDir, v, acceptFile)
            : runTs(hasTsc, taskDir, langDir, v, acceptFile);

      if (needsStarterFail) {
        startersChecked += 1;
        const sr = runFn("starter");
        if (!sr.ok) {
          startersFailedAsRequired += 1;
        } else {
          failures.push(`${name} [${lang}] starter unexpectedly PASSED hidden acceptance`);
        }
        if (isBug && lang === "slime") {
          bugCount += 1;
          crashDiagBytesSum += sr.diag_bytes;
          const crashPath = path.join(taskDir, "crash.slimerun.json");
          if (fs.existsSync(crashPath)) {
            slimerunBytesSum += fs.statSync(crashPath).size;
          } else {
            failures.push(`${name} missing crash.slimerun.json`);
          }
        }
      }

      const or = runFn("oracle");
      if (!or.ok) {
        failures.push(`${name} [${lang}] oracle FAILED:\n${or.stdout}\n${or.stderr}`);
      }
      const src = readTreeSource(solutionSourcePath(langDir, lang));
      const tok = countTokensApprox(src);
      cells.push({
        task: name,
        kind,
        lang,
        ok: or.ok,
        ms: Number(or.ms.toFixed(2)),
        loc: countLoc(src),
        bytes: tok.bytes,
        est_tokens: tok.est_tokens,
        lex_tokens: tok.lex_tokens,
      });
    }
  }

  const heldOutResults = [];
  for (const name of heldOutTasks) {
    const taskDir = path.join(HELD_OUT_DIR, name);
    const langDir = path.join(taskDir, "slime");
    const acceptFile = path.join(langDir, "accept.slime");
    const or = runSlime(slimeBin, taskDir, langDir, "oracle", acceptFile);
    if (!or.ok) {
      failures.push(`held_out/${name} [slime] oracle FAILED:\n${or.stdout}\n${or.stderr}`);
    }
    const src = readTreeSource(solutionSourcePath(langDir, "slime"));
    const tok = countTokensApprox(src);
    heldOutResults.push({
      task: name,
      ok: or.ok,
      ms: Number(or.ms.toFixed(2)),
      loc: countLoc(src),
      est_tokens: tok.est_tokens,
    });
  }

  const summary = {};
  for (const lang of ["slime", "rust", "ts"]) {
    const rows = cells.filter((c) => c.lang === lang);
    summary[lang] = {
      count: rows.length,
      passed: rows.filter((r) => r.ok).length,
      median_ms: Number(median(rows.map((r) => r.ms)).toFixed(2)),
      p95_ms: Number(p95(rows.map((r) => r.ms)).toFixed(2)),
      total_loc: rows.reduce((a, r) => a + r.loc, 0),
      total_bytes: rows.reduce((a, r) => a + r.bytes, 0),
      total_est_tokens: rows.reduce((a, r) => a + r.est_tokens, 0),
      total_lex_tokens: rows.reduce((a, r) => a + r.lex_tokens, 0),
    };
  }

  const report = {
    generated_at: new Date().toISOString(),
    node_version: process.version,
    tsc_available: hasTsc,
    main_tasks: mainTasks.length,
    oracle_cells: cells.length,
    oracle_passed: cells.filter((c) => c.ok).length,
    starters_checked: startersChecked,
    starters_failed_as_required: startersFailedAsRequired,
    held_out_total: heldOutResults.length,
    held_out_passed: heldOutResults.filter((r) => r.ok).length,
    bugfix_diag_avg_est_tokens: bugCount ? Math.ceil((crashDiagBytesSum / bugCount) / 3.5) : 0,
    bugfix_slimerun_avg_est_tokens: bugCount ? Math.ceil((slimerunBytesSum / bugCount) / 3.5) : 0,
    summary,
    cells,
    held_out: heldOutResults,
  };

  if (verifyAll && writeResults && !pilotOnly && !filterTask) {
    fs.mkdirSync(RESULTS_DIR, { recursive: true });
    fs.writeFileSync(
      path.join(RESULTS_DIR, "baseline_corpus_metrics.json"),
      `${JSON.stringify(report, null, 2)}\n`,
    );
    const md = [
      "# T25 Phase A Baseline Corpus Metrics",
      "",
      `- **Node:** \`${report.node_version}\` (\`tsc\` installed: \`${hasTsc}\`)`,
      `- **Main oracle cells:** \`${report.oracle_passed}/${report.oracle_cells}\` PASS`,
      `- **Pre-fix / pre-refactor starters failing hidden acceptance:** \`${report.starters_failed_as_required}/${report.starters_checked}\``,
      `- **Held-out blind T24 Slime oracles:** \`${report.held_out_passed}/${report.held_out_total}\` PASS`,
      "",
      "## Per-Language Oracle Engineering Metrics (60 Tasks Each)",
      "",
      "| Language | Passed | Check+Test p50 (ms) | p95 (ms) | Total LOC | Total Bytes | Est. Tokens (`bytes/3.5`) | Lexical Tokens |",
      "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
      ...["slime", "rust", "ts"].map((l) => {
        const s = summary[l];
        return `| \`${l}\` | ${s.passed}/${s.count} | ${s.median_ms} | ${s.p95_ms} | ${s.total_loc} | ${s.total_bytes} | ${s.total_est_tokens} | ${s.total_lex_tokens} |`;
      }),
      "",
      "## Bug-Fix Diagnostic / Provenance Payload (`B01..B20`)",
      "",
      `- Avg plain failure output est. tokens (Slime no-run): \`${report.bugfix_diag_avg_est_tokens}\``,
      `- Avg \`crash.slimerun.json\` provenance est. tokens: \`${report.bugfix_slimerun_avg_est_tokens}\``,
      "",
      "*Note: Phase A reports verified baseline corpus engineering metrics. Rust/TS reference oracles use compact 1-2 line style while Slime oracles are formatted across multiple lines (explaining higher Slime LOC despite fewer bytes/tokens). Live frontier-model completion rates (`--agent-cmd`) and `tsc --strict` checks run in Phase B.*",
      "",
    ].join("\n");
    fs.writeFileSync(path.join(RESULTS_DIR, "baseline_corpus_metrics.md"), md);
  }

  console.log(
    `T25_VERIFY: oracles=${report.oracle_passed}/${report.oracle_cells} starters_fail=${report.starters_failed_as_required}/${report.starters_checked} held_out=${report.held_out_passed}/${report.held_out_total}`,
  );
  for (const lang of ["slime", "rust", "ts"]) {
    const s = summary[lang];
    console.log(
      `  ${lang}: p50=${s.median_ms}ms p95=${s.p95_ms}ms loc=${s.total_loc} est_tokens=${s.total_est_tokens} lex_tokens=${s.total_lex_tokens}`,
    );
  }
  if (failures.length > 0) {
    console.error(`\nFAILURES (${failures.length}):\n${failures.join("\n---\n")}`);
    process.exit(1);
  }
}

main();
