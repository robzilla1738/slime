// Record the shipped W9 Lens files, not compiler intermediates or system libraries.
// Build with apps/lens/web/build.mjs and tools/build_lens_native.sh first.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { arch, platform, release } from "node:os";
import { basename, dirname, resolve } from "node:path";
import { gzipSync } from "node:zlib";

const args = process.argv.slice(2);
const value = flag => {
  const at = args.indexOf(flag);
  if (at < 0) return null;
  assert(at + 1 < args.length, `${flag} needs a path`);
  const path = args[at + 1];
  args.splice(at, 2);
  return resolve(path);
};
const web = value("--web");
const desktop = value("--desktop");
const out = value("--out") ?? resolve("target/w9-lens-ledger.json");
const build = args.includes("--build");
if (build) args.splice(args.indexOf("--build"), 1);
const requireClean = args.includes("--require-clean");
if (requireClean) args.splice(args.indexOf("--require-clean"), 1);
assert.equal(args.length, 0, `unknown argument: ${args.join(" ")}`);
assert(web || desktop, "supply --web and/or --desktop");
if (requireClean) assert(build, "a clean release ledger must build its artifacts in the same run");
if (desktop) assert.equal(`${platform()}-${arch()}`, "linux-x64", "desktop W9 delivery requires Linux x86-64");

const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
const command = (...argv) => execFileSync(argv[0], argv.slice(1), { encoding: "utf8" }).trim();
const revision = command("git", "rev-parse", "HEAD");
const dirty = command("git", "status", "--porcelain").length > 0;
if (requireClean) assert(!dirty, "release ledger requires a clean checkout");
const compiler = resolve(process.env.SLIME ?? "target/debug/slime");
const compilerSha256 = build ? sha256(readFileSync(compiler)) : null;
if (build) {
  if (web) {
    assert.equal(basename(web), "lens.html", "web build output must be lens.html");
    execFileSync(process.execPath, ["apps/lens/web/build.mjs", dirname(web)], {
      stdio: "inherit", env: { ...process.env, SLIME: compiler },
    });
  }
  if (desktop) {
    assert.equal(basename(desktop), "lens-x11", "desktop build output must be lens-x11");
    execFileSync("bash", ["tools/build_lens_native.sh"], {
      stdio: "inherit", env: { ...process.env, SLIME: compiler, LENS_OUT: dirname(desktop) },
    });
  }
  if (requireClean) assert.equal(command("git", "status", "--porcelain"), "", "build modified the release checkout");
}
const artifact = path => {
  const bytes = readFileSync(path);
  assert(bytes.length < 1_000_000, `${path} exceeds the strict W9 decimal byte limit`);
  return { path, bytes: bytes.length, sha256: sha256(bytes) };
};
const report = {
  schema: "w9-lens-delivery-1",
  contract: "bench/v03/contracts/w9_lens.json",
  revision,
  dirty,
  build,
  compiler: build ? { path: compiler, sha256: compilerSha256 } : null,
  host: { platform: platform(), arch: arch(), release: release() },
  delivered: {},
};
if (web) {
  const bytes = readFileSync(web);
  assert(bytes.includes(Buffer.from("Content-Security-Policy")), "offline Lens page lacks its network policy");
  assert(bytes.includes(Buffer.from("const assets=")), "offline Lens page lacks bundled assets");
  report.delivered.offline_web = {
    ...artifact(web),
    gzip_bytes: gzipSync(bytes, { level: 9 }).length,
    files: 1,
  };
}
if (desktop) {
  const bytes = readFileSync(desktop);
  assert(bytes.subarray(0, 4).equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46])), "desktop Lens is not ELF");
  const dependencies = command("ldd", desktop).split("\n").map(line => line.trim());
  assert(!dependencies.some(line => line.includes("not found")), "desktop Lens has a missing runtime library");
  report.delivered.linux_x86_64_x11 = { ...artifact(desktop), files: 1, system_dependencies: dependencies };
}
mkdirSync(dirname(out), { recursive: true });
writeFileSync(out, `${JSON.stringify(report, null, 2)}\n`);
console.log(JSON.stringify({ report: out, revision, dirty,
  bytes: Object.fromEntries(Object.entries(report.delivered).map(([name, item]) => [name, item.bytes])) }));
