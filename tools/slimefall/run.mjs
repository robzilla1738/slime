// Runs every repro here and says how it behaves with the compiler you have now.
//   node run.mjs [filter]      SLIME=/path/to/slime overrides the compiler
// Each case is checked, tested in the VM, built as release WebAssembly and called.
// States: ok | wrong (runs, wrong answer or trap) | late (check passes, build fails) | rejected (check fails)
import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const slime = process.env.SLIME ?? path.join(here, "../../target/debug/slime");
const args = process.argv.slice(2);

const filter = args.find((a) => !a.startsWith("--")) ?? "";
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "slime-v03-"));
// Package builds update lockfiles. Keep the checkout and historical baseline immutable.
for (const folder of ["packages", "interop"])
  fs.cpSync(path.join(here, folder), path.join(tmp, folder), { recursive: true });
const run = (cmd, a, cwd = here) =>
  new Promise((r) => execFile(cmd, a, { cwd, timeout: 60000 }, (e, o, s) => r({ ok: !e, out: (o + s).trim() })));
const firstError = (s) => {
  const l = s.split("\n");
  const i = l.findIndex((x) => /MIR verification failed/.test(x));
  if (i >= 0) return `no location: ${(l[i + 1] ?? "").replace(/^\s*-\s*/, "")}`;
  return (l.find((x) => /error|undefined/i.test(x)) ?? l[0] ?? "").slice(0, 110);
};
const callF = async (dir) => {
  const f = fs.readdirSync(dir).find((x) => x.endsWith(".wasm"));
  try {
    const { instance } = await WebAssembly.instantiate(fs.readFileSync(path.join(dir, f)), {});
    return String(instance.exports.f(3) >>> 0);
  } catch (e) { return e.message; }
};

const jobs = [];
for (const f of fs.readdirSync(path.join(here, "cases")).filter((x) => x.endsWith(".slime")).sort()) {
  const file = path.join(here, "cases", f);
  const want = fs.readFileSync(file, "utf8").match(/expect f\(3\) = (\d+)/)[1];
  jobs.push({ name: `cases/${f.slice(0, -6)}`, go: () => source(file, want, true) });
}
for (const d of fs.readdirSync(path.join(here, "packages")).sort()) {
  const want = fs.readFileSync(path.join(here, "packages", d, "expect"), "utf8").match(/= (\d+)/)[1];
  jobs.push({ name: `packages/${d}`, go: () => source(path.join(tmp, "packages", d, "top"), want, false) });
}
for (const d of fs.readdirSync(path.join(here, "interop")).sort())
  jobs.push({ name: `interop/${d}`, go: () => interop(path.join(tmp, "interop", d)) });

for (const f of fs.readdirSync(path.join(here, "shaders")).sort())
  jobs.push({ name: `shaders/${f.slice(0, -6)}`, go: () => shader(path.join(here, "shaders", f)) });
jobs.push({ name: "picture/slime", go: () => picture(path.join(here, "picture/slime.slime")) });
for (const kind of ["release", "release_no_webgpu", "dev", "dev_no_webgpu"])
  jobs.push({ name: `webapp/${kind}`, go: () => webapp(kind) });

const gpu = (...a) => !process.env.WEBGPU && !args.includes("--gpu") && a.at(-1) !== "2d" ? Promise.resolve({ out: "not requested" }) : run(process.execPath, [path.join(here, "gpu.mjs"), ...a]).then((r) => ({ ...r, out: r.out.match(/^gpu: (.*)/m)?.[1] ?? firstError(r.out) }));

// The same f runs in the VM and in a compute shader.
async function shader(file) {
  const text = fs.readFileSync(file, "utf8");
  const want = text.match(/expect f\(3\) = (\d+)/)[1];
  const check = await run(slime, ["check", file]);
  if (!check.ok) return ["rejected", firstError(check.out)];
  const out = path.join(tmp, path.basename(file));
  const build = await run(slime, ["build", file, "--lib", "--target", "web", "--release", "--emit-shaders", "--out", out]);
  if (!build.ok) return ["late", firstError(build.out).replace(/^error: shader compile failed: /, "")];
  const cpu = (await run(slime, ["test", file])).ok ? "" : " (VM is wrong)";
  const wgsl = path.join(out, path.basename(file).replace(/slime$/, "wgsl"));
  const r = await gpu("value", wgsl);
  if (r.out === "not requested") return cpu ? ["wrong", cpu] : ["compiled", "VM passed, GPU execution not requested"];
  return r.ok && r.out === want && !cpu ? ["ok", ""] : ["wrong", `want ${want}, GPU got ${r.out}${cpu}`];
}

async function picture(file) {
  const out = path.join(tmp, "picture");
  const build = await run(slime, ["build", file, "--lib", "--target", "web", "--release", "--emit-shaders", "--out", out]);
  if (!build.ok) return ["late", firstError(build.out)];
  const r = await gpu("picture", path.join(out, "slime.wgsl"));
  return r.out === "not requested" ? ["compiled", "GPU execution not requested"] : [r.ok ? "ok" : "wrong", r.ok ? "" : r.out];
}

// The repository's own sample game, built the way the README says, or with --dev.
async function webapp(kind) {
  const out = path.join(tmp, `webapp_${kind}`);
  const root = path.join(here, "../..");
  const build = await run(slime, ["build", "apps/slime_asteroids/main.slime", "--target", "web", kind.startsWith("dev") ? "--dev" : "--release", "--bundle-html", "--out", out], root);
  if (!build.ok) return ["late", firstError(build.out)];
  const r = await gpu("page", path.join(out, "main.html"), ...(kind.endsWith("no_webgpu") ? ["2d"] : []));
  return r.out === "not requested" ? ["compiled", "GPU execution not requested"] : [r.ok ? "ok" : "wrong", r.ok ? "" : r.out];
}

async function source(target, want, vm) {
  const check = await run(slime, ["check", target]);
  if (!check.ok) return ["rejected", firstError(check.out)];
  const out = path.join(tmp, target.replace(/\W/g, "_"));
  const flags = vm ? [] : ["--locked", "--offline"];
  const build = await run(slime, ["build", target, "--lib", "--target", "web", "--release", ...flags, "--out", out]);
  if (!build.ok) return ["late", firstError(build.out)];
  const got = await callF(out);
  const test = vm ? await run(slime, ["test", target]) : { ok: got === want };
  const where = test.ok === (got === want) ? "" : test.ok ? " (VM is right)" : " (VM is wrong)";
  return got === want && test.ok ? ["ok", ""] : ["wrong", `want ${want}, got ${got}${where}`];
}

// Each interop folder has main.slime or a package, and a caller: main.c, or main.mjs that is given the output folder.
async function interop(dir) {
  const out = path.join(tmp, path.basename(dir));
  const src = fs.existsSync(path.join(dir, "slime.toml")) ? dir : path.join(dir, "main.slime");
  const c = fs.existsSync(path.join(dir, "main.c"));
  const build = await run(slime, ["build", src, "--lib", "--target", c ? "c" : "web", "--release", "--out", out]);
  if (!build.ok) return ["late", firstError(build.out)];
  let r;
  if (c) {
    const cc = await run("cc", [`-I${out}`, path.join(dir, "main.c"), path.join(out, "libmain.a"), "-lm", "-o", path.join(out, "a.out")]);
    if (!cc.ok) return ["late", firstError(cc.out)];
    r = await run(path.join(out, "a.out"), []);
  } else r = await run(process.execPath, [path.join(dir, "main.mjs"), out]);
  return [r.ok ? "ok" : "wrong", r.ok ? "" : r.out.split("\n").slice(-1)[0].slice(0, 130)];
}

const base = path.join(here, "baseline.txt");
const before = fs.existsSync(base)
  ? Object.fromEntries(fs.readFileSync(base, "utf8").split("\n").filter(Boolean).map((l) => l.split(/\s+/).slice(0, 2)))
  : {};
const queue = jobs.filter((j) => j.name.includes(filter));
const order = queue.map((j) => j.name);
const res = {};
await Promise.all([0, 1, 2, 3].map(async () => {
  for (let j; (j = queue.shift()); ) res[j.name] = await j.go();
}));
const count = {};
const lines = order.map((n) => {
  const [state, note] = res[n];
  count[state] = (count[state] ?? 0) + 1;
  const was = before[n] && before[n] !== state ? `  (was ${before[n]})` : "";
  return `${n.padEnd(38)} ${state.padEnd(9)}${was} ${note}`.trimEnd();
});
console.log(lines.join("\n"));
console.log("\n" + Object.entries(count).map(([k, v]) => `${v} ${k}`).join(", "));

const required = new Set(fs.readFileSync(path.join(here, "passing.txt"), "utf8").trim().split(/\s+/));
const diagnostics = new Map([
  ["packages/undeclared_module", "error[E0203]: cannot find module"],
  ["cases/11_match_mut_binding", "error[E0407]: use of moved value `e` of type `E`"],
  ["cases/11_repeat_non_copy", "error[E0407]: array repetition would copy a non-Copy value of type `S`"],
]);
if (!filter) {
  for (const name of diagnostics.keys()) if (!res[name]) throw new Error("missing negative case " + name);
  for (const name of required) if (!res[name]) throw new Error("missing case " + name);
}
if (!order.length || order.some(name => {
  const [state, note] = res[name];
  if (state === "wrong" || state === "late") return true;
  if (name.startsWith("shaders/") || name.startsWith("picture/") || name.startsWith("webapp/"))
    return state !== "ok" && state !== "compiled";
  if (diagnostics.has(name)) return state !== "rejected" || !note.includes(diagnostics.get(name));
  if (state === "rejected" && !note.includes("error")) return true;
  return (before[name] === "ok" || required.has(name)) && state !== "ok";
})) process.exitCode = 1;
fs.rmSync(tmp, { recursive: true, force: true });
