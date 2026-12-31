#!/usr/bin/env node
// Keeps site/examples.mjs `source` fields single-sourced from onboarding/examples/*.slime
// and verifies metadata parity with onboarding/catalog.json.
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const mode = process.argv[2] ?? "--check";
if (mode !== "--check" && mode !== "--write") {
  console.error("usage: node tools/sync_onboarding_examples.mjs [--check|--write]");
  process.exit(2);
}

const root = resolve(import.meta.dirname, "..");
const catalog = JSON.parse(readFileSync(resolve(root, "onboarding/catalog.json"), "utf8"));
const sitePath = resolve(root, "site/examples.mjs");
const { EXAMPLES } = await import(pathToFileURL(sitePath).href);

const escapeTemplate = (src) =>
  src.replaceAll("\\", "\\\\").replaceAll("`", "\\`").replaceAll("${", "\\${");

const byId = new Map(EXAMPLES.map((ex) => [ex.id, ex]));
const errors = [];

if (catalog.examples.length !== EXAMPLES.length) {
  errors.push(`count mismatch: catalog=${catalog.examples.length} site=${EXAMPLES.length}`);
}

let text = readFileSync(sitePath, "utf8");
let updated = false;

for (let i = 0; i < catalog.examples.length; i++) {
  const cat = catalog.examples[i];
  const ex = byId.get(cat.id);
  if (!ex) {
    errors.push(`missing example in site/examples.mjs: ${cat.id}`);
    continue;
  }
  if (EXAMPLES[i]?.id !== cat.id) {
    errors.push(`order mismatch at index ${i}: catalog=${cat.id} site=${EXAMPLES[i]?.id}`);
  }
  for (const [siteKey, catKey] of [
    ["label", "label"],
    ["entry", "entry"],
    ["defaultTab", "default_tab"],
    ["summary", "summary"],
  ]) {
    if (ex[siteKey] !== cat[catKey]) {
      errors.push(`${cat.id}.${siteKey} drift: site=${JSON.stringify(ex[siteKey])} catalog=${JSON.stringify(cat[catKey])}`);
    }
  }
  const disk = readFileSync(resolve(root, cat.source), "utf8");
  if (ex.source === disk) continue;
  if (mode === "--check") {
    errors.push(`${cat.id}.source drifted from ${cat.source} (run: node tools/sync_onboarding_examples.mjs --write)`);
    continue;
  }
  const idMarker = `id: "${cat.id}"`;
  const idPos = text.indexOf(idMarker);
  if (idPos < 0) {
    errors.push(`could not locate ${idMarker} in site/examples.mjs`);
    continue;
  }
  const srcKey = "\n    source: `";
  const srcStart = text.indexOf(srcKey, idPos);
  if (srcStart < 0) {
    errors.push(`could not locate source template for ${cat.id}`);
    continue;
  }
  const valStart = srcStart + srcKey.length;
  let end = valStart;
  while (end < text.length) {
    if (text[end] === "\\") {
      end += 2;
      continue;
    }
    if (text[end] === "`") break;
    end++;
  }
  if (end >= text.length) {
    errors.push(`unterminated source template for ${cat.id}`);
    continue;
  }
  text = text.slice(0, valStart) + escapeTemplate(disk) + text.slice(end);
  updated = true;
}

if (errors.length > 0) {
  for (const err of errors) console.error(err);
  process.exit(1);
}
if (mode === "--write" && updated) {
  writeFileSync(sitePath, text, "utf8");
  console.log(`synced site/examples.mjs from onboarding/examples/*.slime (${catalog.examples.length} examples)`);
} else {
  console.log(`onboarding examples in sync (${catalog.examples.length}/${catalog.examples.length})`);
}
