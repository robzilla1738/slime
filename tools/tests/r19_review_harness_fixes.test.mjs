import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

test('fast-trig lld harness links libm only outside Windows', () => {
  const source = readFileSync(
    new URL('../../crates/slime-llvm/tests/t18_asin_acos_parity.rs', import.meta.url),
    'utf8',
  );
  const start = source.indexOf('let lld_bin = dir.0.join("fast_lld");');
  const end = source.indexOf('let run = Command::new(&lld_bin).output()', start);
  assert.ok(start >= 0 && end > start, 'fast_lld link block missing');
  const link = source.slice(start, end);
  assert.match(link, /Command::new\("clang"\)/);
  assert.match(link, /-fuse-ld=lld/);
  assert.match(
    link,
    /#\[cfg\(not\(target_os = "windows"\)\)\]\s*link_cmd\.arg\("-lm"\);/,
    'libm must be added on non-Windows targets for glibc sqrt',
  );
  assert.equal(
    (link.match(/"-lm"/g) ?? []).length,
    1,
    'libm must appear exactly once in the fast_lld link command',
  );
  assert.doesNotMatch(link, /#\[cfg\(target_os = "windows"\)\]\s*link_cmd\.arg\("-lm"\)/);
});

test('owner_moves temp paths include a process-local sequence', () => {
  const source = readFileSync(
    new URL('../../crates/slime-cli/tests/owner_moves.rs', import.meta.url),
    'utf8',
  );
  assert.match(source, /use std::sync::atomic::\{AtomicU64, Ordering\};/);
  assert.match(source, /static NEXT_TEMP: AtomicU64 = AtomicU64::new\(0\);/);
  const start = source.indexOf('fn check(');
  const end = source.indexOf('\n#[test]', start);
  assert.ok(start >= 0 && end > start, 'owner_moves check helper missing');
  const check = source.slice(start, end);
  assert.match(check, /let nonce = SystemTime::now\(\)\.duration_since\(UNIX_EPOCH\)\?\.as_nanos\(\);/);
  assert.match(check, /let seq = NEXT_TEMP\.fetch_add\(1, Ordering::Relaxed\);/);
  assert.match(
    check,
    /"owner-moves-\{\}-\{nonce\}-\{seq\}\.slime"/,
    'owner_moves temp filename must include both nonce and sequence',
  );
});
