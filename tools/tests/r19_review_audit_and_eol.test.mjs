import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

const root = path.resolve(import.meta.dirname, "../..");

test("workflow YAML files enforce LF endings and match REVIEWED_WORKFLOW pin", () => {
  const wfDir = path.join(root, ".github/workflows");
  for (const name of fs.readdirSync(wfDir)) {
    if (!name.endsWith(".yml")) continue;
    const raw = fs.readFileSync(path.join(wfDir, name));
    assert.equal(raw.includes(0x0d), false, `${name} contains CR byte`);
  }
  const attr = execFileSync(
    "git",
    ["check-attr", "eol", "--", ".github/workflows/ci.yml"],
    { cwd: root, encoding: "utf8" },
  );
  assert.match(attr, /eol:\s*lf/);

  const ciBytes = fs.readFileSync(path.join(wfDir, "ci.yml"));
  const digest = crypto.createHash("sha256").update(ciBytes).digest("hex");
  const auditPy = fs.readFileSync(path.join(root, "bench/v008/ci/audit.py"), "utf8");
  const match = auditPy.match(/REVIEWED_WORKFLOW\s*=\s*"([0-9a-f]{64})"/);
  assert.ok(match, "REVIEWED_WORKFLOW pin missing in audit.py");
  assert.equal(match[1], digest, "audit.py REVIEWED_WORKFLOW does not match ci.yml SHA-256");
});

test("every CI job declares a positive timeout-minutes and ARM64 kit gate matches package-kit.sh", () => {
  const ci = fs.readFileSync(path.join(root, ".github/workflows/ci.yml"), "utf8");
  const jobsSection = ci.split(/^jobs:\s*$/m)[1];
  assert.ok(jobsSection, "jobs section missing");
  const jobHeaders = [...jobsSection.matchAll(/^  ([a-z0-9-]+):\s*$/gm)];
  assert.ok(jobHeaders.length >= 8, `expected >=8 jobs, found ${jobHeaders.length}`);
  for (let i = 0; i < jobHeaders.length; i++) {
    const start = jobHeaders[i].index;
    const end = i + 1 < jobHeaders.length ? jobHeaders[i + 1].index : jobsSection.length;
    const block = jobsSection.slice(start, end);
    const timeoutMatch = block.match(/^    timeout-minutes:\s*(\d+)\s*$/m);
    assert.ok(timeoutMatch, `job ${jobHeaders[i][1]} missing timeout-minutes`);
    assert.ok(Number(timeoutMatch[1]) > 0, `job ${jobHeaders[i][1]} timeout-minutes must be > 0`);
  }

  const pkgKit = fs.readFileSync(path.join(root, "tools/dist/package-kit.sh"), "utf8");
  assert.match(pkgKit, /"Linux x86_64"\)/);
  assert.match(pkgKit, /"Darwin arm64"\)/);
  assert.match(
    ci,
    /Qualify the complete offline development kit[\s\S]*?matrix\.arch == 'ARM64'/,
  );
});
