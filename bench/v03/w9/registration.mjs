// Reviewer custody and exact-result verifier for W9. Private inputs stay outside the checkout.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {createHash} from 'node:crypto';
import {spawnSync} from 'node:child_process';
import {fileURLToPath, pathToFileURL} from 'node:url';
import {verifyPin} from './pin.mjs';

const checkout = path.resolve(fileURLToPath(new URL('../../..', import.meta.url)));
const categories = ['valid', 'malformed', 'non_ascii', 'empty', 'very_long'];
const platforms = ['offline_web', 'linux_x86_64_x11'];
const hex = /^[a-f0-9]{64}$/;
const name = /^[a-z][a-z0-9_]*$/;
const sha = data => createHash('sha256').update(data).digest('hex');
const inside = (root, child) => child !== root && !path.relative(root, child).startsWith(`..${path.sep}`)
  && path.relative(root, child) !== '..' && !path.isAbsolute(path.relative(root, child));

function inventory(root, relative = '') {
  const result = [];
  for (const entry of fs.readdirSync(path.join(root, relative), {withFileTypes: true})) {
    assert(!entry.isSymbolicLink(), 'private symlink');
    const item = path.posix.join(relative, entry.name);
    if (entry.isDirectory()) result.push(...inventory(root, item));
    else {
      assert(entry.isFile(), 'private artifact must be regular file');
      result.push(item);
    }
  }
  return result.sort();
}

function safeFile(root, relative) {
  assert(typeof relative === 'string' && relative !== '' && !relative.includes('\\')
    && !relative.split('/').some(part => part === '' || part === '.' || part === '..'), 'unsafe relative path');
  const resolved = path.resolve(root, relative);
  assert(inside(root, resolved), 'path outside private root');
  assert.equal(fs.realpathSync(resolved), resolved, 'private path must not follow symlink');
  assert(fs.statSync(resolved).isFile(), 'private artifact must be regular file');
  return resolved;
}

function validateExpected(expected, files, cases) {
  assert.equal(expected.schema, 'w9-expected-1');
  assert.deepEqual(expected.cases.map(c => c.id), cases.map(c => c.id), 'expected case order');
  const exports = new Set();
  for (let i = 0; i < cases.length; i++) {
    const definition = cases[i], answer = expected.cases[i];
    assert.deepEqual(answer.selections.map(s => s.id), definition.selections.map(s => s.id), 'selection order');
    for (const selection of answer.selections) {
      assert(Array.isArray(selection.row_ids) && selection.row_ids.every(n => Number.isSafeInteger(n) && n > 0));
      assert(selection.row_ids.every((n, j, rows) => j === 0 || n > rows[j - 1]), 'row IDs must be physical-line order');
      assert(Array.isArray(selection.bins) && selection.bins.length >= 1 && selection.bins.length <= 48
        && selection.bins.every(n => Number.isSafeInteger(n) && n >= 0));
      assert(Array.isArray(selection.issues) && selection.issues.every(issue =>
        Number.isSafeInteger(issue.line) && issue.line > 0 && Number.isSafeInteger(issue.byte)
        && issue.byte >= 0 && typeof issue.reason === 'string' && issue.reason.length > 0));
      assert(files.has(selection.export), 'expected export bytes must be a registered file');
      assert(!exports.has(selection.export), 'expected export file reused');
      exports.add(selection.export);
    }
  }
  assert(exports.size > 0, 'no expected exports');
}

function checkCategory(bytes, category) {
  if (category === 'empty') assert.equal(bytes.length, 0, 'empty case must be zero bytes');
  if (category === 'non_ascii') assert(bytes.some(byte => byte >= 128), 'non-ASCII case has only ASCII');
  if (category === 'very_long')
    assert(bytes.toString('latin1').split('\n').some(line => line.length > 65536),
      'very-long case needs a record exceeding 64 KiB');
  if (category === 'malformed')
    assert(bytes.toString('utf8').split('\n').some(line => line && (() => {
      try { JSON.parse(line); return false; } catch { return true; }
    })()), 'malformed case needs an invalid JSON record');
  if (category === 'valid') {
    const lines = bytes.toString('utf8').split('\n').filter(Boolean);
    assert(lines.length && lines.every(line => {
      try { JSON.parse(line); return true; } catch { return false; }
    }), 'valid case must contain parseable JSON lines');
  }
}

export function inspectHidden(directory) {
  const root = fs.realpathSync(directory);
  assert(!inside(checkout, root) && !inside(root, checkout) && root !== checkout,
    'private corpus must be outside checkout');
  const all = inventory(root);
  assert(all.includes('w9-hidden.json'), 'private manifest missing');
  const manifestBytes = fs.readFileSync(path.join(root, 'w9-hidden.json'));
  const manifest = JSON.parse(manifestBytes);
  assert.equal(manifest.schema, 'w9-hidden-1');
  assert.equal(manifest.public_pin_sha256, verifyPin());
  assert.match(manifest.nonce, hex);
  const files = new Set(['w9-hidden.json']);
  for (const item of manifest.files) {
    assert(!files.has(item.path), 'duplicate private file');
    assert.match(item.sha256, hex);
    assert.equal(sha(fs.readFileSync(safeFile(root, item.path))), item.sha256, 'private file changed');
    files.add(item.path);
  }
  assert.deepEqual([...files].sort(), all, 'unregistered private file');
  assert(Array.isArray(manifest.cases) && manifest.cases.length >= categories.length);
  const ids = new Set(), covered = new Set();
  for (const item of manifest.cases) {
    assert.match(item.id, name);
    assert(!ids.has(item.id), 'duplicate case');
    ids.add(item.id);
    assert(files.has(item.input) && item.input !== 'w9-hidden.json', 'missing case input');
    const bytes = fs.readFileSync(safeFile(root, item.input));
    assert(Array.isArray(item.categories) && item.categories.length > 0);
    for (const category of item.categories) {
      assert(categories.includes(category), 'unknown category');
      checkCategory(bytes, category);
      covered.add(category);
    }
    assert(Array.isArray(item.selections) && item.selections.length > 0);
    const selectionIds = new Set();
    for (const selection of item.selections) {
      assert.match(selection.id, name);
      assert(!selectionIds.has(selection.id), 'duplicate selection');
      selectionIds.add(selection.id);
      assert(Number.isInteger(selection.level_mask) && selection.level_mask >= 0 && selection.level_mask <= 15);
      assert(typeof selection.component === 'string', 'decoded component name required');
      assert(selection.spike === null || Number.isInteger(selection.spike) && selection.spike >= 0
        && selection.spike < 48, 'invalid spike');
    }
  }
  assert.deepEqual([...covered].sort(), categories.sort(), 'missing record category');
  assert(manifest.cases.some(c => c.selections.some(s => s.level_mask !== 15)), 'severity selection missing');
  assert(manifest.cases.some(c => c.selections.some(s => s.component)), 'component selection missing');
  assert(manifest.cases.some(c => c.selections.some(s => s.spike !== null)), 'spike selection missing');
  assert(files.has(manifest.oracle) && files.has(manifest.expected), 'independent oracle and expected data required');
  const expected = JSON.parse(fs.readFileSync(safeFile(root, manifest.expected)));
  validateExpected(expected, files, manifest.cases);
  assert.deepEqual(Object.keys(manifest.runners).sort(), platforms.sort(), 'register both platform runners');
  for (const platform of platforms) {
    const runner = manifest.runners[platform];
    assert(files.has(runner.entrypoint), 'runner entrypoint must be registered');
    assert.deepEqual(runner.command, ['node', runner.entrypoint], 'runner must use exact standalone entrypoint');
    assert(runner.entrypoint.endsWith('.mjs'), 'runner must be a Node module');
  }
  return {
    root, manifest, expected,
    commitment: {
      schema: 'w9-commitment-1', hidden_manifest_sha256: sha(manifestBytes),
      public_pin_sha256: verifyPin(),
      contract_sha256: sha(fs.readFileSync(path.join(checkout, 'bench/v03/contracts/w9_lens.json'))),
      categories: [...covered].sort(), cases: manifest.cases.length,
      selections: manifest.cases.reduce((n, c) => n + c.selections.length, 0), platforms,
    },
  };
}

export function verifyCommitment(directory, commitment) {
  const inspected = inspectHidden(directory);
  assert.deepEqual(inspected.commitment, commitment, 'W9 registration changed');
  return inspected;
}

// The independent runner writes observations with relative export paths under outputRoot.
// This compares the actual exported bytes, rather than trusting a runner-provided digest.
export function verifyResult(directory, commitment, platform, observationPath, outputRoot) {
  assert(platforms.includes(platform), 'unknown platform');
  const {root, manifest, expected} = verifyCommitment(directory, commitment);
  const output = fs.realpathSync(outputRoot);
  assert(!inside(root, output) && output !== root, 'runner output must be outside private corpus');
  const observations = JSON.parse(fs.readFileSync(observationPath));
  assert.equal(observations.schema, 'w9-observations-1');
  assert.equal(observations.platform, platform);
  assert.deepEqual(observations.cases.map(c => c.id), manifest.cases.map(c => c.id));
  for (let i = 0; i < manifest.cases.length; i++) {
    const actual = observations.cases[i], answer = expected.cases[i];
    assert.deepEqual(actual.selections.map(s => s.id), answer.selections.map(s => s.id));
    for (let j = 0; j < answer.selections.length; j++) {
      const result = actual.selections[j], truth = answer.selections[j];
      assert.deepEqual(result.row_ids, truth.row_ids, `${platform} row IDs: ${actual.id}/${result.id}`);
      assert.deepEqual(result.bins, truth.bins, `${platform} bins: ${actual.id}/${result.id}`);
      assert.deepEqual(result.issues, truth.issues, `${platform} diagnostics: ${actual.id}/${result.id}`);
      const actualBytes = fs.readFileSync(safeFile(output, result.export));
      const expectedBytes = fs.readFileSync(safeFile(root, truth.export));
      assert(actualBytes.equals(expectedBytes), `${platform} export bytes: ${actual.id}/${result.id}`);
    }
  }
  verifyCommitment(directory, commitment);
  return {platform, cases: observations.cases.length, selections: commitment.selections};
}

export function runPlatform(directory, commitment, platform, appPath, outputRoot) {
  assert(platforms.includes(platform), 'unknown platform');
  const {root, manifest} = verifyCommitment(directory, commitment);
  const output = fs.realpathSync(outputRoot);
  assert(!inside(root, output) && output !== root && !inside(checkout, output),
    'runner output must be outside private corpus and checkout');
  assert.deepEqual(fs.readdirSync(output), [], 'runner output directory must begin empty');
  const app = fs.realpathSync(appPath);
  assert(fs.statSync(app).isFile(), 'built application must be a regular file');
  const appSha = sha(fs.readFileSync(app));
  const runner = manifest.runners[platform];
  const result = spawnSync(process.execPath, [safeFile(root, runner.entrypoint), app, output], {
    cwd: root, env: {...process.env, W9_PLATFORM: platform, W9_PRIVATE_ROOT: root,
      W9_APP_PATH: app, W9_OUTPUT_ROOT: output}, encoding: 'utf8', timeout: 600000,
    maxBuffer: 1024 * 1024,
  });
  fs.writeFileSync(path.join(output, 'runner-stdout.txt'), result.stdout ?? '');
  fs.writeFileSync(path.join(output, 'runner-stderr.txt'), result.stderr ?? '');
  assert.equal(result.status, 0, 'registered platform runner failed; preserve output logs');
  assert.equal(sha(fs.readFileSync(app)), appSha, 'built application changed during run');
  const observations = path.join(output, 'w9-observations.json');
  const checked = verifyResult(directory, commitment, platform, observations, output);
  const receipt = {schema: 'w9-run-receipt-1', ...checked, app_sha256: appSha,
    observations_sha256: sha(fs.readFileSync(observations)),
    hidden_manifest_sha256: commitment.hidden_manifest_sha256,
    public_pin_sha256: commitment.public_pin_sha256};
  fs.writeFileSync(path.join(output, 'w9-run-receipt.json'), JSON.stringify(receipt, null, 2) + '\n');
  return receipt;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'register' && args.length === 1)
    console.log(JSON.stringify(inspectHidden(args[0]).commitment, null, 2));
  else if (command === 'verify' && args.length === 2) {
    verifyCommitment(args[0], JSON.parse(fs.readFileSync(args[1])));
    console.log('W9 hidden registration verified.');
  } else if (command === 'verify-result' && args.length === 5) {
    const [directory, commitmentFile, platform, resultFile, outputRoot] = args;
    console.log(JSON.stringify(verifyResult(directory, JSON.parse(fs.readFileSync(commitmentFile)),
      platform, resultFile, outputRoot)));
  } else if (command === 'run' && args.length === 5) {
    const [directory, commitmentFile, platform, appPath, outputRoot] = args;
    console.log(JSON.stringify(runPlatform(directory, JSON.parse(fs.readFileSync(commitmentFile)),
      platform, appPath, outputRoot), null, 2));
  } else throw Error('use register PRIVATE_DIR | verify PRIVATE_DIR COMMITMENT | verify-result PRIVATE_DIR COMMITMENT PLATFORM OBSERVATIONS OUTPUT_ROOT | run PRIVATE_DIR COMMITMENT PLATFORM APP_PATH EMPTY_OUTPUT_DIR');
}
