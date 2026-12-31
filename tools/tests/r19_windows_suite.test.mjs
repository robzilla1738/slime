import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const workflow = readFileSync(fileURLToPath(new URL('../../.github/workflows/ci.yml', import.meta.url)), 'utf8');
const windowsJob = (text) => text.replace(/\r\n/g, '\n').split('\n  windows-msvc:\n')[1]?.split('\n  cross-targets:\n')[0];
const windows = windowsJob(workflow);
const baseline = JSON.parse(readFileSync(fileURLToPath(new URL('../../docs/v0.1.0/baseline.json', import.meta.url)), 'utf8'));

test('Windows qualifies the full Rust workspace and Wasm crate on the tested commit', () => {
  assert.ok(windows, 'Windows job is missing');
  assert.match(windows, /ref: \$\{\{ env\.TESTED_COMMIT \}\}/);
  assert.match(windows, /SLIME_ENFORCE_TIMING: ["']?0["']?/);
  assert.match(windows, /ci_result\.mjs run --job windows-msvc --label workspace-tests -- cargo test --locked --workspace --no-fail-fast/);
  assert.match(windows, /ci_result\.mjs run --job windows-msvc --label wasm-tests -- cargo test --locked --manifest-path crates\/slime-wasm\/Cargo\.toml/);
  assert.match(windows, /cargo clippy --locked --workspace --all-targets -- -D warnings/);
  assert.match(windows, /cargo check --locked --manifest-path crates\/slime-wasm\/Cargo\.toml --target wasm32-unknown-unknown/);
  assert.match(windows, /ci_result\.mjs record --job windows-msvc/);
});

test('the Windows workflow check accepts CRLF checkouts', () => {
  assert.equal(windowsJob(workflow.replace(/\r?\n/g, '\r\n')), windows);
});

test('the promotion gate requires every platform full-suite receipt', () => {
  assert.deepEqual(baseline.ci.required_steps, {
    linux: ['ci-suite'],
    'macos-arm64': ['workspace-tests', 'wasm-tests'],
    'macos-intel': ['workspace-tests', 'wasm-tests'],
    'windows-msvc': ['workspace-clippy', 'workspace-tests', 'wasm-tests', 'coff-tests'],
    'p05-rustdoc': ['p05-rustdoc-tests'],
  });
  assert.ok(baseline.ci.minimum_counts['windows-msvc'].tests_passed >= 1000);
});

test('Slime sources and the standard package keep LF bytes on Windows', () => {
  const attributes = readFileSync(fileURLToPath(new URL('../../.gitattributes', import.meta.url)), 'utf8');
  assert.match(attributes, /^\*\.slime text eol=lf$/m);
  assert.match(attributes, /^slime\.toml text eol=lf$/m);
  assert.match(attributes, /^slime\.lock text eol=lf$/m);
  assert.match(attributes, /^std\/\*\* text eol=lf$/m);
  assert.match(attributes, /^crates\/slime-mir\/src\/trusted\/inventory\.tsv text eol=lf$/m);
  assert.match(attributes, /^crates\/slime-mir\/src\/trusted\/inventory\.tsv\.gz binary$/m);
});
