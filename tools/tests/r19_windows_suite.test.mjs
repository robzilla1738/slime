import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const workflow = readFileSync(fileURLToPath(new URL('../../.github/workflows/ci.yml', import.meta.url)), 'utf8');
const windows = workflow.split('\n  windows-msvc:\n')[1]?.split('\n  cross-targets:\n')[0];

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
