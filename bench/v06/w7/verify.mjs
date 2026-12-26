import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

export function run(cwd, program, args, input = "") {
  const r = spawnSync(program, args, {
    cwd, input, encoding: "utf8", timeout: 180_000, maxBuffer: 32 << 20,
  });
  if (r.error) throw r.error;
  assert.equal(r.signal, null, program + " terminated by signal");
  return r;
}

export function success(r) {
  assert.equal(r.status, 0, r.stderr || r.stdout);
  return r.stdout;
}

// A matched row forces the private component hash into a visible result. The
// public boundary probe on its own matches zero rows after the API change.
const row = '{"ts_ms":1700000000000,"level":"INFO","component":"http","msg":"server listening on :8080"}';
function digest(prime) {
  let component = 2166136261;
  for (const b of Buffer.from("http")) component = Math.imul(component ^ b, prime) >>> 0;
  const key = Buffer.alloc(36);
  key.writeBigUInt64LE(1n, 0);
  key.writeBigUInt64LE(1700000000000n, 8);
  key.writeUInt32LE(1, 16);
  key.writeUInt32LE(component, 20);
  key.writeUInt32LE(Buffer.byteLength(row), 32);
  let hash = 14695981039346656037n;
  for (const b of key) hash = BigInt.asUintN(64, (hash ^ BigInt(b)) * 1099511628211n);
  return hash.toString();
}

export function observe(cwd, exe, { probe }, stage) {
  const original = stage === "baseline";
  const fault = stage === "private_body";
  const r = run(cwd, exe, probe.argv, probe.stdin_utf8);
  assert.equal(r.status, original ? probe.stale_exit_code : probe.repaired_exit_code, r.stderr);
  if (probe.executable === "slime-import") {
    if (original) {
      assert.equal(r.stdout, "");
      const { error, field } = JSON.parse(r.stderr);
      assert.equal(error, "invalid_digit");
      assert.equal(field, "cents");
      return { status: r.status, error, field };
    }
    const summary = JSON.parse(r.stderr);
    assert.equal(r.stdout, fault ? "1,5,Insert,1\n" : probe.repaired_stdout_utf8);
    assert.equal(summary.total_cents, 5);
    assert.equal(summary.legacy_cents_delta, Number(fault));
    return { status: r.status, row: r.stdout, delta: summary.legacy_cents_delta };
  }
  const matched = JSON.parse(r.stdout).matched_rows;
  assert.equal(matched, original ? probe.stale_matched_rows : probe.repaired_matched_rows);
  const single = JSON.parse(success(run(cwd, exe, ["--summary"], row + "\n")));
  assert.equal(single.matched_rows, 1);
  assert.equal(single.selection_digest, digest(fault ? 16777621 : 16777619));
  return { status: r.status, matched, digest: single.selection_digest };
}

export function verifyTests(vm, entry, stage) {
  const sentinel = entry.probe.executable === "slime-import"
    ? "section 6 importer fixture tallies decisions and -25 cents policy delta"
    : "component_id matches canonical FNV-1a-32 and rejects empty or invalid UTF-8";
  const ids = vm.tests.map(t => t.name);
  assert.equal(new Set(ids).size, 4);
  assert.equal(vm.executed, ids.length);
  assert.equal(vm.reused, 0);
  const failed = vm.tests.filter(t => !t.passed);
  assert.deepEqual(failed.map(t => t.name), stage === "private_body" ? [sentinel] : []);
  assert.equal(vm.failed, failed.length);
  assert.equal(vm.passed, ids.length - failed.length);
  for (const test of failed) {
    assert(!test.would_reuse && !test.reused, "predicted a pass for a failing consumer");
    assert.match(test.error, /AssertFailed/);
  }
  return vm.tests.map(t => [t.name, t.passed, t.error]);
}
