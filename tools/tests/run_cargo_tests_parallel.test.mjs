import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const runner = path.join(root, "tools", "run_cargo_tests_parallel.py");
const pythonBin = process.platform === "win32" ? "python" : "python3";

function writeScript(dir, name, code) {
  const file = path.join(dir, name);
  fs.writeFileSync(file, code, { mode: 0o755 });
  return file;
}

test("Cargo-only children can still launch the selected toolchain after limiting PATH", () => {
  if (process.platform === "win32") return;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-cargo-path-"));
  try {
    const exe = writeScript(dir, "probe", `#!/bin/sh
set -eu
test "$CARGO_MANIFEST_DIR" -ef "$PWD"
PATH=/usr/bin:/bin
"$CARGO" --version
`);
    const item = {
      reason: "compiler-artifact", executable: exe, manifest_path: path.join(dir, "Cargo.toml"),
      target: { name: "probe", kind: ["test"] }, profile: { test: true },
    };
    writeScript(dir, "cargo", `#!/bin/sh
if [ "$1" = --version ]; then echo selected-toolchain; exit 0; fi
test "$4 $5" = "--test probe" || exit 2
echo '${JSON.stringify(item)}'
`);
    const env = { ...process.env, PATH: `${dir}:${process.env.PATH}`, CARGO_MANIFEST_DIR: "/outside" };
    delete env.CARGO;
    const res = spawnSync(pythonBin, ["-B", runner, "--test", "probe"], { encoding: "utf8", env });
    assert.equal(res.status, 0, res.stderr + res.stdout);
    assert.match(res.stdout, /selected-toolchain/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("timed suites run alone with their failures still counted", () => {
  if (process.platform === "win32") return;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-timed-"));
  try {
    const suites = [
      "r09_task_graphs", "ordinary", "w05_world_sim", "b04_test_cache", "b04_dev_engine",
      "c05_closure_regressions", "c05_closure_rev_adversarial", "x07_audio_hosts_e2e",
      "ticket13_context_builtins", "s07_task_composition",
    ];
    const items = suites.map((name) => {
      const args = name === "ordinary" ? 3 : 1;
      const executable = writeScript(dir, name, `#!/bin/sh
set -eu
test "$1" = --test-threads=${args}
mkdir active
sleep 0.1
rmdir active
echo "completed ${name}"
exit ${name === "w05_world_sim" ? 101 : 0}
`);
      return { name, executable, cwd: dir };
    });
    const manifest = path.join(dir, "suites.json");
    fs.writeFileSync(manifest, JSON.stringify(items));
    const res = spawnSync(pythonBin, ["-B", runner, "--jobs", "3", "--test-threads", "3",
      "--manifest-json", manifest], { encoding: "utf8" });
    assert.equal(res.status, 1);
    for (const { name } of items) assert.equal(res.stdout.split(`completed ${name}`).length, 2, res.stdout);
    assert.match(res.stderr, /FAILED \(101, .*\): w05_world_sim/);
    assert.match(res.stdout, /9\/10 binaries ok, 1 failed/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("parallel Cargo test runner partitions disjointly, preserves libtest output, and propagates failures", () => {
  if (process.platform === "win32") return;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "slime-par-runner-"));
  try {
    const names = [
      "editor_identity",
      "slime_wasm",
      "s06_powercut_million",
      "ticket04_differential_fuzz",
      "ticket13_context_builtins",
      "alpha_test",
      "beta_test",
      "gamma_test",
    ];
    const items = names.map((name) => {
      const exe = writeScript(
        dir,
        `${name}.sh`,
        `#!/bin/sh\necho "running 1 test"\necho "test ${name}_ok ... ok"\necho "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"\n`,
      );
      return { name, executable: exe, src_path: `${name}.rs`, manifest_path: path.join(dir, "Cargo.toml"), cwd: dir };
    });
    const manifest = path.join(dir, "bins.json");
    fs.writeFileSync(manifest, JSON.stringify(items));
    const reverse = path.join(dir, "reverse.json");
    fs.writeFileSync(reverse, JSON.stringify([...items].reverse()));

    const seen = new Set();
    for (const shard of ["1/2", "2/2"]) {
      const res = spawnSync(pythonBin, ["-B", runner, "--manifest-json", manifest, "--shard", shard, "--jobs", "2"], {
        encoding: "utf8",
      });
      assert.equal(res.status, 0, res.stderr);
      const assigned = new Set();
      for (const m of res.stdout.matchAll(/^test (\S+)_ok \.\.\. ok$/gm)) {
        assert.ok(!seen.has(m[1]), `duplicate test across shards: ${m[1]}`);
        seen.add(m[1]);
        assigned.add(m[1]);
      }
      const replay = spawnSync(pythonBin, ["-B", runner, "--manifest-json", reverse, "--shard", shard, "--jobs", "1"], {
        encoding: "utf8",
      });
      assert.equal(replay.status, 0, replay.stderr);
      const repeated = [...replay.stdout.matchAll(/^test (\S+)_ok \.\.\. ok$/gm)].map(m => m[1]);
      assert.deepEqual(repeated.sort(), [...assigned].sort(), "shard assignment depends on discovery order or job count");
      assert.ok(res.stdout.includes("slime_wasm_ok") !== res.stdout.includes("editor_identity_ok"));
    }
    assert.equal(seen.size, names.length, `expected all ${names.length} tests, got ${seen.size}`);

    const bad = writeScript(
      dir,
      "bad.sh",
      `#!/bin/sh\necho "running 1 test"\necho "test bad_one ... FAILED"\necho "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"\nexit 101\n`,
    );
    const badManifest = path.join(dir, "bad.json");
    fs.writeFileSync(badManifest, JSON.stringify([...items.slice(0, 2), { ...items[0], name: "bad", executable: bad }]));
    const badRes = spawnSync(pythonBin, ["-B", runner, "--manifest-json", badManifest, "--jobs", "2"], {
      encoding: "utf8",
    });
    assert.equal(badRes.status, 1);
    assert.match(badRes.stdout, /test bad_one \.\.\. FAILED/);
    assert.match(badRes.stdout, /test editor_identity_ok \.\.\. ok/);
    assert.match(badRes.stdout, /test slime_wasm_ok \.\.\. ok/);

    // Verify unknown cargo flags like `--locked --workspace` pass through without `--`.
    const passRes = spawnSync(
      pythonBin,
      ["-B", runner, "--shard", "1/2", "--manifest-json", manifest, "--jobs", "2", "--locked", "-p", "slime-syntax"],
      { encoding: "utf8" },
    );
    assert.equal(passRes.status, 0, passRes.stderr);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
