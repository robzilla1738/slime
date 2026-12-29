import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

test('promotion names a reasonless TAP skip and a nested skip from the self-check', (t) => {
  const cwd = fileURLToPath(new URL('../..', import.meta.url));
  const dir = mkdtempSync(join(tmpdir(), 'slime-ci-skips-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const commit = execFileSync('git', ['rev-parse', 'HEAD'], { cwd, encoding: 'utf8' }).trim();
  const job = 'ci-self-check-windows';
  const sample = join(dir, 'sample.test.mjs');
  const report = join(dir, 'report.json');
  const env = { ...process.env, TESTED_COMMIT: commit, JOB_STATUS: 'success',
    NEEDS_JSON: JSON.stringify({ 'ci-self-check': { result: 'success' } }) };
  delete env.NODE_TEST_CONTEXT;
  const ci = (command, ...args) => spawnSync(process.execPath,
    ['tools/ci_result.mjs', command, '--dir', dir, ...args], { cwd, env, encoding: 'utf8' });

  writeFileSync(sample, `
    import { test } from 'node:test';
    test.skip('tick through midnight', () => {});
    for (const suite of ['nested autosave', 'nested restore']) {
      test(suite, async t => {
        await t.test('storage', async child => {
          await child.test('run while locked λ', { skip: 'IO simulated' }, () => {});
        });
      });
    }
    test('a literal # SKIP in a passing test', () => {});
  `);
  const run = ci('run', '--job', job, '--label', 'ci-tests', '--',
    process.execPath, '--test', '--test-reporter=tap', sample);
  assert.equal(run.status, 0, run.stderr);
  const record = ci('record', '--job', job);
  assert.equal(record.status, 0, record.stderr);
  const gate = ci('gate', '--expected-jobs', job, '--commit', commit, '--out', report);
  assert.equal(gate.status, 1, gate.stderr);
  const result = JSON.parse(readFileSync(report, 'utf8'));
  assert.equal(result.counts.tests_passed, 5);
  assert.equal(result.counts.tests_ignored, 3);
  assert.deepEqual(result.unexpected_skips.map(skip => [skip.job, skip.name, skip.reason]), [
    [job, 'tick through midnight', ''],
    [job, 'run while locked λ', 'IO simulated'],
    [job, 'run while locked λ', 'IO simulated'],
  ]);
});
