// Exercise the real scheduler and failure summary without depending on host load.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { fileURLToPath } from "node:url";

test("composition runs alone and a failure still lets ordinary workers rendezvous", () => {
  const exercise = `
import json
import tempfile
import threading
from pathlib import Path
import run_cargo_tests_parallel as runner

timed = "s07_task_composition"
ordinary = {"ordinary_a", "ordinary_b"}
gate = threading.Barrier(2, timeout=10)
lock = threading.Lock()
running = set()

def execute(item, args):
    name = item["name"]
    with lock:
        assert name not in running
        if name in ordinary:
            assert not running - ordinary
        else:
            assert not running
        running.add(name)
    if name in ordinary:
        assert args == ["--test-threads=4"]
        gate.wait()
    else:
        assert args == ["--test-threads=1"]
    with lock:
        running.remove(name)
    return item, 101 if name == timed else 0, 0, "finished " + name, ""

runner.run_binary = execute
with tempfile.TemporaryDirectory() as folder:
    manifest = Path(folder) / "tests.json"
    names = [timed, "s07_select", *sorted(ordinary)]
    manifest.write_text(json.dumps([dict(name=n, executable=n) for n in names]))
    rc = runner.main(["--manifest-json", str(manifest), "--jobs", "2", "--test-threads", "4"])
    raise SystemExit(rc)
`;
  const python = process.platform === "win32" ? "python" : "python3";
  const result = spawnSync(python, ["-B", "-c", exercise], {
    cwd: fileURLToPath(new URL("../", import.meta.url)),
    encoding: "utf8",
  });
  const output = result.stdout + result.stderr;
  assert.equal(result.status, 1, output);
  assert.match(result.stderr, /FAILED \(101, .*\): s07_task_composition/);
  assert.match(result.stdout, /3\/4 binaries ok, 1 failed/);
  for (const name of ["s07_task_composition", "s07_select", "ordinary_a", "ordinary_b"]) {
    assert.equal(result.stdout.split("finished " + name).length, 2, output);
  }
});
