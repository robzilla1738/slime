import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../..', import.meta.url));
const read = (path) => readFileSync(join(root, path), 'utf8');
const posix = (path) => path.split(sep).join('/');

function cSources(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...cSources(full));
    else if (entry.name.endsWith('.c')) out.push(full);
  }
  return out;
}

test('Windows MSVC targets alone receive the Win32 compatibility layer', () => {
  const driver = read('crates/slime-llvm/src/driver.rs');
  const discovery = read('crates/slime-llvm/src/runtime/driver/discovery.rs');
  assert.match(
    discovery,
    /fn uses_msvc_abi\(triple: &str, host_msvc: bool\) -> bool \{\s*if triple\.is_empty\(\) \{\s*host_msvc\s*\} else \{\s*is_windows_triple\(triple\) && triple\.contains\("msvc"\)\s*\}\s*\}/,
  );
  const stageStart = driver.indexOf('let triple = options.native_triple.as_str();');
  const stageEnd = driver.indexOf('let mut shim = String::new();', stageStart);
  assert.ok(stageStart >= 0 && stageEnd > stageStart, 'driver staging block missing');
  const staging = driver.slice(stageStart, stageEnd);
  assert.match(staging, /let is_win = is_windows_triple\(triple\);/);
  assert.match(staging, /let is_msvc = discovery::uses_msvc_abi\(triple, cfg!\(all\(windows, target_env = "msvc"\)\)\);/);
  assert.match(staging, /\bif is_msvc \{/);
  assert.doesNotMatch(staging, /\bif is_win \{/);
  assert.match(staging, /stage\("slime_win32\.h"/);
  assert.match(staging, /compat_include = Some\(compat_dir\);/);

  const flagsStart = driver.indexOf('let mut cap_cflags', stageEnd);
  const flagsEnd = driver.indexOf('let uses_threads =', flagsStart);
  assert.ok(flagsStart >= 0 && flagsEnd > flagsStart, 'driver flags block missing');
  const flags = driver.slice(flagsStart, flagsEnd);
  assert.doesNotMatch(driver.slice(stageEnd, flagsEnd), /\blet is_msvc\b/, 'reuse the staging ABI for flags');
  assert.match(
    flags,
    /if is_msvc \{\s*cap_cflags\.push\("-D_CRT_SECURE_NO_WARNINGS"\.to_owned\(\)\);\s*if let Some\(dir\) = &compat_include \{\s*cap_cflags\.push\(format!\("-I\{\}", dir\.display\(\)\)\);\s*\}\s*\}/,
  );
  assert.equal(
    (flags.match(/compat_include/g) ?? []).length,
    1,
    'compat include must be passed only inside the MSVC-only block',
  );
});

test('runtime C files include slime_win32.h only for MSVC targets', () => {
  const files = cSources(join(root, 'runtime'))
    .map((full) => ({
      rel: posix(relative(root, full)),
      text: readFileSync(full, 'utf8'),
    }))
    .filter(({ text }) => text.includes('slime_win32.h'));
  const names = new Set(files.map(({ rel }) => rel));
  for (const required of [
    'runtime/slime-rt-desktop/slime_cap_desktop.c',
    'runtime/slime-rt-io/slime_cap_clock.c',
    'runtime/slime-rt-native/slime_streams.c',
    'runtime/slime-rt-store/slime_cap_db.c',
    'runtime/slime-rt-tls/slime_tls.c',
  ]) {
    assert.ok(names.has(required), `expected a slime_win32.h reference in ${required}`);
  }
  for (const { rel, text } of files) {
    const lines = text.split(/\r?\n/);
    const includeAt = lines.findIndex((line) => /^\s*#include "slime_win32\.h"\s*$/.test(line));
    assert.ok(includeAt >= 0, `${rel} lacks the slime_win32.h include line`);
    if (rel === 'runtime/slime-rt-native/slime_streams.c') {
      assert.match(
        text,
        /#if defined\(_WIN32\)\r?\n#if defined\(_MSC_VER\)\r?\n#include "slime_win32\.h"\r?\n#else\r?\n#define WIN32_LEAN_AND_MEAN\r?\n#include <windows\.h>\r?\n#endif/,
      );
      const winAt = lines.findIndex((line) => line.includes('#include <windows.h>'));
      const psapiAt = lines.findIndex((line) => line.includes('#include <psapi.h>'));
      assert.ok(winAt > includeAt && psapiAt > winAt, `${rel} must include windows.h before psapi.h on MinGW`);
    } else {
      assert.ok(includeAt > 0, `${rel} guard missing`);
      assert.match(
        lines[includeAt - 1].trim(),
        /^#if defined\(_WIN32\) && defined\(_MSC_VER\)$/,
        `${rel} includes slime_win32.h without the MSVC-only guard`,
      );
    }
  }
  assert.ok(files.length >= 14, `expected at least 14 runtime C files with the compat include, found ${files.length}`);
});
