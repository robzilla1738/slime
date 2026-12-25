#!/usr/bin/env node
// Measures Blood v0.0.22 cold load/check and incremental warm check latencies at
// 1k, 10k, and 50k valid added dependency lines (W7 preparation for v0.4 Ticket 12).
// Writes strictly to a temp directory outside the repository.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const bloodBin = process.env.BLOOD_BIN ?? "/tmp/blood-toolchain/v0.0.22-macos-arm64/blood";
const strata = [1000, 10000, 50000];
const root = fs.mkdtempSync(path.join(os.tmpdir(), "blood-w7-latency-"));

function runMs(args, cwd) {
  const t0 = performance.now();
  const res = spawnSync(bloodBin, args, { cwd, encoding: "utf8" });
  const ms = performance.now() - t0;
  if (res.status !== 0) {
    throw new Error(`blood ${args.join(" ")} failed (${res.status}):\n${res.stderr || res.stdout}`);
  }
  return ms;
}

function makeSource(linesCount, { leafConst = 1, bodyMul = 3, sigType = "i64" } = {}) {
  const fnCount = Math.max(1, Math.floor((linesCount - 10) / 3));
  const parts = [
    "namespace bench.w7",
    `pub fn leaf_target(x: ${sigType}) -> ${sigType} { x * ${bodyMul} + ${leafConst} }`,
  ];
  for (let i = 0; i < fnCount; i++) {
    parts.push(`priv fn pad_${i}(x: i64) -> i64 {`);
    parts.push(`    x + ${i}`);
    parts.push("}");
  }
  parts.push("pub fn root() -> u8 {");
  parts.push("    let _ = leaf_target(42)");
  parts.push("    0");
  parts.push("}");
  return `${parts.join("\n")}\n`;
}

const results = [];
try {
  for (const lines of strata) {
    const dir = path.join(root, `proj-${lines}`);
    const db = path.join(root, `db-${lines}`);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, "package.blood"), `Package {\n    name: "w7-${lines}"\n    src: "."\n    entry: "bench.w7.root"\n    caps: []\n}\n`);
    const mainPath = path.join(dir, "main.blood");
    const baseSrc = makeSource(lines);
    const actualLines = baseSrc.split("\n").length - 1;
    fs.writeFileSync(mainPath, baseSrc);

    const loadMs = runMs(["--db", db, "load", dir], dir);
    const coldCheckMs = runMs(["--db", db, "check", dir], dir);
    fs.writeFileSync(mainPath, makeSource(lines, { leafConst: 2 }));
    const warmLeafMs = runMs(["--db", db, "check", dir], dir);
    fs.writeFileSync(mainPath, makeSource(lines, { leafConst: 2, bodyMul: 5 }));
    const warmBodyMs = runMs(["--db", db, "check", dir], dir);
    fs.writeFileSync(mainPath, makeSource(lines, { leafConst: 2, bodyMul: 5, sigType: "i32" }));
    const warmSigMs = runMs(["--db", db, "check", dir], dir);
    const buildMs = runMs(["--db", db, "build", "--release", "--opt", "3", "-o", path.join(dir, "bin")], dir);

    const row = {
      stratum: lines,
      actual_lines: actualLines,
      load_ms: Math.round(loadMs * 10) / 10,
      cold_check_ms: Math.round(coldCheckMs * 10) / 10,
      warm_leaf_ms: Math.round(warmLeafMs * 10) / 10,
      warm_body_ms: Math.round(warmBodyMs * 10) / 10,
      warm_sig_ms: Math.round(warmSigMs * 10) / 10,
      release_build_ms: Math.round(buildMs * 10) / 10,
    };
    results.push(row);
    console.log(JSON.stringify(row));
  }
} finally {
  fs.rmSync(root, { recursive: true, force: true });
}
