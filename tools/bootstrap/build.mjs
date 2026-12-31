// Only Rust, LLVM, Git and Node are needed on a fresh checkout.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { reportFailure } from "./report.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const out = resolve(root, "target/p10");
const target = resolve(process.env.CARGO_TARGET_DIR || join(root, "target"));
const seed = join(target, "release", process.platform === "win32" ? "slime.exe" : "slime");

function run(exe, args) {
  const start = performance.now();
  execFileSync(exe, args, { cwd: root, encoding: "utf8", stdio: ["ignore","inherit","inherit"] });
  return Math.round(performance.now() - start);
}

function file(path) {
  const bytes = readFileSync(path);
  return { bytes: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex") };
}

function build(dest) {
  const ms = run(seed, ["build", "packages/bootstrap_tools", "--locked", "--offline",
    "--lib", "--release", "--target", "web", "--out", dest]);
  const names = readdirSync(dest).filter(name => !name.startsWith(".")).sort();
  const files = Object.fromEntries(names.map(name => [name,file(join(dest,name))]));
  const bytes = Object.values(files).reduce((n, next) => n + next.bytes, 0);
  return { ms, files, bytes };
}

try {
  const ms = run("cargo", ["build", "--locked", "--release", "-p", "slime-cli"]);
  mkdirSync(out, { recursive: true });
  const first = build(out);
  const second = build(mkdtempSync(join(root,"target/p10-rebuild-")));
  if (JSON.stringify(first.files) !== JSON.stringify(second.files)) throw Error("tool outputs differ");
  const imports = WebAssembly.Module.imports(new WebAssembly.Module(readFileSync(join(out,"bootstrap.wasm"))));
  if (imports.some(i => i.kind !== "memory" || i.module !== "env" || i.name !== "memory")) {
    throw Error("unexpected host dependencies " + JSON.stringify(imports));
  }
  console.log(JSON.stringify({seed: {...file(seed), ms}, tools: first, repeatedMs: second.ms}, null, 2));
  run(process.execPath, ["--test", "tools/bootstrap/tests/contract.mjs"]);
} catch (error) {
  reportFailure("build", error);
}
