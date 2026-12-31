import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../..', import.meta.url));
const script = join(root, 'tools', 'ci_result.mjs');
const commit = '1111111111111111111111111111111111111111';
const expectedJobs = [
  'linux', 'macos-arm64', 'macos-intel', 'wasm-determinism', 'windows-msvc', 'cross-targets',
  'desktop-package', 'windows-installer-verify', 'ci-self-check-linux', 'ci-self-check-macos-arm64',
  'ci-self-check-macos-intel', 'ci-self-check-windows', 'p05-rustdoc',
];

function runScript(args, options = {}) {
  const baseEnv = { ...process.env };
  delete baseEnv.NODE_TEST_CONTEXT;
  delete baseEnv.NEEDS_JSON;
  const env = {
    ...baseEnv,
    GITHUB_SHA: commit,
    TESTED_COMMIT: commit,
    GITHUB_RUN_ID: '123',
    GITHUB_RUN_ATTEMPT: '1',
    GITHUB_WORKFLOW: 'CI',
    GITHUB_EVENT_NAME: 'push',
    GITHUB_REF: 'refs/heads/v0.1.0/integration',
    ...options.env,
  };
  return spawnSync(process.execPath, [script, ...args], {
    cwd: options.cwd ?? root,
    env,
    encoding: 'utf8',
    timeout: 30000,
  });
}

function jobResult(id, overrides = {}) {
  return {
    schema: 1,
    workflow: 'CI',
    run_id: '123',
    run_attempt: '1',
    event: 'push',
    ref: 'refs/heads/v0.1.0/integration',
    job_id: id,
    job_name: `Job ${id}`,
    commit,
    head_commit: commit,
    github_sha: commit,
    pr_head_sha: null,
    commit_matches: true,
    status: 'success',
    conclusion: 'success',
    exit_status: 'success',
    runner: { os: 'Linux', arch: 'X64', name: 'runner', image_os: 'ubuntu24', image_version: '20261228.1' },
    tool_versions: { node: process.version },
    dependency_hashes: { 'Cargo.lock': 'a'.repeat(64) },
    counts: {
      tests_passed: 10,
      tests_failed: 0,
      tests_ignored: 0,
      tests_measured: 0,
      tests_filtered: 0,
      gates_passed: 2,
      gates_failed: 0,
      steps_recorded: 1,
      steps_passed: 1,
      steps_failed: 0,
    },
    skipped: [],
    failed_tests: [],
    red_steps: [],
    steps: [{ label: 'suite', exit_code: 0, duration_ms: 10 }],
    ...overrides,
  };
}

function baselineFixture(dir) {
  const path = join(dir, 'baseline.json');
  writeFileSync(path, JSON.stringify({
    ci: {
      expected_jobs: expectedJobs,
      expected_skips: [{ name: 'live_https_sites_vm_jit_native_parity', reason: 'requires outbound internet' }],
    },
  }, null, 2));
  return path;
}

function writeRun(overrides = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'slime-ci-gate-test-'));
  const results = join(dir, 'results');
  mkdirSync(results);
  for (const id of expectedJobs) {
    const value = jobResult(id, overrides[id] ?? {});
    writeFileSync(join(results, `${id}.json`), JSON.stringify(value, null, 2));
  }
  return { dir, results, baseline: baselineFixture(dir) };
}

function runGate(fixture, extra = [], options = {}) {
  const out = join(fixture.dir, 'ci-result.json');
  const summary = join(fixture.dir, 'summary.md');
  const proc = runScript([
    'gate',
    '--dir', fixture.results,
    '--baseline', fixture.baseline,
    '--commit', commit,
    '--run-id', '123',
    '--run-attempt', '1',
    '--out', out,
    '--summary', summary,
    ...extra,
  ], options);
  let result = null;
  try {
    result = JSON.parse(readFileSync(out, 'utf8'));
  } catch {
    result = null;
  }
  return { proc, result, out, summary, dir: fixture.dir };
}

test('gate passes a complete exact-commit run and records jobs, counts and expected skips', () => {
  const fixture = writeRun({
    linux: {
      counts: {
        ...jobResult('linux').counts,
        tests_passed: 12,
        tests_ignored: 1,
      },
      skipped: [{ name: 'live_https_sites_vm_jit_native_parity', reason: 'requires outbound internet', suite: 'workspace-tests' }],
    },
  });
  const { proc, result, summary } = runGate(fixture);
  assert.equal(proc.status, 0, proc.stderr);
  assert.ok(result, 'gate must write its result file');
  assert.equal(result.result, 'pass');
  assert.equal(result.commit, commit);
  assert.deepEqual(result.jobs.map((job) => job.id), expectedJobs);
  assert.equal(result.jobs[0].counts.tests_passed, 12);
  assert.equal(result.skipped_tests.length, 1);
  assert.equal(result.skipped_tests[0].name, 'live_https_sites_vm_jit_native_parity');
  assert.equal(result.skipped_tests[0].expected, true);
  assert.equal(result.red_jobs.length, 0);
  assert.match(readFileSync(summary, 'utf8'), /1111111111111111111111111111111111111111/);
  assert.match(readFileSync(summary, 'utf8'), /live_https_sites_vm_jit_native_parity/);
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate blocks a failed job and names it with its failed counts', () => {
  const fixture = writeRun({
    'macos-intel': {
      status: 'failure',
      conclusion: 'failure',
      exit_status: 'failure',
      counts: { ...jobResult('macos-intel').counts, tests_passed: 9, tests_failed: 1 },
      failed_tests: ['broken_test'],
      red_steps: [{ label: 'workspace-tests', exit_code: 101, duration_ms: 500 }],
    },
  });
  const { proc, result } = runGate(fixture);
  assert.notEqual(proc.status, 0);
  assert.equal(result.result, 'fail');
  assert.ok(result.red_jobs.some((job) => job.id === 'macos-intel'));
  assert.ok(result.red_jobs.find((job) => job.id === 'macos-intel').reasons.join(' ').includes('failure'));
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate blocks a missing job result', () => {
  const fixture = writeRun();
  rmSync(join(fixture.results, 'windows-msvc.json'));
  const { proc, result } = runGate(fixture);
  assert.notEqual(proc.status, 0);
  assert.equal(result.result, 'fail');
  assert.ok(result.missing.includes('windows-msvc'));
  assert.ok(result.red_jobs.some((job) => job.id === 'windows-msvc'));
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate blocks a stale commit reported by one job', () => {
  const stale = '2222222222222222222222222222222222222222';
  const fixture = writeRun({
    linux: { commit: stale, head_commit: stale, github_sha: stale },
  });
  const { proc, result } = runGate(fixture);
  assert.notEqual(proc.status, 0);
  assert.equal(result.result, 'fail');
  assert.ok(result.stale.includes('linux'));
  assert.ok(result.red_jobs.find((job) => job.id === 'linux').reasons.join(' ').includes('commit'));
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate blocks an unexpected skipped test and lists it by name', () => {
  const fixture = writeRun({
    linux: {
      counts: { ...jobResult('linux').counts, tests_ignored: 1 },
      skipped: [{ name: 'new_required_test', reason: 'temporarily disabled', suite: 'workspace-tests' }],
    },
  });
  const { proc, result, summary } = runGate(fixture);
  assert.notEqual(proc.status, 0);
  assert.equal(result.result, 'fail');
  assert.ok(result.unexpected_skips.some((skip) => skip.job === 'linux' && skip.name === 'new_required_test'));
  assert.ok(result.red_jobs.find((job) => job.id === 'linux').reasons.join(' ').includes('unexpected skip'));
  assert.match(readFileSync(summary, 'utf8'), /new_required_test/);
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate blocks a skipped job even when its result file says success', () => {
  const fixture = writeRun();
  const { proc, result } = runGate(fixture, [], { env: { NEEDS_JSON: JSON.stringify({ 'windows-msvc': { result: 'skipped' } }) } });
  assert.notEqual(proc.status, 0);
  assert.equal(result.result, 'fail');
  assert.ok(result.red_jobs.some((job) => job.id === 'windows-msvc'));
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate blocks missing counts and mismatched dependency hashes', () => {
  const fixture = writeRun({
    linux: { counts: undefined },
    'macos-arm64': { dependency_hashes: { 'Cargo.lock': 'b'.repeat(64) } },
  });
  const { proc, result } = runGate(fixture);
  assert.notEqual(proc.status, 0);
  assert.ok(result.red_jobs.find((job) => job.id === 'linux').reasons.join(' ').includes('counts'));
  assert.ok(result.red_jobs.find((job) => job.id === 'macos-arm64').reasons.join(' ').includes('dependency'));
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('gate rejects a success job that recorded no steps or all-zero counts', () => {
  const zeroCounts = {
    tests_passed: 0, tests_failed: 0, tests_ignored: 0, tests_measured: 0, tests_filtered: 0,
    skipped_tests: 0, node_tests: 0, node_passed: 0, node_failed: 0, node_skipped: 0,
    gates_passed: 0, gates_failed: 0, steps_recorded: 0, steps_passed: 0, steps_failed: 0,
    red_steps: 0,
  };
  const fixture = writeRun({
    'windows-installer-verify': { counts: zeroCounts, steps: [], skipped: [] },
  });
  const { proc, result } = runGate(fixture);
  assert.notEqual(proc.status, 0);
  assert.equal(result.result, 'fail');
  const job = result.red_jobs.find((item) => item.id === 'windows-installer-verify');
  assert.ok(job, 'job with no recorded steps must be red');
  assert.ok(job.reasons.join(' ').includes('no recorded steps'), job.reasons.join(' '));
  rmSync(fixture.dir, { recursive: true, force: true });
});

test('a passing command cannot replace the required tests or gates', (t) => {
  const baseline = join(root, 'docs/v0.1.0/baseline.json');
  const requiredSteps = JSON.parse(readFileSync(baseline, 'utf8')).ci.required_steps;
  const fixture = writeRun();
  t.after(() => rmSync(fixture.dir, { recursive: true, force: true }));
  const commands = ['windows-installer-verify', 'wasm-determinism'];
  const jobs = expectedJobs.map((id) => jobResult(id));
  for (const job of jobs) {
    job.counts.tests_passed = commands.includes(job.job_id) ? 0 : 2000;
    job.counts.gates_passed = job.job_id === 'linux' ? 25 : 0;
    job.steps = (requiredSteps[job.job_id] ?? ['suite']).map((label) => ({ label, exit_code: 0 }));
    job.counts.steps_recorded = job.counts.steps_passed = job.steps.length;
    writeFileSync(join(fixture.results, job.job_id + '.json'), JSON.stringify(job));
  }
  fixture.baseline = baseline;
  assert.equal(runGate(fixture).proc.status, 0);
  for (const job of jobs) {
    job.counts.tests_passed = 0;
    job.counts.gates_passed = 0;
    writeFileSync(join(fixture.results, job.job_id + '.json'), JSON.stringify(job));
  }
  const { proc, result } = runGate(fixture);
  assert.equal(proc.status, 1);
  assert.deepEqual(result.red_jobs.map(job => job.id), expectedJobs.filter(id => !commands.includes(id)));
  const linux = result.red_jobs.find(job => job.id === 'linux');
  assert.match(linux.reasons.join(' '), /tests_passed/);
  assert.match(linux.reasons.join(' '), /gates_passed/);
});

test('malformed, empty or incomplete GitHub needs block promotion and still produce a report', (t) => {
  const fixture = writeRun();
  t.after(() => rmSync(fixture.dir, { recursive: true, force: true }));
  for (const raw of ['{', '', 'null', '[]', '{}', '{"linux":{}}']) {
    const { proc, result } = runGate(fixture, [], { env: { NEEDS_JSON: raw } });
    assert.equal(proc.status, 1, raw);
    assert.equal(result.green, false);
    assert.match(result.red_jobs[0].reasons.join(' '), /NEEDS_JSON/);
  }
});

test('GitHub matrix results apply to each matching child job', (t) => {
  const fixture = writeRun();
  t.after(() => rmSync(fixture.dir, { recursive: true, force: true }));
  const needs = Object.fromEntries(['linux', 'macos', 'macos-intel', 'wasm-determinism', 'windows-msvc',
    'cross-targets', 'desktop-package', 'windows-installer-verify', 'ci-self-check', 'p05-rustdoc']
    .map(id => [id, { result: 'success' }]));
  const gate = () => runGate(fixture, [], { env: { NEEDS_JSON: JSON.stringify(needs) } });
  assert.equal(gate().proc.status, 0);
  needs.macos.result = 'cancelled';
  assert.deepEqual(gate().result.red_jobs.map(job => job.id), ['macos-arm64']);
  needs.macos.result = 'success';
  needs['macos-intel'].result = 'cancelled';
  assert.deepEqual(gate().result.red_jobs.map(job => job.id), ['macos-intel']);
  needs['macos-intel'].result = 'success';
  delete needs.linux;
  assert.deepEqual(gate().result.red_jobs.map(job => job.id), ['linux']);
});

test('record parses real tools/ci.sh indented gate summary lines', () => {
  const dir = mkdtempSync(join(tmpdir(), 'slime-ci-gates-test-'));
  const head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).stdout.trim();
  const code = [
    "console.log('=== Slime CI Summary (1 passed, 1 failed) ===');",
    "console.log('  [PASS] toolchain: tools/check_env.sh --verify');",
    "console.log('  [FAIL] runtime-native-x11: tools/measure_native_ladder.sh');",
  ].join(' ');
  const run = runScript([
    'run', '--dir', dir, '--job', 'gates', '--label', 'ci-suite', '--',
    process.execPath, '-e', code,
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head } });
  assert.equal(run.status, 0, run.stderr);
  const out = join(dir, 'gates.json');
  const record = runScript([
    'record', '--dir', dir, '--job', 'gates', '--name', 'Gates probe', '--out', out,
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head, JOB_STATUS: 'success' } });
  assert.equal(record.status, 0, record.stderr);
  const result = JSON.parse(readFileSync(out, 'utf8'));
  assert.equal(result.counts.gates_passed, 1);
  assert.equal(result.counts.gates_failed, 1);
  assert.deepEqual(result.failed_gates, ['runtime-native-x11: tools/measure_native_ladder.sh']);
  rmSync(dir, { recursive: true, force: true });
});

test('run wrapper captures step logs and exit codes; record parses counts and skipped test names', () => {
  const dir = mkdtempSync(join(tmpdir(), 'slime-ci-record-test-'));
  const head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).stdout.trim();
  const code = [
    "console.log('test alpha ... ok');",
    "console.log('test beta ... ignored, needs a physical device');",
    "console.log('test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s');",
    "console.log('[PASS] gate one');",
  ].join(' ');
  const run = runScript([
    'run', '--dir', dir, '--job', 'probe', '--label', 'suite', '--',
    process.execPath, '-e', code,
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head } });
  assert.equal(run.status, 0, run.stderr);
  const out = join(dir, 'probe.json');
  const record = runScript([
    'record', '--dir', dir, '--job', 'probe', '--name', 'Probe job', '--out', out,
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head, JOB_STATUS: 'success' } });
  assert.equal(record.status, 0, record.stderr);
  const result = JSON.parse(readFileSync(out, 'utf8'));
  assert.equal(result.commit, head);
  assert.equal(result.head_commit, head);
  assert.equal(result.commit_matches, true);
  assert.equal(result.status, 'success');
  assert.equal(result.counts.tests_passed, 1);
  assert.equal(result.counts.tests_ignored, 1);
  assert.equal(result.counts.gates_passed, 1);
  assert.equal(result.skipped.length, 1);
  assert.equal(result.skipped[0].name, 'beta');
  assert.equal(result.skipped[0].reason, 'needs a physical device');
  assert.equal(result.steps.length, 1);
  assert.equal(result.steps[0].exit_code, 0);

  const failing = runScript([
    'run', '--dir', dir, '--job', 'probe', '--label', 'broken', '--',
    process.execPath, '-e', 'process.exit(3)',
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head } });
  assert.equal(failing.status, 3);
  rmSync(dir, { recursive: true, force: true });
});

test('run wrapper parses node TAP pass, fail and skip counts and names', () => {
  const dir = mkdtempSync(join(tmpdir(), 'slime-ci-tap-test-'));
  const head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).stdout.trim();
  const testFile = join(dir, 'sample.test.mjs');
  writeFileSync(testFile, [
    "import { test } from 'node:test';",
    "import assert from 'node:assert/strict';",
    "test('tap pass', () => assert.equal(1, 1));",
    "test('tap skip', { skip: 'needs hardware' }, () => assert.equal(1, 2));",
  ].join('\n'));
  const run = runScript([
    'run', '--dir', dir, '--job', 'tap', '--label', 'tests', '--',
    process.execPath, '--test', '--test-reporter=tap', testFile,
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head } });
  assert.equal(run.status, 0, run.stderr);
  const out = join(dir, 'tap.json');
  const record = runScript([
    'record', '--dir', dir, '--job', 'tap', '--name', 'TAP probe', '--out', out,
  ], { env: { TESTED_COMMIT: head, GITHUB_SHA: head, JOB_STATUS: 'success' } });
  assert.equal(record.status, 0, record.stderr);
  const result = JSON.parse(readFileSync(out, 'utf8'));
  assert.equal(result.counts.node_passed, 1);
  assert.equal(result.counts.node_skipped, 1);
  assert.equal(result.counts.tests_passed, 1);
  assert.equal(result.counts.tests_ignored, 1);
  assert.equal(result.skipped.length, 1);
  assert.equal(result.skipped[0].name, 'tap skip');
  assert.equal(result.skipped[0].reason, 'needs hardware');
  rmSync(dir, { recursive: true, force: true });
});

test('check-commit accepts only the exact commit', () => {
  const head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).stdout.trim();
  const ok = runScript(['check-commit', '--expected', head]);
  assert.equal(ok.status, 0, ok.stderr);
  const bad = runScript(['check-commit', '--expected', '0'.repeat(40)]);
  assert.notEqual(bad.status, 0);
});
