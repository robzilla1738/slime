import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { run, success } from "./verify.mjs";

export const clock = () => process.hrtime.bigint();
export const elapsed = start => Number(clock() - start) / 1e6;
export const packagePath = entry => entry.probe.executable === "lens" ? "packages/lens_core" : "apps/slime_importer";

// Keep compiler and linker subprocesses in the measured interval. GNU time
// reports KiB. BSD time on macOS reports bytes. Neither includes the JS client.
function measured(cwd, dir, tag, program, args) {
  const file = join(dir, tag + ".usage");
  const darwin = process.platform === "darwin";
  const flags = darwin ? ["-l"] : ["-f", "%M"];
  const started = clock();
  if (!existsSync("/usr/bin/time")) {
    const result = run(cwd, program, args);
    return { result, ms: elapsed(started), peakBytes: null };
  }
  const result = run(cwd, "/usr/bin/time", [...flags, "-o", file, program, ...args]);
  const ms = elapsed(started);
  const report = readFileSync(file, "utf8");
  const peak = darwin ? report.match(/(\d+)\s+maximum resident set size/)?.[1] : report.trim().split("\n").at(-1);
  assert(Number(peak) > 0, report);
  return { result, ms, peakBytes: Number(peak) * (darwin ? 1 : 1024) };
}

function diagnostic(r, importer) {
  assert.equal(r.status, 1, r.stderr || r.stdout);
  if (importer) {
    const data = JSON.parse((r.stderr || r.stdout).trim().replace(/^error: /, ""));
    assert.equal(data.length, 1);
    const [{ code, message, primary_span: span }] = data;
    assert.equal(code, "E0203");
    assert.match(message, /decision_code.*not exported.*order_policy/);
    return { code, message, file: span.file, line: span.start_line, col: span.start_col };
  }
  const match = r.stderr.match(/lens\.hpp:(\d+):(\d+):[^\n]*error:[^\n]*\blens_matches_filter\b/);
  assert(match, r.stderr);
  return { code: "missing lens_matches_filter", file: "lens.hpp", line: +match[1], col: +match[2] };
}

// Mirrors the pinned native invocation, with the dev profile and JSON output
// for attribution. The independent release run uses v03/w7/build.mjs directly.
export function native(cwd, out, entry, stage, slime, profile, host) {
  mkdirSync(out);
  const pkg = packagePath(entry);
  const exe = join(out, entry.probe.executable);
  const importer = pkg === "apps/slime_importer";
  const args = ["build", join(cwd, pkg), "--lib", "--target", "native", "--" + profile,
    "--offline", "-o", out, "--json"];
  const compile = measured(cwd, out, "slime", slime, args);
  const info = { slimeMs: compile.ms, slimePeakBytes: compile.peakBytes };
  if (stage === "api_break" && importer) {
    assert(!existsSync(exe));
    return { info, error: diagnostic(compile.result, true) };
  }
  const build = JSON.parse(success(compile.result));
  assert(build.ok && build.profile === profile);
  const cxx = importer
    ? ["-std=c++17", "-O3", "-pthread", "-Wall", "-Wextra", "-Werror",
      "-I" + join(cwd, "runtime/slime-rt-native"), "-I" + out,
      join(cwd, pkg, "native/main.cpp"), join(out, "libslime_importer.a"), "-lsqlite3", "-o", exe]
    : ["-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror", "-I" + out,
      join(cwd, "apps/lens/native/cli.cpp"), join(out, "liblens_core.a"), "-o", exe];
  let link;
  if (host?.slotDir) {
    const script = host.driver ?? fileURLToPath(new URL("../../../tools/native_host.py", import.meta.url));
    link = measured(cwd, out, "host", "python3", [
      script, entry.probe.executable, out, "--cache", host.slotDir,
    ]);
    if (link.result.status === 0) info.hostObject = JSON.parse(link.result.stdout);
  } else if (host) {
    const start = clock();
    const {result,...decision} = host.link(out,cxx);
    link = {result,ms:elapsed(start),peakBytes:null};
    info.hostObject = decision;
  } else {
    link = measured(cwd, out, "host", "c++", cxx);
  }
  Object.assign(info, { cxxMs: link.ms, cxxPeakBytes: link.peakBytes, optimization: build.optimization });
  if (stage === "api_break") {
    assert(!existsSync(exe));
    return { info, error: diagnostic(link.result, false) };
  }
  success(link.result);
  return { info, exe };
}
