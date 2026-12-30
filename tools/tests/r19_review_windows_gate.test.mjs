import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../..', import.meta.url));
const commit = '1'.repeat(40);
const job = 'windows-msvc';
const fullSuite = ['workspace-clippy', 'workspace-tests', 'wasm-tests', 'coff-tests'];

// Replay a consistent same-commit Windows artifact against the real promotion policy.
// The aggregate pass count alone cannot distinguish a partial suite from a full run.
function verdict(labels, passed = 2000) {
  const dir = mkdtempSync(join(tmpdir(), 'slime-r19-'));
  const steps = labels.map(label => ({ label, exit_code: 0, duration_ms: 20 }));
  const result = {
    schema: 1, job_id: job, status: 'success', exit_status: 'success',
    commit, head_commit: commit, commit_matches: true, run_id: '19', run_attempt: '1',
    dependency_hashes: { 'Cargo.lock': 'a'.repeat(64) },
    counts: {
      tests_passed: passed, tests_failed: 0, tests_ignored: 0,
      gates_passed: 0, gates_failed: 0,
      steps_recorded: steps.length, steps_passed: steps.length, steps_failed: 0,
    },
    steps, skipped: [], failed_tests: [], red_steps: [],
  };
  writeFileSync(join(dir, job + '.json'), JSON.stringify(result));
  const proc = spawnSync(process.execPath, [
    'tools/ci_result.mjs', 'gate', '--dir', dir,
    '--baseline', 'docs/v0.1.0/baseline.json', '--expected-jobs', job,
    '--commit', commit, '--run-id', '19', '--run-attempt', '1',
  ], {
    cwd: root, encoding: 'utf8', timeout: 30000,
    env: { ...process.env, NEEDS_JSON: JSON.stringify({ [job]: { result: 'success' } }) },
  });
  assert.ifError(proc.error);
  const gate = JSON.parse(readFileSync(join(dir, 'ci-result.json'), 'utf8'));
  assert.equal(proc.status, gate.green ? 0 : 1, proc.stderr);
  return gate.green;
}

test('promotion accepts complete Windows evidence on the exact commit', () => {
  assert.equal(verdict(fullSuite), true);
});

test('the original four-test Windows COFF result cannot qualify the workspace', () => {
  assert.equal(verdict(['coff-tests'], 4), false);
});

for (const missing of fullSuite) {
  test(`a high passing count cannot replace Windows ${missing}`, () => {
    assert.equal(verdict(fullSuite.filter(label => label !== missing)), false);
  });
}
