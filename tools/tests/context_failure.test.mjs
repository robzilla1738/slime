import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { fileURLToPath } from "node:url";

test("a failed context startup stays red and does not suppress parallel work", () => {
  const probe = String.raw`
import run_cargo_tests_parallel as runner

context = "ticket13_context_builtins"
neighbor = context + "_other"
runner.discover_binaries = lambda args: [
    dict(name=name, src_path=name, executable=name, weight=weight, kind="test")
    for name, weight in [(neighbor, 10), (context, 1)]
]
calls = []
def probe(item, args):
    name = item["name"]
    calls.append((name, args))
    return item, 17 if name == context else 0, 0, name, ""

runner.run_binary = probe
code = runner.main(["--jobs=2", "--test-threads=4"])
expected = [(context, ["--test-threads=1"]), (neighbor, ["--test-threads=4"])]
if calls != expected:
    raise RuntimeError(calls)
raise SystemExit(code)
`;
  const result = spawnSync(process.platform === "win32" ? "python" : "python3", ["-B", "-c", probe], {
    cwd: fileURLToPath(new URL("../", import.meta.url)),
    encoding: "utf8",
  });
  assert.ifError(result.error);
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /FAILED \(17, .*\): ticket13_context_builtins \(/);
  assert.match(result.stdout, /1\/2 binaries ok, 1 failed/);
});
