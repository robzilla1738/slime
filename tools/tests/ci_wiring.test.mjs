import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../..', import.meta.url));
const read = (path) => readFileSync(join(root, path), 'utf8').replace(/\r\n/g, '\n');
const matches = (value, pattern, message = '') => assert.ok(pattern.test(value), message || `expected ${pattern}`);

function jobBlock(yaml, key) {
  const marker = `\n  ${key}:\n`;
  const start = yaml.indexOf(marker);
  assert.notEqual(start, -1, `missing job ${key}`);
  const rest = yaml.slice(start + marker.length);
  const match = rest.match(/\n  [A-Za-z0-9_-]+:\n/);
  return match ? rest.slice(0, match.index) : rest;
}

test('Linux standalone builds leave the compiler source tree fresh', () => {
  const linux = jobBlock(read('.github/workflows/ci.yml'), 'linux');
  assert.ok(linux.includes('SLIME_STANDALONE_TARGET_DIR: ${{ github.workspace }}/target/standalone'));
  assert.ok(linux.includes("PYTHONDONTWRITEBYTECODE: '1'"));
  assert.ok(linux.includes('--target-dir "$SLIME_STANDALONE_TARGET_DIR/slime-wasm"'));
  const suite = read('tools/ci.sh');
  assert.ok(suite.includes('standalone+=(--target-dir "$SLIME_STANDALONE_TARGET_DIR/${crate_dir##*/}")'));
  for (const command of ['test', 'clippy']) {
    assert.ok(suite.includes(`cargo ${command} "\${standalone[@]}"`));
  }
});

test('CI triggers on v*/integration and release/** and runs Linux, both macOS architectures and Windows', () => {
  const ci = read('.github/workflows/ci.yml');
  matches(ci, /branches:/);
  matches(ci, /'v\*\/integration'/);
  matches(ci, /'release\/\*\*'/);
  matches(ci, /macos-latest/);
  matches(ci, /macos-15-intel/);
  matches(ci, /ubuntu-24\.04/);
  matches(ci, /windows-latest/);
  matches(ci, /startsWith\(github\.ref, 'refs\/heads\/release\/'\)/);
  matches(ci, /endsWith\(github\.ref, '\/integration'\)/);
  matches(ci, /'full' \|\| 'smoke'/);
});

test('CI push branch filters match every v*/integration and release/** branch, not work branches', () => {
  const ci = read('.github/workflows/ci.yml');
  const pushBlock = ci.slice(ci.indexOf('  push:'), ci.indexOf('  pull_request:'));
  const patterns = [...pushBlock.matchAll(/^\s+-\s+'?([^'\n]+)'?\s*$/gm)].map((match) => match[1].trim());
  assert.ok(patterns.length > 0);
  const regexFor = (pattern) => new RegExp(`^${pattern
    .replace(/[.+^${}()|[\]\\]/g, '\\$&')
    .replace(/\*\*/g, '\u0000')
    .replace(/\*/g, '[^/]*')
    .replace(/\u0000/g, '.*')}$`);
  const matches = (branch) => patterns.some((pattern) => regexFor(pattern).test(branch));
  for (const branch of ['v0.1.0/integration', 'v9.9/integration', 'release/0.1.0', 'release/v1/candidate']) {
    assert.ok(matches(branch), `${branch} must trigger CI`);
  }
  assert.ok(!matches('v0.1.0/work/R01-freeze-the-candidate-and-wire-ci'));
});

test('every CI job reports its commit and exit status and the promotion gate covers every job', () => {
  const ci = read('.github/workflows/ci.yml');
  const jobs = ['linux', 'macos', 'wasm-determinism', 'windows-msvc', 'cross-targets', 'desktop-package', 'windows-installer-verify', 'ci-self-check', 'p05-rustdoc'];
  for (const job of jobs) {
    const block = jobBlock(ci, job);
    assert.match(block, /ci_result\.mjs record --job/, `${job} must record its result`);
    assert.match(block, /ci-job-/, `${job} must upload its result artifact`);
  }
  const promotion = jobBlock(ci, 'promotion');
  assert.match(promotion, /if: always\(\)/);
  assert.match(promotion, /ci_result\.mjs gate/);
  for (const job of ['linux', 'macos', 'wasm-determinism', 'windows-msvc', 'cross-targets', 'desktop-package', 'windows-installer-verify', 'ci-self-check', 'p05-rustdoc']) {
    assert.match(promotion, new RegExp(`needs: \\[[^\\]]*${job}`), `promotion must depend on ${job}`);
  }
  for (const id of ['linux', 'macos-arm64', 'macos-intel', 'wasm-determinism', 'windows-msvc', 'cross-targets', 'desktop-package', 'windows-installer-verify', 'ci-self-check-linux', 'ci-self-check-macos-arm64', 'ci-self-check-macos-intel', 'ci-self-check-windows', 'p05-rustdoc']) {
    assert.match(promotion, new RegExp(`--expected-jobs [^\\n]*${id}`), `promotion must expect ${id}`);
  }
  assert.match(promotion, /ci-result-/);
  assert.match(promotion, /--commit "\$TESTED_COMMIT"/);
  assert.ok(!/gh release|softprops\/action-gh-release|npm publish|cargo publish/.test(ci));
});

test('manual Linux qualification pins the candidate and does not publish a release', () => {
  const qualify = read('.github/workflows/qualify-linux.yml');
  matches(qualify, /workflow_dispatch:/);
  matches(qualify, /candidate:/);
  matches(qualify, /ref: \$\{\{ github\.sha \}\}/);
  matches(qualify, /if: always\(\)[\s\S]*ci_result\.mjs gate/);
  matches(qualify, /check-commit --expected "\$TESTED_COMMIT"/);
  matches(qualify, /ci_result\.mjs record --job/);
  matches(qualify, /ci-job-qualify/);
  assert.ok(!/gh release|softprops\/action-gh-release|npm publish|cargo publish/.test(qualify));
});

test('CI cancels superseded PR and ephemeral branch runs while preserving main, release, integration, candidate, tag, and manual runs', () => {
  const ci = read('.github/workflows/ci.yml');
  const protectedRef = "github\\.ref != 'refs/heads/main' && !startsWith\\(github\\.ref, 'refs/heads/release/'\\) && !startsWith\\(github\\.ref, 'refs/heads/candidate/'\\) && !\\(startsWith\\(github\\.ref, 'refs/heads/v'\\) && endsWith\\(github\\.ref, '/integration'\\)\\) && !startsWith\\(github\\.ref, 'refs/tags/'\\)";
  matches(ci, new RegExp(`group: ci-\\$\\{\\{ github\\.workflow \\}\\}-\\$\\{\\{ github\\.event_name == 'pull_request' && format\\('pr-\\{0\\}', github\\.event\\.pull_request\\.number\\) \\|\\| \\(github\\.event_name == 'push' && ${protectedRef}\\) && github\\.ref \\|\\| github\\.sha \\}\\}`));
  matches(ci, new RegExp(`cancel-in-progress: \\$\\{\\{ github\\.event_name == 'pull_request' \\|\\| \\(github\\.event_name == 'push' && ${protectedRef}\\) \\}\\}`));
  for (const wf of ['.github/workflows/r18-performance.yml', '.github/workflows/e06-windows.yml', '.github/workflows/s03-windows-iocp.yml', '.github/workflows/qualify-linux.yml']) {
    const text = read(wf);
    matches(text, new RegExp(`group: [^\\n]*${protectedRef}`), `${wf} group must isolate integration and candidate runs`);
    matches(text, new RegExp(`cancel-in-progress: [^\\n]*${protectedRef}`), `${wf} cancel-in-progress must preserve integration and candidate runs`);
  }
  const r18 = read('.github/workflows/r18-performance.yml');
  const r18Push = r18.slice(r18.indexOf('  push:'), r18.indexOf('  pull_request:'));
  matches(r18Push, /paths:/, 'r18-performance.yml push must filter docs-only changes like pull_request');
  matches(jobBlock(ci, 'desktop-package'), /g\+\+-mingw-w64-x86-64/);
  const linux = jobBlock(ci, 'linux');
  matches(linux, /- name: Strict workspace clippy\n\s+if: \$\{\{ !cancelled\(\) \}\}/, 'linux clippy must run even if offline kit fails');
  matches(linux, /pyarrow==27\.0\.0 pyyaml==6\.0\.5/, 'linux must install pinned pyarrow and pyyaml for l10_streaming_codecs');
  const macos = jobBlock(ci, 'macos');
  matches(macos, /brew install llvm@23 lld openssl@3 pkgconf libdeflate/, 'macos-arm64 must install libdeflate for kit-gzip');
  matches(macos, /- name: Strict workspace clippy\n\s+if: \$\{\{ !cancelled\(\) \}\}/, 'macos clippy must run even if offline kit fails');
  matches(macos, /pyarrow==27\.0\.0 pyyaml==6\.0\.5/, 'macos must install pinned pyarrow and pyyaml for l10_streaming_codecs');
  matches(jobBlock(ci, 'windows-msvc'), /pyarrow==27\.0\.0 pyyaml==6\.0\.5/, 'windows-msvc must install pinned pyarrow and pyyaml for l10_streaming_codecs');
  const p05 = jobBlock(ci, 'p05-rustdoc');
  matches(p05, /rustup toolchain install nightly/, 'p05-rustdoc must install nightly rustdoc');
  matches(p05, /cargo fetch --locked\n\s+cargo build --locked -p slime-cli/, 'p05-rustdoc must populate serde cache and build target/debug/slime');
  matches(p05, /ASAN_OPTIONS: detect_leaks=1:halt_on_error=1/, 'p05-rustdoc must enable ASan+LSan');
  matches(p05, /unexpectedly skipped nightly rustdoc/, 'p05-rustdoc must fail closed on nightly rustdoc skips');
  matches(p05, /failed to exercise locked serde facade crate/, 'p05-rustdoc must fail closed on locked serde skips');
  const wasm = jobBlock(ci, 'wasm-determinism');
  matches(wasm, /if: always\(\)/, 'wasm-determinism must run after failed dependencies');
  matches(wasm, /continue-on-error: true/, 'wasm-determinism downloads must tolerate missing artifacts');
  const installer = jobBlock(ci, 'windows-installer-verify');
  matches(installer, /if: always\(\)/, 'windows-installer-verify must run after a failed desktop-package');
  matches(installer, /continue-on-error: true/, 'installer downloads must tolerate missing artifacts');
  for (const job of ['linux', 'macos', 'wasm-determinism', 'windows-msvc', 'cross-targets', 'desktop-package', 'windows-installer-verify', 'ci-self-check', 'p05-rustdoc']) {
    matches(jobBlock(ci, job), /ci_result\.mjs run --job/, `${job} must record at least one real step`);
  }
});

test('baseline and evidence record the true provenance date and check.py totals', () => {
  const baseline = JSON.parse(read('docs/v0.1.0/baseline.json'));
  const frozen = baseline.provenance.find((item) => item.commit.startsWith('4df2efce'));
  assert.ok(frozen, 'frozen 0.0.9 snapshot must be in provenance');
  assert.equal(frozen.date, '2026-12-28');
  assert.deepEqual(baseline.original_results.local_check_summary, { passed: 7, failed: 12 });
  const md = read('docs/v0.1.0/BASELINE.md');
  matches(md, /7 PASS, 12 FAIL/);
  assert.ok(!md.includes('2026-12-26'), 'BASELINE.md has the wrong frozen snapshot date');
  assert.ok(!md.includes('13 FAIL'), 'BASELINE.md has the wrong check.py failure count');
  const evidence = read('docs/v0.1.0/evidence/orders/R01/README.md');
  assert.ok(!evidence.includes('2026-12-26'), 'R01 evidence has the wrong frozen snapshot date');
  assert.ok(!evidence.includes('13 FAIL'), 'R01 evidence has the wrong check.py failure count');
});

test('the baseline record keeps the requested scorecard rows, budgets, provenance and CI expectations', () => {
  const path = join(root, 'docs/v0.1.0/baseline.json');
  assert.ok(existsSync(path), 'baseline.json must be committed');
  const baseline = JSON.parse(readFileSync(path, 'utf8'));
  assert.equal(baseline.base.commit, 'be386d0b9dade3ce6c16d885163c08ee14a66008');
  assert.ok(baseline.source_snapshot.commit.startsWith('cdc18ee3'));
  assert.ok(Array.isArray(baseline.provenance) && baseline.provenance.length >= 4);
  assert.ok(baseline.tool_versions.local.rustc.includes('1.99.1'));
  assert.ok(baseline.runner_versions.ubuntu);
  assert.ok(baseline.dependency_hashes['Cargo.lock']);
  assert.ok(baseline.direct_dependencies.length > 0);
  for (const id of ['A01', 'A02', 'A04', 'A05', 'A06', 'A08', 'A13', 'A16', 'A17']) {
    const row = baseline.scorecard_rows.find((item) => item.id === id);
    assert.ok(row, `scorecard row ${id} must be recorded`);
    assert.equal(row.build_commit, baseline.base.commit);
    assert.ok(row.required.length > 20);
  }
  assert.ok(baseline.release_budgets.length > 0);
  assert.ok(Object.keys(baseline.original_results).length > 0);
  assert.ok(baseline.ci.expected_jobs.includes('macos-intel'));
  assert.ok(baseline.ci.expected_jobs.includes('linux'));
  assert.ok(baseline.ci.expected_jobs.includes('windows-msvc'));
  assert.ok(baseline.ci.expected_skips.length > 0);
});

test('tools/ci.sh snapshots and verifies existing worktree changes', () => {
  const ci = read('tools/ci.sh');
  matches(ci, /worktree_snapshot/);
  matches(ci, /trap finish EXIT/);
  matches(ci, /changed existing worktree changes|worktree changed/);
});
