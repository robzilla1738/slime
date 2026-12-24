#!/usr/bin/env node
// Optional integration gate. Run from the repository root with SPIR-V Tools
// and DXC on PATH. Outputs and a machine-readable report live in a fresh folder.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { parseArgs } from "node:util";

const { values } = parseArgs({ options: {
  out: { type: "string" },
  strict: { type: "boolean", default: false },
} });
const slime = process.env.SLIME || "slime";
const output = resolve(values.out || tmpdir());
mkdirSync(output, { recursive: true });
const run = mkdtempSync(join(output, "slime-shaders-"));
console.log(`Artifacts: ${run}`);

function execute(program, args) {
  const result = spawnSync(program, args, { encoding: "utf8", timeout: 120_000 });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const reason = result.signal || `exit ${result.status}`;
    throw new Error(`${program} ${args.join(" ")} (${reason})\n${result.stderr}${result.stdout}`);
  }
  if (result.stderr.trim()) process.stderr.write(result.stderr);
  return result;
}

function invoke(program, ...args) {
  return execute(program, args).stdout;
}

function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

const stages = {
  GLCompute: ["cs_6_0", "Compute"],
  Vertex: ["vs_6_0", "Vertex"],
  Fragment: ["ps_6_0", "Pixel"],
};

function validateSpirv(file, expected) {
  invoke("spirv-val", "--target-env", "vulkan1.1", file);
  const assembly = invoke("spirv-dis", "--raw-id", "--no-header", file);
  const actual = [...assembly.matchAll(/^\s*OpEntryPoint (\w+) %\d+ "([^"]+)"/gm)]
    .map(([, stage, name]) => `${stage}:${name}`).sort();
  const wanted = Object.entries(expected).map(([stage, name]) => `${stage}:${name}`).sort();
  if (actual.join() !== wanted.join()) {
    throw new Error(`SPIR-V entry points [${actual}] differ from expected [${wanted}]`);
  }
}

function validateHlsl(file, stage, entry) {
  const [profile, label] = stages[stage];
  const binary = `${file}.${entry}.dxil`;
  const flags = values.strict ? ["-Ges", "-WX"] : ["-Ges"];
  const compile = execute("dxc", [...flags, "-T", profile, "-E", entry, "-Fo", binary, file]);
  const dump = invoke("dxc", "-dumpbin", binary);
  const lines = dump.split(/\r?\n/).map(line => line.trim());
  if (!lines.includes(`; ${label} Shader`) || !lines.includes(`; EntryFunctionName: ${entry}`)) {
    throw new Error(`Unexpected stage or entry point in ${binary}`);
  }
  return { entry, profile, dxil_sha256: sha256(binary), diagnostics: compile.stderr.trim() };
}

const dir = "tools/slimefall/shaders";
const cases = readdirSync(dir).filter(name => name.endsWith(".slime")).sort()
  .map(name => [join(dir, name), { GLCompute: "on_gpu" }]);
if (cases.length < 22) throw new Error("Incomplete Slimefall compute suite");
cases.push(
  ["tools/slimefall/picture/slime.slime", { Vertex: "vs", Fragment: "fs" }],
  ["apps/lens/web/chart.slime", { Vertex: "histogram", Fragment: "shade" }],
  ["apps/slime_asteroids/main.slime", { Vertex: "glow_vert", Fragment: "glow_frag" }],
);

const report = {
  compiler: invoke(slime, "--version").trim(),
  spirv: invoke("spirv-val", "--version").split("\n")[0],
  dxc: invoke("dxc", "--version").trim(),
  warnings_as_errors: values.strict,
  modules: [],
};
for (const [source, expected] of cases) {
  const record = { source, expected, entries: [], errors: [] };
  report.modules.push(record);
  const dest = join(run, source);
  const prefix = join(dest, basename(source, ".slime"));
  const check = action => {
    try {
      action();
      return true;
    } catch (error) {
      record.errors.push(error.message);
      console.error(`FAIL ${source}\n${error.message}`);
      process.exitCode = 1;
      return false;
    }
  };
  const built = check(() => {
    record.source_sha256 = sha256(source);
    invoke(slime, "build", resolve(source), "--lib", "--target", "web",
      "--release", "--emit-shaders", "--out", dest);
  });
  if (!built) continue;
  check(() => {
    validateSpirv(`${prefix}.spv`, expected);
    record.spirv_sha256 = sha256(`${prefix}.spv`);
  });
  check(() => { record.hlsl_sha256 = sha256(`${prefix}.hlsl`); });
  for (const [stage, entry] of Object.entries(expected)) {
    check(() => record.entries.push(validateHlsl(`${prefix}.hlsl`, stage, entry)));
  }
  if (!record.errors.length) console.log(`PASS ${source}`);
}
writeFileSync(join(run, "report.json"), JSON.stringify(report, null, 2) + "\n");
const spirv = report.modules.filter(module => module.spirv_sha256).length;
const total = cases.reduce((sum, [, entries]) => sum + Object.keys(entries).length, 0);
const entries = report.modules.flatMap(module => module.entries);
const diagnosticCount = entries.filter(entry => entry.diagnostics).length;
console.log(`${spirv}/${cases.length} SPIR-V modules, ${entries.length}/${total} DXIL entry points passed`);
if (diagnosticCount) console.log(`DXC emitted diagnostics for ${diagnosticCount} successful entries`);
