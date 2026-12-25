// Neutral contract evaluator for Slime v0.3 Comparison Kit (Ticket 03).
// Enforces contract integrity, required features/strata, exact independent oracle
// parity, count-once decimal byte accounting, client checks, and execution timeouts.

import { isDeepStrictEqual } from "node:util";
import crypto from "node:crypto";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

export class EvaluationError extends Error {
  constructor(code, message, details = {}) {
    super(`[${code}] ${message}`);
    this.name = "EvaluationError";
    this.code = code;
    this.details = details;
  }
}

function sha256File(p) {
  return crypto.createHash("sha256").update(fs.readFileSync(p)).digest("hex");
}

// Keep prior v0.3-contract-2 manifest digests strictly for read-only replay of
// archived runs. Active contract verification and schema 5 v0.3-kernels-5 only
// accept registeredManifestSha256. The fixture generator never rewrites these pins.
export const historicalManifestSha256 =
  "df0ecf4ebe86d08d618b0e1b52c5ac93c960f0b604d54e43680f585239b4805a";
export const historicalW7ContractSha256 =
  "ac0de5b1e55c14890f307647d515dc82352c861a8a526305ebd05e2b82f892b9";
export const historicalV2PostW7ManifestSha256 =
  "dc68c860b443050519250cce6cc35c7279a1f534407a466b99c7821b8b9c1c0e";
export const historicalV2PostW7ContractSha256s = Object.freeze({
  W1: "b0a4d4bfc143f548c9afe8a830b00cef8bf376870d6143816ab4745d02d3071a",
  W2: "04ad56080db8647b1609dceb4f65b027af8639da8fd389a1739f88339a9dbf59",
  W3: "9f507f2a906c2652ce0cb28899cf4c3d8fa3627306a52b44b13055864957969f",
  W4: "657c47ace2aba435742c8c1a157f8d49af828b2db977a380a64a097b8f526a86",
  W5: "80552184703cce0bc5f3b2348eef3cd6e1edc09fa44019ce119c04577e22ec94",
  W6: "c2ffa8f50a0866d29778bb649f2c4b07ecf164900c955cd8ab1a01bcc82148bf",
  W7: "c798f0aa568db328c37482fcce8cdd3375c60f3d008dbfb8be476d05f7fc002e",
  W8: "c73fd2499d9ac498dce755f26e283a0c91b2655d5a23446a13c03aa83adcb45d",
  W9: "4585781196d243506202fa8605b1fae361c41d049b12b86523e7a05cc50d2be5",
  W10: "ef688c1bc5d4f963ddebae384370e75a5483e88cf9ea4f5a4867d2f95c7d507b",
});
export const registeredManifestSha256 =
  "198fb52b582848b612fb567ec2453f0972a188d22906b4e4ad6978bfd683c474";

export function parseRegisteredManifest(bytes, { allowedManifestSha256 = [registeredManifestSha256] } = {}) {
  const manifest = JSON.parse(bytes);
  for (const id of ["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8", "W9", "W10"]) {
    if (!manifest.contracts?.[id]) {
      throw new EvaluationError("CONTRACT_MISSING", `missing registered workload ${id}`);
    }
  }
  for (const id of ["w1_sample", "w6_graphs", "expected_oracles"]) {
    if (!manifest.public_dev_fixtures?.[id]) {
      throw new EvaluationError("FIXTURE_MISSING", `missing registered fixture ${id}`);
    }
  }
  // Reject changes to the protocol, fixture identities or re-generated file
  // digests before trusting any manifest-supplied paths.
  const actual = crypto.createHash("sha256").update(bytes).digest("hex");
  if (!allowedManifestSha256.includes(actual)) {
    throw new EvaluationError("CONTRACT_TAMPERED",
      `manifest differs from the registered v0.3-contract-3 bytes (got ${actual})`);
  }
  return manifest;
}

/**
 * Verifies every frozen contract and dev fixture digest listed in `bench/v03/contracts/manifest.json`.
 */
export function verifyContractManifest(repoRoot) {
  const manifestPath = path.join(repoRoot, "bench", "v03", "contracts", "manifest.json");
  if (!fs.existsSync(manifestPath)) {
    throw new EvaluationError("CONTRACT_MISSING", `missing contract manifest at ${manifestPath}`);
  }
  const manifest = parseRegisteredManifest(fs.readFileSync(manifestPath));
  for (const [wid, entry] of Object.entries(manifest.contracts ?? {})) {
    const fp = path.join(repoRoot, entry.file);
    if (!fs.existsSync(fp)) {
      throw new EvaluationError("CONTRACT_MISSING", `missing contract file for ${wid}: ${entry.file}`);
    }
    const actual = sha256File(fp);
    if (actual !== entry.sha256) {
      throw new EvaluationError(
        "CONTRACT_TAMPERED",
        `contract ${wid} (${entry.file}) sha256 mismatch: expected ${entry.sha256}, actual ${actual}`,
      );
    }
    const contract = JSON.parse(fs.readFileSync(fp, "utf8"));
    if (contract.workload_id !== wid || contract.contract_revision !== manifest.contract_revision) {
      throw new EvaluationError("CONTRACT_TAMPERED", `workload or revision mismatch for ${wid}`);
    }
    if (contract.eval_generator) {
      const genPath = path.join(repoRoot, contract.eval_generator.file);
      if (!fs.existsSync(genPath)) {
        throw new EvaluationError("FIXTURE_MISSING", `missing eval generator for ${wid}: ${contract.eval_generator.file}`);
      }
      const genSha = sha256File(genPath);
      if (genSha !== contract.eval_generator.sha256) {
        throw new EvaluationError(
          "CONTRACT_TAMPERED",
          `eval generator for ${wid} (${contract.eval_generator.file}) sha256 mismatch: expected ${contract.eval_generator.sha256}, actual ${genSha}`,
        );
      }
    }
  }
  for (const [k, entry] of Object.entries(manifest.public_dev_fixtures ?? {})) {
    const fp = path.join(repoRoot, entry.file);
    if (!fs.existsSync(fp)) {
      throw new EvaluationError("FIXTURE_MISSING", `missing fixture ${k}: ${entry.file}`);
    }
    const actual = sha256File(fp);
    if (actual !== entry.sha256) {
      throw new EvaluationError(
        "FIXTURE_TAMPERED",
        `fixture ${k} (${entry.file}) sha256 mismatch: expected ${entry.sha256}, actual ${actual}`,
      );
    }
  }
  return manifest;
}

/**
 * Evaluates a candidate submission bundle against a frozen contract.
 *
 * Checks all 5 mandatory negative classes from Ticket 03 / `docs/v0.3-method.md` §7:
 * 1. `MISSING_FEATURE`: required features/strata missing from candidate declaration/results.
 * 2. `WRONG_ANSWER`: any observed output/checksum disagrees with the independent oracle.
 * 3. `DUPLICATED_ASSET`: byte accounting double-counts an embedded resource (e.g., HTML + embedded WASM)
 *    or lists duplicate resource identities / inconsistent totals.
 * 4. `BROKEN_CLIENT`: any required client integration (C11, C++17, TS/Web, CLI) failed.
 * 5. `TIMEOUT`: any candidate command exceeded `timeoutMs` (watchdog kills process cleanly).
 */
export function evaluateSubmission({
  contract,
  declaredFeatures = [],
  oracleChecks = [],
  byteLedger = null,
  clientChecks = [],
  commands = [],
}) {
  const failures = [];

  // 1. Required features completeness.
  const haveFeatures = new Set(declaredFeatures);
  for (const req of contract.required_features ?? []) {
    if (!haveFeatures.has(req)) {
      failures.push({
        code: "MISSING_FEATURE",
        message: `workload ${contract.workload_id} missing required feature '${req}'`,
      });
    }
  }

  // 2. Oracle exact output checks.
  if (oracleChecks.length === 0) {
    failures.push({ code: "WRONG_ANSWER", message: "missing oracle evidence" });
  }
  for (const chk of oracleChecks) {
    const { expected, observed, label } = chk ?? {};
    if (expected === undefined || observed === undefined ||
        !isDeepStrictEqual(observed, expected)) {
      failures.push({
        code: "WRONG_ANSWER",
        message: `${label ?? "unlabelled check"}: missing or unequal oracle result`,
      });
    }
  }

  // 3. Count-once decimal byte accounting check.
  if (contract.platforms) {
    if (!contract.platforms.includes(byteLedger?.platform) || !byteLedger?.reported_total_bytes) {
      failures.push({ code: "INVALID_LEDGER", message: "missing platform or empty delivery" });
    } else if (byteLedger.reported_total_bytes >= contract.budget_bytes_exclusive) {
      failures.push({ code: "BUDGET_EXCEEDED", message: "delivery must be strictly below the platform ceiling" });
    }
  }
  if (byteLedger !== null) {
    const validBytes = n => Number.isSafeInteger(n) && n >= 0;
    if (!Array.isArray(byteLedger.items) || !byteLedger.items.length ||
        !validBytes(byteLedger.reported_total_bytes) ||
        (byteLedger.budget_bytes !== undefined && !validBytes(byteLedger.budget_bytes)) ||
        byteLedger.items.some(item =>
          !item || typeof item.id !== "string" || !item.id.trim() || !validBytes(item.bytes) ||
          (item.counted_in_total !== undefined && typeof item.counted_in_total !== "boolean") ||
          (item.embeds !== undefined && !Array.isArray(item.embeds)))) {
      failures.push({ code: "INVALID_LEDGER", message: "expected named assets and nonnegative integral byte counts" });
    } else {
      checkLedger(byteLedger, failures);
    }
  }

  // 4. Client integration checks (C11, C++17, TS/Web, CLI).
  for (const name of contract.required_clients ?? []) {
    if (!clientChecks.some(client => client.name === name)) {
      failures.push({ code: "BROKEN_CLIENT", message: `missing required client '${name}'` });
    }
  }
  for (const client of clientChecks) {
    if (client.passed !== true) {
      failures.push({
        code: "BROKEN_CLIENT",
        message: `client '${client.name}' failed: ${client.reason ?? "non-zero exit"}`,
      });
    }
  }

  // 5. Watchdog-bounded command execution.
  for (const spec of commands) {
    const timeoutMs = spec.timeoutMs ?? 5000;
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs <= 0) {
      failures.push({ code: "TIMEOUT", message: "watchdog requires a positive timeout in ms" });
      continue;
    }
    const res = spawnSync(spec.cmd, spec.args ?? [], {
      cwd: spec.cwd,
      encoding: "utf8",
      timeout: timeoutMs,
      killSignal: "SIGKILL",
    });
    if (res.error?.code === "ETIMEDOUT" || res.signal === "SIGKILL") {
      failures.push({
        code: "TIMEOUT",
        message: `command '${spec.label ?? spec.cmd}' exceeded ${timeoutMs}ms watchdog and was terminated`,
      });
      continue;
    }
    if (res.status !== 0) {
      failures.push({
        code: spec.failureCode ?? "BROKEN_CLIENT",
        message: `command '${spec.label ?? spec.cmd}' exited with status ${res.status}: ${(res.stderr || res.stdout || "").trim().slice(0, 200)}`,
      });
      continue;
    }
    if (spec.expectedStdout !== undefined) {
      const got = res.stdout.trim();
      if (got !== String(spec.expectedStdout)) {
        failures.push({
          code: "WRONG_ANSWER",
          message: `command '${spec.label ?? spec.cmd}' stdout '${got}' != expected '${spec.expectedStdout}'`,
        });
      }
    }
  }

  return {
    passed: failures.length === 0,
    workload_id: contract.workload_id,
    contract_revision: contract.contract_revision,
    failure_count: failures.length,
    failures,
  };
}

function checkLedger(byteLedger, failures) {
  const seenIds = new Set();
  const embeddedIds = new Set();
  for (const item of byteLedger.items) {
    if (seenIds.has(item.id)) {
      failures.push({
        code: "DUPLICATED_ASSET",
        message: `duplicate byte-ledger item id '${item.id}'`,
      });
    }
    seenIds.add(item.id);
    for (const emb of item.embeds ?? []) {
      embeddedIds.add(emb);
    }
  }
  for (const item of byteLedger.items) {
    if (item.counted_in_total !== false && embeddedIds.has(item.id)) {
      failures.push({
        code: "DUPLICATED_ASSET",
        message: `resource '${item.id}' is already embedded inside another counted artifact (double-counting forbidden)`,
      });
    }
  }
  // Only assets reachable from a delivered file can be excluded as embedded.
  const assets = new Map(byteLedger.items.map(item => [item.id, item]));
  const pending = byteLedger.items.filter(item => item.counted_in_total !== false);
  const covered = new Set();
  while (pending.length) {
    const item = pending.pop();
    if (covered.has(item.id)) continue;
    covered.add(item.id);
    for (const id of item.embeds ?? []) {
      if (assets.has(id)) pending.push(assets.get(id));
      else failures.push({ code: "INVALID_LEDGER", message: `unknown embedded asset '${id}'` });
    }
  }
  if (covered.size !== assets.size) {
    failures.push({ code: "INVALID_LEDGER", message: "uncounted assets outside delivered files" });
  }
  const countedSum = byteLedger.items
    .filter((x) => x.counted_in_total !== false)
    .reduce((acc, x) => acc + x.bytes, 0);
  if (byteLedger.reported_total_bytes !== countedSum) {
    failures.push({
      code: "DUPLICATED_ASSET",
      message: `reported_total_bytes (${byteLedger.reported_total_bytes}) != deduplicated sum (${countedSum})`,
    });
  }
  if (
    typeof byteLedger.budget_bytes === "number" &&
    countedSum > byteLedger.budget_bytes
  ) {
    failures.push({
      code: "BUDGET_EXCEEDED",
      message: `total delivered bytes (${countedSum} B) exceeds decimal ceiling (${byteLedger.budget_bytes} B)`,
    });
  }
}
