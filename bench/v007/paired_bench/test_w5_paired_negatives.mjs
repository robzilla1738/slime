// S06 proof-first behavioral test for bench/v007/paired_bench/run_w5_paired.mjs.
// Runs two real minimal HTTP mock servers (one intentionally slower, plus optional
// missing-gate single-pair check) so run_w5_paired.mjs reaches verdict computation:
//   - Failing verdict ("fail") MUST exit nonzero (previously exited 0).
//   - Failed CPU reads MUST NOT silently become 0 (sampleProcessCpuMs / buildPairedComparisons).
//   - Missing (null) gates MUST NOT be dropped to produce verdict="pass".
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const ROOT = resolve(new URL("../../..", import.meta.url).pathname);
const RUNNER = join(ROOT, "bench/v007/paired_bench/run_w5_paired.mjs");

const MOCK_JS = `
import http from "node:http";
import { DatabaseSync } from "node:sqlite";
const args = process.argv.slice(2);
const dbPath = args[args.indexOf("--db") + 1];
const delayMs = Number(process.env.MOCK_DELAY_MS || "0");
const db = new DatabaseSync(dbPath);
db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;");
db.exec("CREATE TABLE IF NOT EXISTS orders (id TEXT PRIMARY KEY, cents INTEGER NOT NULL) STRICT;");
db.exec("CREATE TABLE IF NOT EXISTS requests (req_id TEXT PRIMARY KEY, payload_hash TEXT NOT NULL, outcome TEXT NOT NULL) STRICT;");
db.exec("CREATE TABLE IF NOT EXISTS ledger (id INTEGER PRIMARY KEY CHECK(id=1), total INTEGER NOT NULL) STRICT;");
db.exec("INSERT OR IGNORE INTO ledger VALUES (1, 0);");
import { createHash } from "node:crypto";
const srv = http.createServer((req, res) => {
  if (req.url === "/health") {
    res.writeHead(200, {"Content-Type":"application/json"});
    res.end('{"ok":true}');
    return;
  }
  let body = "";
  req.on("data", (c) => body += c);
  req.on("end", () => {
    const finish = () => {
      const { req_id, csv } = JSON.parse(body);
      const [id, centsStr] = csv.trim().split(",");
      const cents = Number(centsStr);
      db.exec("BEGIN IMMEDIATE");
      db.prepare("INSERT INTO orders VALUES (?, ?)").run(id, cents);
      db.prepare("UPDATE ledger SET total = total + ? WHERE id = 1").run(cents);
      const total = db.prepare("SELECT total FROM ledger WHERE id = 1").get().total;
      const outcome = JSON.stringify({ req_id, decisions: [1], total_cents: String(total) });
      const hash = createHash("sha256").update(id + "," + cents + "\\n").digest("hex");
      db.prepare("INSERT INTO requests VALUES (?, ?, ?)").run(req_id, hash, outcome);
      db.exec("COMMIT");
      res.writeHead(200, {"Content-Type":"application/json"});
      res.end(outcome);
    };
    if (delayMs > 0) setTimeout(finish, delayMs);
    else finish();
  });
});
srv.listen(0, "127.0.0.1", () => {
  console.log(JSON.stringify({ port: srv.address().port }));
});
process.on("SIGTERM", () => srv.close(() => { db.close(); process.exit(0); }));
`;

const work = mkdtempSync(join(tmpdir(), "s06-w5-paired-neg-"));
try {
  const mockJs = join(work, "mock.mjs");
  writeFileSync(mockJs, MOCK_JS);
  const slowA = join(work, "slow_a.sh");
  const fastB = join(work, "fast_b.sh");
  writeFileSync(slowA, `#!/usr/bin/env bash\nMOCK_DELAY_MS=20 exec ${JSON.stringify(process.execPath)} ${JSON.stringify(mockJs)} "$@"\n`);
  writeFileSync(fastB, `#!/usr/bin/env bash\nMOCK_DELAY_MS=0 exec ${JSON.stringify(process.execPath)} ${JSON.stringify(mockJs)} "$@"\n`);
  chmodSync(slowA, 0o755);
  chmodSync(fastB, 0o755);

  const outFail = join(work, "fail.json");
  const res = spawnSync(
    process.execPath,
    [
      RUNNER,
      "--slime-bin", slowA,
      "--rust-bin", fastB,
      "--ladder", "1",
      "--trials", "1",
      "--warmup-s", "0.2",
      "--steady-s", "0.4",
      "--skip-idle",
      "--out", outFail,
    ],
    { encoding: "utf8", timeout: 30000 }
  );
  const report = JSON.parse(readFileSync(outFail, "utf8"));
  const failures = [];
  if (report.verdict !== "fail") {
    failures.push(`expected verdict="fail" (slower slime + skipped idle), got ${report.verdict}`);
  }
  if (report.gates?.idle_cpu_lt_0_5_pct !== null) {
    failures.push(`expected idle_cpu_lt_0_5_pct=null when --skip-idle, got ${report.gates?.idle_cpu_lt_0_5_pct}`);
  }
  if (res.status === 0) {
    failures.push("runner exited 0 despite verdict='fail' and missing idle gate");
  }

  // Also test missing CPU fallback & null gate filtering via source contract.
  const src = readFileSync(RUNNER, "utf8");
  const cpuFn = src.slice(src.indexOf("function sampleProcessCpuMs("), src.indexOf("async function measureIdleCpu("));
  if (/catch\s*\{\s*return 0;\s*\}/.test(cpuFn)) {
    failures.push("sampleProcessCpuMs still returns 0 on read failure");
  }
  if (/cpu_ms_per_req\s*\?\?\s*0/.test(src) || /cpu_cores_used\s*\?\?\s*0/.test(src)) {
    failures.push("buildPairedComparisons still substitutes 0 for missing CPU reads");
  }
  if (/filter\(\(v\)\s*=>\s*v\s*!==\s*null\)/.test(src)) {
    failures.push("gates evaluation still filters out null (missing) gates");
  }

  // Control: fast vs fast WITH --skip-idle still fails because idle gate is missing (null).
  const outMissing = join(work, "missing_idle.json");
  const resMissing = spawnSync(
    process.execPath,
    [
      RUNNER,
      "--slime-bin", fastB,
      "--rust-bin", fastB,
      "--ladder", "1",
      "--trials", "1",
      "--warmup-s", "0.2",
      "--steady-s", "0.4",
      "--skip-idle",
      "--out", outMissing,
    ],
    { encoding: "utf8", timeout: 30000 }
  );
  const reportMissing = JSON.parse(readFileSync(outMissing, "utf8"));
  if (reportMissing.verdict === "pass") {
    failures.push("missing idle gate (null) was silently dropped to produce verdict='pass'");
  }
  if (resMissing.status === 0) {
    failures.push("missing idle gate run exited 0 instead of nonzero");
  }

  if (failures.length > 0) {
    console.error("FAIL test_w5_paired_negatives:");
    for (const f of failures) console.error(" -", f);
    process.exit(1);
  }
  console.log("PASS test_w5_paired_negatives");
} finally {
  rmSync(work, { recursive: true, force: true });
}
