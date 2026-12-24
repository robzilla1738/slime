// Reviewer-only material. The public fixture generator must never import this module.
import assert from "node:assert/strict";
import { createHash, randomInt } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { registeredManifestSha256, verifyContractManifest } from "./evaluate.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const manifest = verifyContractManifest(root);
const reserved = new Set(manifest.evaluation.retired_public_seeds);
const workloads = [];
for (const [id, entry] of Object.entries(manifest.contracts)) {
  const contract = JSON.parse(fs.readFileSync(path.join(root, entry.file), "utf8"));
  if (contract.evaluation_seeds === "reviewer_draw") workloads.push(id);
  for (const seed of contract.public_dev_seeds ?? []) reserved.add(seed);
}

const digest = bytes => createHash("sha256").update(bytes).digest("hex");

export function createDraw() {
  const used = new Set(reserved);
  const seeds = {};
  for (const id of workloads) {
    seeds[id] = [];
    while (seeds[id].length < manifest.evaluation.seeds_per_seeded_workload) {
      const seed = randomInt(1, 2 ** 32);
      if (used.has(seed)) continue;
      used.add(seed);
      seeds[id].push(seed);
    }
  }
  return JSON.stringify({ contract_manifest_sha256: registeredManifestSha256, seeds }) + "\n";
}

export function verifyDraw(bytes, commitment) {
  assert.equal(digest(bytes), commitment, "draw differs from the public commitment");
  const draw = JSON.parse(bytes);
  assert.equal(draw.contract_manifest_sha256, registeredManifestSha256);
  assert.deepEqual(Object.keys(draw.seeds).sort(), [...workloads].sort());
  const used = new Set(reserved);
  for (const seeds of Object.values(draw.seeds)) {
    assert.ok(Array.isArray(seeds) && seeds.length === manifest.evaluation.seeds_per_seeded_workload);
    for (const seed of seeds) {
      assert.ok(Number.isInteger(seed) && seed > 0 && seed < 2 ** 32, "invalid evaluation seed");
      assert.ok(!used.has(seed), "duplicate, retired or public seed");
      used.add(seed);
    }
  }
  return draw.seeds;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [mode, file, commitment] = process.argv.slice(2);
  if (mode === "create" && file && !commitment) {
    const relative = path.relative(fs.realpathSync(root), fs.realpathSync(path.dirname(file)));
    assert.ok(relative === ".." || relative.startsWith("../"), "store private draw outside the checkout");
    const bytes = createDraw();
    fs.writeFileSync(file, bytes, { flag: "wx", mode: 0o600 });
    console.log(digest(bytes));
  } else if (mode === "verify" && file && commitment) {
    verifyDraw(fs.readFileSync(file), commitment);
    console.log("Reviewer draw matches the registered kit and supplied commitment.");
  } else {
    throw new Error("expected create PRIVATE_PATH or verify REVEALED_PATH PUBLIC_SHA256");
  }
}
