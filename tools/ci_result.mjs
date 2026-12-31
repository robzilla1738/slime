#!/usr/bin/env node
// Record one exact commit's CI job result, or gate promotion on every job result.
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  appendFileSync,
  createWriteStream,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import os from 'node:os';
import { dirname, join, relative } from 'node:path';

const DEPENDENCY_FILES = [
  'Cargo.lock',
  'crates/slime-wasm/Cargo.lock',
  'crates/slime-net/ffi/Cargo.lock',
  'tools/compute-runtime/package-lock.json',
  'apps/lens/web/package-lock.json',
];

function usage() {
  console.error(`Usage:
  ci_result.mjs run --job JOB --label LABEL [--dir DIR] -- COMMAND [ARG...]
  ci_result.mjs record --job JOB --name NAME [--dir DIR] [--out FILE]
  ci_result.mjs gate --commit SHA [--dir DIR] --baseline FILE --expected-jobs A,B [--out FILE] [--summary FILE]
  ci_result.mjs check-commit --expected SHA`);
}

function parseArgs(argv) {
  const flags = {};
  const rest = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--') {
      rest.push(...argv.slice(i + 1));
      break;
    }
    if (arg.startsWith('--')) {
      const key = arg.slice(2);
      const value = argv[i + 1];
      if (value === undefined) throw new Error(`missing value for --${key}`);
      flags[key] = value;
      i += 1;
    } else {
      rest.push(arg);
    }
  }
  return { flags, rest };
}

function resultRoot(flags) {
  return flags.dir || process.env.CI_RESULT_DIR || 'target/ci-results';
}

function git(args, cwd = process.cwd()) {
  const proc = spawnSync('git', args, { cwd, encoding: 'utf8' });
  return proc.status === 0 ? proc.stdout.trim() : null;
}

function currentCommit() {
  return git(['rev-parse', 'HEAD']);
}

function sha256File(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

function sha256TextFile(path) {
  const text = readFileSync(path, 'utf8').replace(/\r\n/g, '\n');
  return createHash('sha256').update(text, 'utf8').digest('hex');
}

function versionOf(command, args = ['--version']) {
  const proc = spawnSync(command, args, {
    encoding: 'utf8',
    timeout: 5000,
    windowsHide: true,
  });
  if (proc.error || proc.status !== 0) return null;
  const text = `${proc.stdout || ''}${proc.stderr || ''}`.trim();
  return text ? text.split(/\r?\n/)[0].trim() : null;
}

function toolVersions() {
  return {
    rustc: versionOf('rustc'),
    cargo: versionOf('cargo'),
    clang: versionOf('clang'),
    llc: versionOf('llc'),
    'wasm-ld': versionOf('wasm-ld'),
    node: process.version,
    python: versionOf('python3') || versionOf('python'),
    git: versionOf('git'),
    cmake: versionOf('cmake'),
  };
}

function dependencyHashes() {
  const hashes = {};
  for (const path of DEPENDENCY_FILES) {
    if (existsSync(path) && statSync(path).isFile()) hashes[path] = sha256TextFile(path);
  }
  return hashes;
}

function parseSteps(stepsPath) {
  if (!existsSync(stepsPath)) return [];
  return readFileSync(stepsPath, 'utf8')
    .split(/\r?\n/)
    .filter(Boolean)
    .flatMap((line) => {
      try {
        return [JSON.parse(line)];
      } catch {
        return [];
      }
    });
}

function logFiles(logDir) {
  if (!existsSync(logDir)) return [];
  return readdirSync(logDir)
    .filter((name) => name.endsWith('.log'))
    .sort()
    .map((name) => ({ label: name.slice(0, -4), path: join(logDir, name) }));
}

function parseLogs(logDir) {
  let passed = 0;
  let failed = 0;
  let ignored = 0;
  let measured = 0;
  let filtered = 0;
  let gatesPassed = 0;
  let gatesFailed = 0;
  let nodeTests = 0;
  let nodePassed = 0;
  let nodeFailed = 0;
  let nodeSkipped = 0;
  const skipped = [];
  const failedTests = [];
  const failedGates = [];
  const seenSkips = new Set();
  for (const { label, path } of logFiles(logDir)) {
    const text = readFileSync(path, 'utf8').replace(/\r\n/g, '\n').replace(/\u001b\[[0-9;]*m/g, '');
    const summary = /^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out;/gm;
    for (const match of text.matchAll(summary)) {
      passed += Number(match[1]);
      failed += Number(match[2]);
      ignored += Number(match[3]);
      measured += Number(match[4]);
      filtered += Number(match[5]);
    }
    for (const match of text.matchAll(/^test (.+?) \.\.\. ignored(?:, (.*))?$/gm)) {
      const name = match[1].trim();
      const reason = (match[2] || '').trim();
      const key = `${label}\0${name}\0${reason}`;
      if (!seenSkips.has(key)) {
        seenSkips.add(key);
        skipped.push({ name, reason, suite: label });
      }
    }
    for (const match of text.matchAll(/^test (.+?) \.\.\. FAILED$/gm)) {
      failedTests.push({ name: match[1].trim(), suite: label });
    }
    // Node's TAP reporter (`node --test --test-reporter=tap`).
    const recordNodeCount = (key, value) => {
      const count = Number(value);
      if (key === 'tests') nodeTests += count;
      if (key === 'pass') nodePassed += count;
      if (key === 'fail') nodeFailed += count;
      if (key === 'skipped') nodeSkipped += count;
    };
    for (const match of text.matchAll(/^# (tests|pass|fail|skipped) (\d+)$/gm)) {
      recordNodeCount(match[1], match[2]);
    }
    // Each TAP result represents a test, even when sibling suites reuse a name.
    // Nested results are indented and a SKIP directive need not give a reason.
    const tapResult = /^[ \t]*(ok|not ok) \d+ - (.+?)(?: (# SKIP)(?: (.*))?)?$/gm;
    for (const match of text.matchAll(tapResult)) {
      const name = match[2].trim();
      if (match[3]) {
        skipped.push({ name, reason: match[4]?.trim() ?? '', suite: label });
      } else if (match[1] === 'not ok') {
        failedTests.push({ name, suite: label });
      }
    }
    // Node's default spec reporter (when CI logs a node --test run without TAP).
    for (const match of text.matchAll(/^ℹ (tests|pass|fail|skipped) (\d+)$/gm)) {
      recordNodeCount(match[1], match[2]);
    }
    for (const match of text.matchAll(/^[ \t]*\[(PASS|FAIL)\][ \t]+(.+)$/gm)) {
      if (match[1] === 'PASS') {
        gatesPassed += 1;
      } else {
        gatesFailed += 1;
        failedGates.push(match[2].trim());
      }
    }
  }
  if (nodeTests > 0) {
    passed += nodePassed;
    failed += nodeFailed;
    ignored += nodeSkipped;
  }
  return {
    passed, failed, ignored, measured, filtered,
    gatesPassed, gatesFailed,
    nodeTests, nodePassed, nodeFailed, nodeSkipped,
    skipped, failedTests, failedGates,
  };
}

async function runCommand(flags, rest) {
  if (!flags.job || !flags.label || rest.length === 0) {
    usage();
    return 2;
  }
  const root = resultRoot(flags);
  const logDir = join(root, 'logs', flags.job);
  const stepsDir = join(root, 'steps');
  mkdirSync(logDir, { recursive: true });
  mkdirSync(stepsDir, { recursive: true });
  const logPath = join(logDir, `${flags.label}.log`);
  const stepsPath = join(stepsDir, `${flags.job}.jsonl`);
  const stream = createWriteStream(logPath);
  const [command, ...args] = rest;
  const started = process.hrtime.bigint();
  const startedAt = new Date().toISOString();
  let exitCode = 1;
  let signal = null;
  let spawnError = null;
  await new Promise((resolve) => {
    const child = spawn(command, args, {
      stdio: ['inherit', 'pipe', 'pipe'],
      windowsHide: true,
    });
    const forward = (target, source) => (chunk) => {
      target.write(chunk);
      stream.write(chunk);
    };
    child.stdout.on('data', forward(process.stdout, child.stdout));
    child.stderr.on('data', forward(process.stderr, child.stderr));
    child.on('error', (error) => {
      spawnError = error.message;
      exitCode = 127;
      const message = `ci_result: failed to run ${command}: ${error.message}\n`;
      process.stderr.write(message);
      stream.write(message);
    });
    child.on('close', (code, sig) => {
      signal = sig;
      exitCode = code === null ? 128 : code;
      resolve();
    });
  });
  await new Promise((resolve) => stream.end(resolve));
  const durationMs = Number(process.hrtime.bigint() - started) / 1e6;
  appendFileSync(stepsPath, `${JSON.stringify({
    label: flags.label,
    command: [command, ...args],
    exit_code: exitCode,
    signal,
    error: spawnError,
    started_at: startedAt,
    duration_ms: Math.round(durationMs),
  })}\n`);
  return exitCode;
}

function recordResult(flags) {
  if (!flags.job) throw new Error('record needs --job');
  const root = resultRoot(flags);
  const jobId = flags.job;
  const logs = parseLogs(join(root, 'logs', jobId));
  const steps = parseSteps(join(root, 'steps', `${jobId}.jsonl`));
  const redSteps = steps
    .filter((step) => step.exit_code !== 0 || step.signal)
    .map((step) => ({
      label: step.label,
      exit_code: step.exit_code,
      signal: step.signal || null,
      error: step.error || null,
    }));
  const headCommit = currentCommit();
  const testedCommit = process.env.TESTED_COMMIT || process.env.GITHUB_SHA || headCommit || '';
  const jobStatus = process.env.JOB_STATUS || 'unknown';
  const counts = {
    tests_passed: logs.passed,
    tests_failed: logs.failed,
    tests_ignored: logs.ignored,
    tests_measured: logs.measured,
    tests_filtered: logs.filtered,
    skipped_tests: logs.skipped.length,
    node_tests: logs.nodeTests,
    node_passed: logs.nodePassed,
    node_failed: logs.nodeFailed,
    node_skipped: logs.nodeSkipped,
    gates_passed: logs.gatesPassed,
    gates_failed: logs.gatesFailed,
    steps_recorded: steps.length,
    steps_passed: steps.filter((step) => step.exit_code === 0 && !step.signal).length,
    steps_failed: redSteps.length,
    red_steps: redSteps.length,
  };
  const result = {
    schema: 1,
    workflow: process.env.GITHUB_WORKFLOW || '',
    run_id: process.env.GITHUB_RUN_ID || '',
    run_attempt: process.env.GITHUB_RUN_ATTEMPT || '',
    event: process.env.GITHUB_EVENT_NAME || '',
    ref: process.env.GITHUB_REF || '',
    job_id: jobId,
    job_name: flags.name || jobId,
    commit: testedCommit,
    head_commit: headCommit,
    github_sha: process.env.GITHUB_SHA || null,
    pr_head_sha: process.env.PR_HEAD_SHA || null,
    commit_matches: Boolean(headCommit && testedCommit && headCommit === testedCommit),
    status: jobStatus,
    conclusion: jobStatus,
    exit_status: jobStatus,
    runner: {
      os: process.env.RUNNER_OS || os.platform(),
      arch: process.env.RUNNER_ARCH || os.arch(),
      name: process.env.RUNNER_NAME || os.hostname(),
      image_os: process.env.ImageOS || null,
      image_version: process.env.ImageVersion || null,
      node_platform: process.platform,
      node_arch: process.arch,
      release: os.release(),
    },
    tool_versions: toolVersions(),
    dependency_hashes: dependencyHashes(),
    counts,
    skipped: logs.skipped,
    failed_tests: logs.failedTests,
    failed_gates: logs.failedGates,
    red_steps: redSteps,
    steps,
  };
  const out = flags.out || join(root, `${jobId}.json`);
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify(result, null, 2)}\n`);
  console.log(`recorded ${jobId} at ${testedCommit} status=${jobStatus} tests=${counts.tests_passed} passed, ${counts.tests_failed} failed, ${counts.tests_ignored} ignored; skipped named=${logs.skipped.length}`);
  return 0;
}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

function listJsonFiles(dir) {
  if (!existsSync(dir)) return [];
  const files = [];
  for (const name of readdirSync(dir).sort()) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) files.push(...listJsonFiles(path));
    else if (name.endsWith('.json')) files.push(path);
  }
  return files;
}

function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.keys(value).sort().map((key) => [key, canonical(value[key])]));
  }
  return value;
}

// Local artifact replays can omit GitHub's context. A supplied context must
// account for every job, including the parent of each matrix expansion.
function githubNeeds(raw) {
  if (raw === undefined) return null;
  try {
    const needs = JSON.parse(raw);
    if (needs && typeof needs === 'object' && !Array.isArray(needs)) return needs;
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
  }
  return {};
}

function gate(flags) {
  if (!flags.commit) throw new Error('gate needs --commit');
  const dir = resultRoot(flags);
  const baseline = flags.baseline ? readJson(flags.baseline) : {};
  const ci = baseline.ci || {};
  const expectedJobs = (flags['expected-jobs'] ? flags['expected-jobs'].split(',') : ci.expected_jobs || [])
    .map((value) => value.trim()).filter(Boolean);
  if (expectedJobs.length === 0) throw new Error('gate needs expected jobs');
  const expectedSkips = ci.expected_skips || [];
  const expectedCommit = flags.commit;
  const expectedRunId = flags['run-id'] || null;
  const expectedRunAttempt = flags['run-attempt'] || null;
  const needs = githubNeeds(process.env.NEEDS_JSON);

  const loaded = new Map();
  const extras = [];
  const duplicates = [];
  for (const path of listJsonFiles(dir)) {
    let result;
    try {
      result = readJson(path);
    } catch {
      continue;
    }
    const id = result && typeof result.job_id === 'string' ? result.job_id : null;
    if (!id) continue;
    if (loaded.has(id)) duplicates.push(id);
    loaded.set(id, result);
    if (!expectedJobs.includes(id)) extras.push(id);
  }

  const redJobs = [];
  const missing = [];
  const stale = [];
  const unexpectedSkips = [];
  const skippedTests = [];
  const jobs = [];
  let dependencyReference = null;
  let dependencyReferenceJob = null;
  const totals = {
    jobs_total: expectedJobs.length,
    jobs_passed: 0,
    jobs_failed: 0,
    jobs_missing: 0,
    jobs_skipped: 0,
    tests_passed: 0,
    tests_failed: 0,
    tests_ignored: 0,
    gates_passed: 0,
    gates_failed: 0,
    steps_passed: 0,
    steps_failed: 0,
    skipped_tests: 0,
    unexpected_skips: 0,
  };

  for (const id of duplicates) {
    redJobs.push({ id, name: id, reasons: [`duplicate result artifacts for ${id}`] });
  }

  for (const id of expectedJobs) {
    const result = loaded.get(id);
    if (!result) {
      missing.push(id);
      totals.jobs_missing += 1;
      redJobs.push({ id, name: id, reasons: ['missing result artifact'] });
      jobs.push({
        id,
        name: id,
        result: 'red',
        reasons: ['missing result artifact'],
        counts: null,
        skipped: [],
      });
      continue;
    }
    const reasons = [];
    const jobName = result.job_name || id;
    if (needs) {
      const parent = id === 'macos-intel' ? 'macos-intel' : id.replace(/^(macos|ci-self-check|controls)-.+$/, '$1');
      const outcome = needs[parent]?.result;
      if (!outcome) reasons.push(`invalid NEEDS_JSON or missing GitHub result for ${parent}`);
      else if (outcome !== 'success') reasons.push(`github job result: ${outcome}`);
    }
    const status = result.status || 'unknown';
    if (status !== 'success') {
      reasons.push(`job status: ${status}`);
      if (status === 'skipped') reasons.push('skipped job');
      if (status === 'cancelled') reasons.push('cancelled job');
    }
    if (status === 'success' && result.exit_status !== undefined && result.exit_status !== 'success' && result.exit_status !== 0) {
      reasons.push(`exit status: ${result.exit_status}`);
    }
    let staleJob = false;
    if (result.commit !== expectedCommit) {
      staleJob = true;
      reasons.push(`commit ${result.commit || '(missing)'} != expected ${expectedCommit}`);
    }
    if (result.head_commit !== expectedCommit) {
      staleJob = true;
      reasons.push(`checked-out commit ${result.head_commit || '(missing)'} != expected ${expectedCommit}`);
    }
    if (result.commit_matches !== true) {
      staleJob = true;
      reasons.push('checked-out commit did not match tested commit');
    }
    if (expectedRunId && result.run_id !== expectedRunId) {
      staleJob = true;
      reasons.push(`run id ${result.run_id || '(missing)'} != expected ${expectedRunId}`);
    }
    if (expectedRunAttempt && result.run_attempt !== expectedRunAttempt) {
      staleJob = true;
      reasons.push(`run attempt ${result.run_attempt || '(missing)'} != expected ${expectedRunAttempt}`);
    }
    if (staleJob) stale.push(id);

    const counts = result.counts;
    const countKeys = [
      'tests_passed', 'tests_failed', 'tests_ignored', 'gates_passed', 'gates_failed',
      'steps_recorded', 'steps_passed', 'steps_failed',
    ];
    if (!counts || typeof counts !== 'object' || countKeys.some((key) => !Number.isSafeInteger(counts[key]) || counts[key] < 0)) {
      reasons.push('missing counts');
    } else {
      for (const [key, minimum] of Object.entries(ci.minimum_counts?.[id] ?? {})) {
        if (!Number.isSafeInteger(minimum) || minimum < 1 || !Object.hasOwn(counts, key)) {
          reasons.push(`invalid minimum count for ${key}`);
        } else if (counts[key] < minimum) {
          reasons.push(`${key}: ${counts[key]} below required minimum ${minimum}`);
        }
      }
      if (counts.tests_failed > 0) reasons.push(`failed tests: ${counts.tests_failed}`);
      if (Array.isArray(result.failed_tests) && result.failed_tests.length > 0) {
        reasons.push(`failed test names: ${result.failed_tests.map((item) => item.name).join(', ')}`);
      }
      if (counts.gates_failed > 0) reasons.push(`failed gates: ${counts.gates_failed}`);
      if (Array.isArray(result.red_steps) && result.red_steps.length > 0) {
        reasons.push(`red steps: ${result.red_steps.map((step) => `${step.label}(${step.exit_code})`).join(', ')}`);
      }
      const steps = Array.isArray(result.steps) ? result.steps : null;
      if (!steps || steps.length < 1 || counts.steps_recorded < 1) {
        reasons.push('no recorded steps');
      } else if (steps.some((step) => !step || typeof step.label !== 'string' || typeof step.exit_code !== 'number')) {
        reasons.push('invalid recorded steps');
      } else {
        const passedSteps = steps.filter((step) => step.exit_code === 0 && !step.signal).length;
        const failedSteps = steps.length - passedSteps;
        if (counts.steps_recorded !== steps.length || counts.steps_passed !== passedSteps || counts.steps_failed !== failedSteps) {
          reasons.push(`step counts do not match recorded steps (recorded=${counts.steps_recorded}/${counts.steps_passed}/${counts.steps_failed}, actual=${steps.length}/${passedSteps}/${failedSteps})`);
        }
        if (status === 'success' && passedSteps < 1) reasons.push('no passed steps');
        for (const label of ci.required_steps?.[id] ?? []) {
          const matching = steps.filter((step) => step.label === label);
          if (matching.length !== 1 || matching[0].exit_code !== 0 || matching[0].signal) {
            reasons.push(`required step ${label} must appear once and pass (found ${matching.length})`);
          }
        }
      }
      if (counts.steps_failed > 0) reasons.push(`failed steps: ${counts.steps_failed}`);
      totals.tests_passed += counts.tests_passed;
      totals.tests_failed += counts.tests_failed;
      totals.tests_ignored += counts.tests_ignored;
      totals.gates_passed += counts.gates_passed;
      totals.gates_failed += counts.gates_failed;
      totals.steps_passed += counts.steps_passed;
      totals.steps_failed += counts.steps_failed;
    }

    const hashes = result.dependency_hashes;
    if (!hashes || typeof hashes !== 'object' || Object.keys(hashes).length === 0) {
      reasons.push('missing dependency hashes');
    } else {
      const encoded = JSON.stringify(canonical(hashes));
      if (dependencyReference === null) {
        dependencyReference = encoded;
        dependencyReferenceJob = id;
      } else if (dependencyReference !== encoded) {
        reasons.push(`dependency hash mismatch with ${dependencyReferenceJob}`);
      }
    }

    const skipped = Array.isArray(result.skipped) ? result.skipped : [];
    if (counts && typeof counts.tests_ignored === 'number' && counts.tests_ignored > skipped.length) {
      reasons.push(`unaccounted ignored tests: ${counts.tests_ignored} ignored but only ${skipped.length} named`);
    }
    const jobSkipped = [];
    for (const skip of skipped) {
      const name = typeof skip.name === 'string' ? skip.name.trim() : '';
      const reason = typeof skip.reason === 'string' ? skip.reason.trim() : '';
      const expectedSkip = Boolean(reason) && expectedSkips.some((entry) => entry.name === name && String(entry.reason || '').trim() === reason);
      const entry = {
        job: id,
        name: name || '(unnamed skip)',
        reason,
        suite: skip.suite || null,
        expected: expectedSkip,
      };
      skippedTests.push(entry);
      jobSkipped.push(entry);
      if (!expectedSkip) {
        unexpectedSkips.push(entry);
        reasons.push(`unexpected skip: ${entry.name}${reason ? ` (${reason})` : ' (no reason)'}`);
      }
    }

    const red = reasons.length > 0;
    if (red) {
      totals.jobs_failed += 1;
      if (status === 'skipped') totals.jobs_skipped += 1;
      redJobs.push({ id, name: jobName, reasons });
    } else {
      totals.jobs_passed += 1;
    }
    jobs.push({
      id,
      name: jobName,
      result: red ? 'red' : 'pass',
      status,
      exit_status: result.exit_status ?? null,
      commit: result.commit ?? null,
      head_commit: result.head_commit ?? null,
      commit_matches: result.commit_matches === true,
      runner: result.runner || null,
      counts: counts || null,
      skipped: jobSkipped,
      reasons,
    });
  }

  totals.skipped_tests = skippedTests.length;
  totals.unexpected_skips = unexpectedSkips.length;
  const green = redJobs.length === 0 && missing.length === 0 && stale.length === 0 && unexpectedSkips.length === 0;
  const output = {
    schema: 1,
    workflow: process.env.GITHUB_WORKFLOW || 'CI',
    run_id: expectedRunId || process.env.GITHUB_RUN_ID || '',
    run_attempt: expectedRunAttempt || process.env.GITHUB_RUN_ATTEMPT || '',
    event: process.env.GITHUB_EVENT_NAME || '',
    ref: process.env.GITHUB_REF || '',
    commit: expectedCommit,
    result: green ? 'pass' : 'fail',
    green,
    exit_status: green ? 'success' : 'failure',
    counts: totals,
    expected_jobs: expectedJobs,
    jobs,
    red_jobs: redJobs,
    missing,
    stale,
    unexpected_skips: unexpectedSkips,
    skipped_tests: skippedTests,
    extra_jobs: extras,
  };
  const out = flags.out || join(dir, 'ci-result.json');
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, `${JSON.stringify(output, null, 2)}\n`);

  const lines = [];
  lines.push(`CI result for ${expectedCommit}: ${green ? 'GREEN (promotion allowed)' : 'RED (promotion blocked)'}`);
  for (const job of jobs) {
    const counts = job.counts || {};
    lines.push(`  ${job.id}: ${job.result} status=${job.status ?? 'missing'} passed=${counts.tests_passed ?? 0} failed=${counts.tests_failed ?? 0} ignored=${counts.tests_ignored ?? 0}${job.reasons.length ? ` reasons=${job.reasons.join('; ')}` : ''}`);
  }
  for (const skip of skippedTests) {
    lines.push(`  skip ${skip.job}/${skip.name}: ${skip.reason || '(no reason)'} [${skip.expected ? 'expected' : 'UNEXPECTED'}]`);
  }
  console.log(lines.join('\n'));

  if (flags.summary) {
    const summary = [];
    summary.push(`## CI result for \`${expectedCommit}\`: ${green ? 'GREEN' : 'RED'}`);
    summary.push('');
    summary.push(`Promotion: **${green ? 'allowed' : 'blocked'}**`);
    summary.push('');
    summary.push('| Job | Result | Passed | Failed | Ignored | Skipped tests | Reasons |');
    summary.push('| --- | --- | ---: | ---: | ---: | --- | --- |');
    for (const job of jobs) {
      const counts = job.counts || {};
      const skippedNames = job.skipped.map((skip) => `${skip.name}${skip.expected ? '' : ' (UNEXPECTED)'}: ${skip.reason || 'no reason'}`).join('; ');
      summary.push(`| ${job.id} | ${job.result} (${job.status ?? 'missing'}) | ${counts.tests_passed ?? 0} | ${counts.tests_failed ?? 0} | ${counts.tests_ignored ?? 0} | ${skippedNames || 'none'} | ${job.reasons.join('; ') || 'none'} |`);
    }
    if (missing.length) summary.push(`\nMissing jobs: ${missing.join(', ')}`);
    if (stale.length) summary.push(`\nStale jobs: ${stale.join(', ')}`);
    if (unexpectedSkips.length) {
      summary.push('\nUnexpected skips:');
      for (const skip of unexpectedSkips) summary.push(`- ${skip.job}: ${skip.name} (${skip.reason || 'no reason'})`);
    }
    if (skippedTests.length) {
      summary.push('\nSkipped tests:');
      for (const skip of skippedTests) summary.push(`- ${skip.job}: ${skip.name} — ${skip.reason || 'no reason'} (${skip.expected ? 'expected' : 'UNEXPECTED'})`);
    }
    summary.push('');
    appendFileSync(flags.summary, `${summary.join('\n')}\n`);
  }
  return green ? 0 : 1;
}

function checkCommit(flags) {
  if (!flags.expected) throw new Error('check-commit needs --expected');
  const head = currentCommit();
  if (!head || head !== flags.expected) {
    console.error(`ERROR: checked-out commit ${head || '(unknown)'} != expected ${flags.expected}`);
    return 1;
  }
  console.log(`commit ${head} matches checked-out HEAD`);
  return 0;
}

async function main() {
  const [command, ...argv] = process.argv.slice(2);
  if (!command || command === '--help' || command === '-h') {
    usage();
    return command ? 0 : 2;
  }
  const { flags, rest } = parseArgs(argv);
  if (command === 'run') return runCommand(flags, rest);
  if (command === 'record') return recordResult(flags);
  if (command === 'gate') return gate(flags);
  if (command === 'check-commit') return checkCommit(flags);
  usage();
  return 2;
}

main().then((code) => {
  process.exitCode = code;
}).catch((error) => {
  console.error(`ci_result: ${error.message}`);
  process.exitCode = 1;
});
