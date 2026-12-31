import { readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { reportFailure } from "./report.mjs";

async function source(path) {
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(await readFile(path));
}

async function edition(tools, path) {
  for (let dir = dirname(resolve(path)); ; dir = dirname(dir)) {
    const file = join(dir, "slime.toml");
    try {
      return tools.profile(await source(file))?.edition ?? "0.5";
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
    if (dir === dirname(dir)) return "0.5";
  }
}

function print(value) {
  console.log(JSON.stringify(value, (_, v) => typeof v === "bigint" ? v.toString() : v, 2));
}

async function main(command, path) {
  const { openTools } = await import("./tools.mjs");
  const tools = await openTools();
  const text = await source(path);
  switch (command) {
    case "fmt":
      process.stdout.write(tools.format(text, await edition(tools, path)));
      break;
    case "lint": {
      const findings = tools.lint(text, await edition(tools, path));
      print(findings);
      if (findings.length) process.exitCode = 1;
      break;
    }
    case "profile":
      print(tools.profile(text));
      break;
    case "manifest":
      print(tools.manifest(text));
      break;
    case "cfg": {
      const { successors, entry } = JSON.parse(text);
      print(tools.analyze(successors, entry));
      break;
    }
  }
}

const [command, file, ...extra] = process.argv.slice(2);
if (!["fmt","lint","manifest","profile","cfg"].includes(command) || !file || extra.length) {
  console.error("usage: node tools/bootstrap/main.mjs fmt|lint|manifest|profile|cfg FILE");
  process.exitCode = 2;
} else {
  main(command, file).catch(error => reportFailure(command + " " + file, error));
}
