import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {createHash} from 'node:crypto';
import {inspectHidden, runPlatform, verifyCommitment, verifyResult} from './registration.mjs';
import {verifyPin} from './pin.mjs';

const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const line = (time, level, component, msg) =>
  JSON.stringify({ts_ms: time, level, component, msg}) + '\n';
const first = line(1000, 'INFO', 'core', 'start');
const second = line(2000, 'WARN', 'café', '日本語 🔥');
const third = line(3000, 'ERROR', 'core', 'stop');
const inputs = {
  valid: first + second + third,
  malformed: '{\n' + first,
  non_ascii: second,
  empty: '',
  very_long: 'x'.repeat(65537) + '\n' + third,
};
const selections = {
  valid: [
    {id: 'all', level_mask: 15, component: '', spike: null, rows: [1, 2, 3], bins: [1, 1, 1], bytes: first + second + third},
    {id: 'severity', level_mask: 12, component: '', spike: null, rows: [2, 3], bins: [0, 1, 1], bytes: second + third},
    {id: 'component', level_mask: 15, component: 'core', spike: null, rows: [1, 3], bins: [1, 0, 1], bytes: first + third},
    {id: 'spike', level_mask: 15, component: '', spike: 1, rows: [2], bins: [1, 1, 1], bytes: second},
  ],
  malformed: [{id: 'all', level_mask: 15, component: '', spike: null, rows: [2], bins: [1], bytes: first,
    issues: [{line: 1, byte: 1, reason: 'Malformed JSON'}]}],
  non_ascii: [{id: 'all', level_mask: 15, component: '', spike: null, rows: [1], bins: [1], bytes: second}],
  empty: [{id: 'all', level_mask: 15, component: '', spike: null, rows: [], bins: [0], bytes: ''}],
  very_long: [{id: 'all', level_mask: 15, component: '', spike: null, rows: [2], bins: [1], bytes: third,
    issues: [{line: 1, byte: 65536, reason: 'Record exceeds 64 KiB'}]}],
};
const mockRunner = `// Public registration control only. Never use as a hidden UI runner.
import fs from 'node:fs';
import path from 'node:path';
const [, , app, output] = process.argv;
if (!fs.statSync(app).isFile()) process.exit(2);
const expected = JSON.parse(fs.readFileSync('expected.json'));
const cases = expected.cases.map(item => ({id: item.id, selections: item.selections.map(s => {
  const target = item.id + '-' + s.id + '.jsonl';
  fs.copyFileSync(s.export, path.join(output, target));
  return {...s, export: target};
})}));
fs.writeFileSync(path.join(output, 'w9-observations.json'),
  JSON.stringify({schema: 'w9-observations-1', platform: process.env.W9_PLATFORM, cases}));
`;

const temporary = fs.mkdtempSync(path.join(os.tmpdir(), 'w9-public-'));
const privateRoot = path.join(temporary, 'reviewer-controlled');
const output = path.join(temporary, 'observed');
fs.mkdirSync(privateRoot);
fs.mkdirSync(output);
const files = [];
function put(relative, bytes) {
  const full = path.join(privateRoot, relative);
  fs.mkdirSync(path.dirname(full), {recursive: true});
  fs.writeFileSync(full, bytes);
  files.push({path: relative, sha256: digest(fs.readFileSync(full))});
}

try {
  const cases = [], answers = [];
  for (const [id, bytes] of Object.entries(inputs)) {
    const input = `inputs/${id}.jsonl`;
    put(input, bytes);
    const definitions = [], results = [];
    for (const selection of selections[id]) {
      const exportPath = `expected/${id}-${selection.id}.jsonl`;
      put(exportPath, selection.bytes);
      definitions.push({id: selection.id, level_mask: selection.level_mask,
        component: selection.component, spike: selection.spike});
      results.push({id: selection.id, row_ids: selection.rows, bins: selection.bins,
        issues: selection.issues ?? [], export: exportPath});
    }
    cases.push({id, categories: [id], input, selections: definitions});
    answers.push({id, selections: results});
  }
  put('expected.json', JSON.stringify({schema: 'w9-expected-1', cases: answers}));
  put('oracle.mjs', '// public schema control only; an independent reviewer supplies the hidden oracle\n');
  put('runners/web.mjs', mockRunner);
  put('runners/x11.mjs', mockRunner);
  const manifest = {
    schema: 'w9-hidden-1', nonce: '1'.repeat(64), public_pin_sha256: verifyPin(), files,
    cases, oracle: 'oracle.mjs', expected: 'expected.json',
    runners: {
      offline_web: {entrypoint: 'runners/web.mjs', command: ['node', 'runners/web.mjs']},
      linux_x86_64_x11: {entrypoint: 'runners/x11.mjs', command: ['node', 'runners/x11.mjs']},
    },
  };
  fs.writeFileSync(path.join(privateRoot, 'w9-hidden.json'), JSON.stringify(manifest));
  const commitment = inspectHidden(privateRoot).commitment;
  assert.equal(commitment.cases, 5);
  assert.equal(commitment.selections, 8);
  const observations = {schema: 'w9-observations-1', platform: '', cases: []};
  for (const answer of answers) {
    const actualSelections = [];
    for (const selection of answer.selections) {
      const exportPath = `${answer.id}-${selection.id}.jsonl`;
      fs.writeFileSync(path.join(output, exportPath), fs.readFileSync(path.join(privateRoot, selection.export)));
      actualSelections.push({...selection, export: exportPath});
    }
    observations.cases.push({id: answer.id, selections: actualSelections});
  }
  const observationFile = path.join(output, 'observations.json');
  for (const platform of commitment.platforms) {
    observations.platform = platform;
    fs.writeFileSync(observationFile, JSON.stringify(observations));
    assert.equal(verifyResult(privateRoot, commitment, platform, observationFile, output).selections, 8);
  }
  const app = path.join(temporary, 'mock-app');
  const runOutput = path.join(temporary, 'run-output');
  fs.writeFileSync(app, 'public mock, not a Lens application');
  fs.mkdirSync(runOutput);
  assert.equal(runPlatform(privateRoot, commitment, 'offline_web', app, runOutput).cases, 5);
  assert(fs.existsSync(path.join(runOutput, 'w9-run-receipt.json')));
  fs.appendFileSync(path.join(output, 'valid-all.jsonl'), 'changed');
  assert.throws(() => verifyResult(privateRoot, commitment, 'offline_web', observationFile, output), /export bytes/);
  fs.writeFileSync(path.join(output, 'valid-all.jsonl'), first + second + third);
  observations.cases[0].selections[0].row_ids = [1, 3];
  observations.platform = 'offline_web';
  fs.writeFileSync(observationFile, JSON.stringify(observations));
  assert.throws(() => verifyResult(privateRoot, commitment, 'offline_web', observationFile, output), /row IDs/);
  observations.cases[0].selections[0].row_ids = [1, 2, 3];
  manifest.runners.offline_web.command = ['node', '-e', 'process.exit(0)'];
  fs.writeFileSync(path.join(privateRoot, 'w9-hidden.json'), JSON.stringify(manifest));
  assert.throws(() => verifyCommitment(privateRoot, commitment), /standalone entrypoint/);
  console.log('W9 public registration, category coverage, two-platform results and exact-byte controls passed');
} finally {
  fs.rmSync(temporary, {recursive: true, force: true});
}
