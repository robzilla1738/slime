"use strict";
/**
 * Shared onboarding helpers for VS Code:
 * - Scaffold starters using `slime new` (exact same sources/inputs as CLI and browser workspace)
 * - Open shared examples + sample input files from `onboarding/catalog.json`
 * - Explain compiler error codes via `slime explain <code> --json`
 */

const cp = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

function execSlime(command, args, cwd) {
  return new Promise((resolve, reject) => {
    cp.execFile(command, args, { cwd, maxBuffer: 4 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) {
        const msg = (stderr || stdout || err.message).trim();
        reject(new Error(msg));
        return;
      }
      resolve(stdout);
    });
  });
}

function findCatalogRoot(startDir) {
  const candidates = [];
  if (startDir) candidates.push(startDir);
  candidates.push(path.resolve(__dirname, "../../.."));
  for (const base of candidates) {
    let dir = base;
    for (let i = 0; i < 6; i++) {
      const cat = path.join(dir, "onboarding/catalog.json");
      if (fs.existsSync(cat)) return dir;
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  }
  return null;
}

function loadCatalog(workspaceDir) {
  const root = findCatalogRoot(workspaceDir);
  if (!root) return null;
  const catalog = JSON.parse(fs.readFileSync(path.join(root, "onboarding/catalog.json"), "utf8"));
  return { root, catalog };
}

async function explainCode(command, code) {
  const raw = await execSlime(command, ["explain", code.trim(), "--json"]);
  return JSON.parse(raw);
}

function formatExplanationMarkdown(info) {
  if (info.kind === "topic") {
    return `# ${info.topic}\n\n${info.summary}\n\n${info.body}\n`;
  }
  return [
    `# ${info.code} (${info.phase})`,
    "",
    info.summary,
    "",
    `**How to fix:** ${info.fix}`,
    "",
    "## Failing example",
    "```slime",
    info.failing,
    "```",
    "",
    "## Fixed example",
    "```slime",
    info.fixed,
    "```",
    "",
  ].join("\n");
}

async function scaffoldStarter(command, parentDir, name, template) {
  await execSlime(command, ["new", name, "--template", template], parentDir);
  return path.join(parentDir, name);
}

module.exports = {
  execSlime,
  explainCode,
  findCatalogRoot,
  formatExplanationMarkdown,
  loadCatalog,
  scaffoldStarter,
};
