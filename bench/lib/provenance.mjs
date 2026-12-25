// Strict source-to-binary provenance, clean-worktree, staleness, and host
// environment inspection for Ticket 01 (`bench/run_benchmarks.mjs`).

import crypto from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export class ProvenanceError extends Error {
  constructor(code, message, details = {}) {
    super(`[${code}] ${message}`);
    this.name = "ProvenanceError";
    this.code = code;
    this.details = details;
  }
}

export function prepareRunDirectory(requested, sourceRoots) {
  // Resolve the existing ancestor first, including symlinks above missing directories.
  let ancestor = path.resolve(requested);
  while (!fs.existsSync(ancestor)) ancestor = path.dirname(ancestor);
  const outDir = path.resolve(fs.realpathSync(ancestor), path.relative(ancestor, path.resolve(requested)));
  for (const root of sourceRoots) {
    const relative = path.relative(fs.realpathSync(root), outDir);
    if (relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative)) {
      throw new ProvenanceError("UNPUBLISHABLE_IN_TREE", `benchmark output inside source tree: ${outDir}`);
    }
  }
  fs.mkdirSync(outDir, { recursive: true });
  if (fs.readdirSync(outDir).length) throw new Error(`output directory is not empty: ${outDir}`);
  return outDir;
}

export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

export function sha256String(text) {
  return crypto.createHash("sha256").update(text, "utf8").digest("hex");
}

function tryExec(cmd, args, cwd) {
  const res = spawnSync(cmd, args, { cwd, encoding: "utf8" });
  if (res.status !== 0) return null;
  return res.stdout.trim();
}

/**
 * Inspects git HEAD, tree SHA, and worktree cleanliness INCLUDING untracked files.
 */
export function inspectGitProvenance(repoRoot) {
  const gitRev = execFileSync("git", ["rev-parse", "HEAD"], {
    cwd: repoRoot,
    encoding: "utf8",
  }).trim();
  const gitRevShort = gitRev.slice(0, 7);
  const gitTreeSha = execFileSync("git", ["rev-parse", "HEAD^{tree}"], {
    cwd: repoRoot,
    encoding: "utf8",
  }).trim();
  const porcelain = execFileSync("git", ["status", "--porcelain=v1", "-uall"], {
    cwd: repoRoot,
    encoding: "utf8",
  });
  const dirtyFiles = [];
  const untrackedFiles = [];
  for (const rawLine of porcelain.split("\n")) {
    if (!rawLine) continue;
    const status = rawLine.slice(0, 2);
    const file = rawLine.slice(3);
    if (status === "??") {
      untrackedFiles.push(file);
    } else {
      dirtyFiles.push(file);
    }
  }
  const gitDirty = dirtyFiles.length > 0 || untrackedFiles.length > 0;
  return {
    git_rev: gitRev,
    git_rev_short: gitRevShort,
    git_tree_sha: gitTreeSha,
    git_dirty: gitDirty,
    dirty_files: dirtyFiles,
    untracked_files: untrackedFiles,
  };
}

const SKIP_DIRS = new Set(["target", ".git", "node_modules"]);

/**
 * Finds the newest mtime across compiler source inputs (`Cargo.toml`, `Cargo.lock`, `crates/`).
 */
export function newestCompilerSourceMtime(repoRoot) {
  let newestMs = 0;
  let newestPath = null;

  function scan(p) {
    let st;
    try {
      st = fs.lstatSync(p);
    } catch {
      return;
    }
    if (st.isSymbolicLink()) return;
    if (st.isDirectory()) {
      const base = path.basename(p);
      if (SKIP_DIRS.has(base)) return;
      for (const entry of fs.readdirSync(p)) {
        scan(path.join(p, entry));
      }
      return;
    }
    if (st.isFile() && st.mtimeMs > newestMs) {
      newestMs = st.mtimeMs;
      newestPath = path.relative(repoRoot, p);
    }
  }

  for (const rootItem of ["Cargo.toml", "Cargo.lock", "crates"]) {
    scan(path.join(repoRoot, rootItem));
  }
  return { mtimeMs: newestMs, path: newestPath };
}

export function sidecarPathForBin(binPath) {
  return `${binPath}.slime-provenance.json`;
}

/**
 * Builds `slime` from source via `cargo build [--release] -p slime-cli --message-format=json`
 * and resolves the exact executable from Cargo's JSON build messages.
 */
export function buildSlimeCliFromSource(repoRoot, { profile = "release", gitInfo, targetDir }) {
  const args = ["build", "--locked", "-p", "slime-cli", "--message-format=json"];
  if (profile === "release") {
    args.push("--release");
  } else if (profile !== "debug") {
    throw new ProvenanceError("INVALID_PROFILE", `unsupported build profile '${profile}'`);
  }
  if (targetDir) args.push("--target-dir", targetDir);
  const res = spawnSync("cargo", args, {
    cwd: repoRoot,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  if (res.status !== 0) {
    throw new ProvenanceError(
      "BUILD_FAILED",
      `cargo ${args.join(" ")} failed with exit ${res.status}`,
      { stderr: res.stderr.slice(-2000) },
    );
  }
  let resolvedExe = null;
  for (const line of res.stdout.split("\n")) {
    if (!line.startsWith("{")) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    if (
      msg.reason === "compiler-artifact" &&
      msg.target?.name === "slime" &&
      typeof msg.executable === "string" &&
      msg.executable.length > 0
    ) {
      resolvedExe = msg.executable;
    }
  }
  if (!resolvedExe || !fs.existsSync(resolvedExe)) {
    throw new ProvenanceError(
      "CLI_UNRESOLVED",
      "could not resolve `slime` executable from cargo build JSON output",
    );
  }

  const versionOut = execFileSync(resolvedExe, ["--version"], {
    cwd: repoRoot,
    encoding: "utf8",
  }).trim();
  const sha256 = sha256File(resolvedExe);
  const sidecar = {
    schema_version: 1,
    git_rev: gitInfo.git_rev,
    git_tree_sha: gitInfo.git_tree_sha,
    git_dirty: gitInfo.git_dirty,
    profile,
    executable: path.resolve(resolvedExe),
    cli_version: versionOut,
    cli_sha256: sha256,
    built_at_utc: new Date().toISOString(),
    build_invocation: ["cargo", ...args],
  };
  try {
    fs.writeFileSync(sidecarPathForBin(resolvedExe), `${JSON.stringify(sidecar, null, 2)}\n`);
  } catch {
    // Non-fatal if binary lives in read-only directory.
  }
  return {
    path: path.resolve(resolvedExe),
    version: versionOut,
    profile,
    sha256,
    rebuilt: true,
    stale: false,
    stale_reason: null,
    build_invocation: ["cargo", ...args],
  };
}

/**
 * Resolves and strictly validates the `slime` CLI binary against git provenance,
 * requested commit, expected digest, and staleness gates.
 *
 * Enforces all 4 mandatory Ticket 01 publication blockers when `publish === true`:
 * 1. Dirty/untracked worktree (`DIRTY_WORKTREE`)
 * 2. Wrong commit (`WRONG_COMMIT`)
 * 3. Stale or unverified CLI binary (`STALE_CLI`)
 * 4. Executable digest mismatch (`CHECKSUM_MISMATCH`)
 */
export function resolveAndVerifySlimeCli(
  repoRoot,
  {
    profile = "release",
    rebuild = true,
    slimeBin = null,
    expectedRev = null,
    expectedTreeSha = null,
    expectedSha256 = null,
    publish = false,
    allowDirty = false,
    outputDir = null,
  } = {},
) {
  const gitInfo = inspectGitProvenance(repoRoot);

  // Gate 1: Wrong commit / tree SHA check (always enforced whenever expectedRev/Tree is passed).
  if (expectedRev && !gitInfo.git_rev.startsWith(expectedRev)) {
    throw new ProvenanceError(
      "WRONG_COMMIT",
      `HEAD is ${gitInfo.git_rev} but expected ${expectedRev}`,
      { actual: gitInfo.git_rev, expected: expectedRev },
    );
  }
  if (expectedTreeSha && !gitInfo.git_tree_sha.startsWith(expectedTreeSha)) {
    throw new ProvenanceError(
      "WRONG_COMMIT",
      `HEAD tree SHA is ${gitInfo.git_tree_sha} but expected ${expectedTreeSha}`,
      { actual: gitInfo.git_tree_sha, expected: expectedTreeSha },
    );
  }

  // Gate 2: Clean worktree check (strict on --publish; also rejects untracked inputs).
  if (publish && gitInfo.git_dirty) {
    throw new ProvenanceError(
      "DIRTY_WORKTREE",
      `refusing publishable benchmark run on dirty worktree (${gitInfo.dirty_files.length} modified, ${gitInfo.untracked_files.length} untracked)`,
      {
        dirty_files: gitInfo.dirty_files.slice(0, 20),
        untracked_files: gitInfo.untracked_files.slice(0, 20),
      },
    );
  }
  if (!publish && !allowDirty && gitInfo.git_dirty) {
    throw new ProvenanceError(
      "DIRTY_WORKTREE",
      `worktree is dirty (${gitInfo.dirty_files.length} modified, ${gitInfo.untracked_files.length} untracked); pass --dev-scratch / --allow-dirty for non-publishable runs`,
      {
        dirty_files: gitInfo.dirty_files.slice(0, 20),
        untracked_files: gitInfo.untracked_files.slice(0, 20),
      },
    );
  }

  let cliInfo;
  if (rebuild && !slimeBin) {
    // A fresh Cargo target prevents an incremental cache from supplying a stale executable.
    const targetDir = publish ? fs.mkdtempSync(path.join(outputDir ?? os.tmpdir(), "compiler-")) : null;
    cliInfo = buildSlimeCliFromSource(repoRoot, { profile, gitInfo, targetDir });
  } else {
    const candidate = slimeBin
      ? path.resolve(repoRoot, slimeBin)
      : path.join(repoRoot, "target", profile, "slime");
    if (!fs.existsSync(candidate)) {
      throw new ProvenanceError(
        "STALE_CLI",
        `slime binary not found at ${candidate}; rebuild from source`,
        { path: candidate },
      );
    }
    const verRes = spawnSync(candidate, ["--version"], { cwd: repoRoot, encoding: "utf8" });
    if (verRes.status !== 0 || !verRes.stdout.trim()) {
      throw new ProvenanceError(
        "INVALID_CLI",
        `slime binary at ${candidate} failed --version (exit ${verRes.status})`,
        { stderr: verRes.stderr },
      );
    }
    const sha256 = sha256File(candidate);
    const binMtime = fs.statSync(candidate).mtimeMs;
    const newestSrc = newestCompilerSourceMtime(repoRoot);
    let stale = false;
    let staleReason = null;

    // Check sidecar provenance first, then mtime staleness.
    const scPath = sidecarPathForBin(candidate);
    if (fs.existsSync(scPath)) {
      try {
        const sc = JSON.parse(fs.readFileSync(scPath, "utf8"));
        if (sc.schema_version !== 1 || sc.git_dirty !== false) {
          stale = true;
          staleReason = "sidecar does not establish a clean source build";
        } else if (sc.cli_version !== verRes.stdout.trim()) {
          stale = true;
          staleReason = "CLI version differs from the recorded build";
        } else if (sc.cli_sha256 !== sha256) {
          stale = true;
          staleReason = `binary sha256 ${sha256.slice(0, 12)} differs from sidecar ${String(sc.cli_sha256).slice(0, 12)}`;
        } else if (sc.git_rev !== gitInfo.git_rev || sc.git_tree_sha !== gitInfo.git_tree_sha) {
          stale = true;
          staleReason = `binary built at ${sc.git_rev?.slice(0, 7)} (tree ${sc.git_tree_sha?.slice(0, 7)}), current HEAD is ${gitInfo.git_rev_short} (tree ${gitInfo.git_tree_sha.slice(0, 7)})`;
        } else if (sc.profile !== profile) {
          stale = true;
          staleReason = `binary built with profile '${sc.profile}', requested '${profile}'`;
        }
      } catch {
        stale = true;
        staleReason = `corrupt provenance sidecar at ${scPath}`;
      }
    } else {
      stale = true;
      staleReason = `missing provenance sidecar for unbuilt binary ${candidate}; rebuild from source for publishable runs`;
    }

    if (!stale && newestSrc.mtimeMs > binMtime + 1) {
      stale = true;
      staleReason = `source file ${newestSrc.path} is newer than ${candidate}`;
    }

    if (stale && publish) {
      throw new ProvenanceError("STALE_CLI", `stale slime CLI: ${staleReason}`, {
        path: candidate,
        stale_reason: staleReason,
      });
    }

    cliInfo = {
      path: candidate,
      version: verRes.stdout.trim(),
      profile,
      sha256,
      rebuilt: false,
      stale,
      stale_reason: staleReason,
      build_invocation: null,
    };
  }

  // Gate 4: Executable digest check.
  if (expectedSha256 && cliInfo.sha256 !== expectedSha256.toLowerCase()) {
    throw new ProvenanceError(
      "CHECKSUM_MISMATCH",
      `slime CLI sha256 ${cliInfo.sha256} does not match expected ${expectedSha256}`,
      { actual: cliInfo.sha256, expected: expectedSha256 },
    );
  }

  if (publish && !cliInfo.rebuilt) {
    throw new ProvenanceError("REBUILD_REQUIRED", "publication requires a fresh locked Cargo build");
  }
  const publishable = publish && !gitInfo.git_dirty && !cliInfo.stale;
  return {
    git: gitInfo,
    cli: cliInfo,
    publishable,
  };
}

export function resolveTargetCpuInfo(requestedCpu = null, repoRoot = process.cwd()) {
  const requested = requestedCpu ?? (
    process.arch === "x64"
      ? "generic"
      : process.platform === "darwin" && process.arch === "arm64"
        ? "apple-m1"
        : "generic"
  );
  const args = ["-S", "-emit-llvm", "-x", "c", "-", "-o", "-"];
  if (requested === "x86-64-v3") args.unshift("-march=x86-64-v3");
  else if (requested === "apple-m1") args.unshift("-mcpu=apple-m1");
  else if (requested === "native") args.unshift(process.arch === "x64" ? "-march=native" : "-mcpu=native");
  const res = spawnSync("clang", args, {
    cwd: repoRoot,
    input: "void __slime_probe(void) {}\n",
    encoding: "utf8",
  });
  const text = `${res.stdout ?? ""}`;
  let resolvedCpu = requested;
  let features = [];
  for (const line of text.split("\n")) {
    if (!line.startsWith("attributes #0 ")) continue;
    const cpuMatch = line.match(/"target-cpu"="([^"]+)"/);
    if (cpuMatch) resolvedCpu = cpuMatch[1];
    const featMatch = line.match(/"target-features"="([^"]+)"/);
    if (featMatch) features = featMatch[1].split(",").filter(Boolean);
    break;
  }
  return { requested, resolved_cpu: resolvedCpu, target_features: features };
}

export function collectHostEnvironment(repoRoot, { targetCpu = null } = {}) {
  let cpuFlags = [];
  try {
    const cpuinfo = fs.readFileSync("/proc/cpuinfo", "utf8");
    const m = cpuinfo.match(/^flags\s*:\s*(.+)$/m);
    if (m) cpuFlags = m[1].trim().split(/\s+/);
  } catch {
    // Non-Linux fallback
  }

  let governor = "unavailable (virtualized / no cpufreq)";
  try {
    governor = fs
      .readFileSync("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor", "utf8")
      .trim();
  } catch {
    // Expected in KVM container/VM
  }

  const cpuModel = os.cpus()[0]?.model ?? "unknown";
  const hostSlug = `${os.platform()}-${os.arch()}-${cpuModel
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "")
    .slice(0, 18)}`;

  const cargoLockPath = path.join(repoRoot, "Cargo.lock");
  const cargoLockSha = fs.existsSync(cargoLockPath) ? sha256File(cargoLockPath) : null;

  return {
    host_id: hostSlug,
    platform: os.platform(),
    arch: os.arch(),
    kernel_release: os.release(),
    cpus: os.cpus().length,
    cpu_model: cpuModel,
    target_cpu: resolveTargetCpuInfo(targetCpu, repoRoot),
    cpu_flags_sample: cpuFlags.filter((f) =>
      /^(sse2|sse4_1|sse4_2|avx|avx2|fma|avx512f|avx512dq|avx512bw|avx512vl|bmi1|bmi2|popcnt)$/.test(
        f,
      ),
    ),
    cpu_governor: governor,
    allocator:
      os.platform() === "darwin"
        ? {
            slime_native: "libSystem malloc/free via LLVM extern @malloc/@free",
            rust_native: "Rust std::alloc::System (libSystem malloc/free)",
          }
        : {
            slime_native: "glibc malloc/free via LLVM extern @malloc/@free",
            rust_native: "Rust std::alloc::System (glibc malloc/free)",
          },
    toolchains: {
      rustc: tryExec("rustc", ["--version"], repoRoot),
      cargo: tryExec("cargo", ["--version"], repoRoot),
      clang: tryExec("clang", ["--version"], repoRoot)?.split("\n")[0] ?? null,
      linker: tryExec("ld", ["--version"], repoRoot)?.split("\n")[0] ?? null,
      glibc: tryExec("ldd", ["--version"], repoRoot)?.split("\n")[0] ?? null,
      wasm_opt: tryExec("wasm-opt", ["--version"], repoRoot),
      spirv_val: tryExec("spirv-val", ["--version"], repoRoot)?.split("\n")[0] ?? null,
      node: process.version,
      cargo_lock_sha256: cargoLockSha,
    },
    unavailable_on_host: {
      blood: tryExec("blood", ["--version"], repoRoot) ? null : "not installed on host",
      physical_gpu:
        os.platform() === "linux"
          ? (fs.existsSync("/dev/dri") ? null : "headless Linux (no /dev/dri)")
          : "verify separately on non-Linux host",
      display_120hz:
        os.platform() === "linux"
          ? (process.env.DISPLAY ? "verify physical refresh rate separately" : "headless Linux (no physical display)")
          : "verify separately on non-Linux host",
      audio_dac:
        os.platform() === "linux"
          ? (fs.existsSync("/dev/snd") ? null : "headless Linux (no /dev/snd)")
          : "verify separately on non-Linux host",
      human_study: "no human developer study conducted",
    },
  };
}
