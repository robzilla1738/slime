// Validate saved watch-repairs.mjs 1000 3 traces without running Slime.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {basename} from "node:path";
import {gunzipSync} from "node:zlib";
import {baseline, digest, revision} from "./fixture.mjs";
import {sources} from "./pin.mjs";

const paths = process.argv.slice(2);
assert(paths.length > 0, "usage: node verify-repairs.mjs LOG.jsonl.gz [LOG.jsonl.gz ...]");
const n = 1000;
const rounds = 3;
const pins = JSON.parse(readFileSync(new URL("pins.json", import.meta.url)));
assert.deepEqual(sources(), pins.sources, "F100 generator differs from pin");
const original = baseline(n);
const startRevision = revision(original);
assert.equal(startRevision, pins.full.revisions.baseline);
const driver = digest(readFileSync(new URL("../watch-repairs.mjs", import.meta.url)));
const archivedDriver = "200f93c8d42c3402d06da4d7ddad350f80def85668e7ea3c5e07bc4c55b322dd";
const paired006Driver = "38a63beb83179ba045434ecba4443c0dcc1c2826d35ba5c16bc9992f217aa22d";
const journalDriver = "756d4f1b057405f3602166a4f55bc76e3bf4f0ec1ce7d7efc2b397f063960102";
const sha256 = /^[0-9a-f]{64}$/;
const rates = "rates/src/lib.slime";
const callers = Array.from({length: 18}, (_, i) => `carrier_${i}/src/lib.slime`);
const call = "handling_0(mass)";
const goodCall = "handling_0(mass, 0)";
const badCall = "handling_0(mass, true)";
const repaired = callers.map(file => [file, original.get(file).replaceAll(call, goodCall)]);
// Rates is registered first, then each carrier in package-name order.
const checkingOrder = callers.toSorted();

function sourcePosition(text, index) {
  const preceding = text.slice(0, index);
  const lines = preceding.split("\n");
  return {byte: Buffer.byteLength(preceding), line: lines.length, col: [...lines.at(-1)].length + 1};
}

function diagnostics(files, parameter) {
  const errors = [];
  for (const [index, file] of checkingOrder.entries()) {
    const text = files.get(file);
    for (const match of text.matchAll(/handling_0\(mass(?:, (0|true))?\)/g)) {
      const [expression, argument] = match;
      if (parameter ? argument === "0" : argument === undefined) continue;
      let code = "E0309";
      let message = "unexpected argument passed to `handling_0`";
      let label = "no matching parameter";
      if (argument === undefined) {
        message = `missing required argument \`${parameter}\` in call to \`handling_0\``;
        label = `missing \`${parameter}\``;
      } else if (parameter) {
        code = "E0301";
        message = "type mismatch: expected `i32`, found `bool`";
        label = "expected `i32`";
      }
      const token = argument ?? expression;
      const offset = match.index + expression.lastIndexOf(token);
      const start = sourcePosition(text, offset);
      const end = sourcePosition(text, offset + token.length);
      const span = {
        file_id: index + 1, file,
        start_byte: start.byte, end_byte: end.byte,
        start_line: start.line, start_col: start.col, end_line: end.line, end_col: end.col,
      };
      errors.push({
        schema_version: 1, severity: "error", code, message, primary_span: span,
        labels: [{style: "primary", span, message: label}], notes: [], helps: [], suggestions: [],
      });
    }
  }
  return errors;
}

function expectedTrace() {
  const expected = [];
  let previous = original;
  const snapshot = (round, kind, files, parameter) => {
    const list = diagnostics(files, parameter);
    expected.push({
      round, kind, generation: expected.length + 1, source: revision(files),
      files: [...files].filter(([path, contents]) => previous.get(path) !== contents).length,
      errors: list.length, diagnostics: digest(JSON.stringify(list)),
    });
    previous = files;
  };
  snapshot(0, "startup", original);
  for (let round = 1; round <= rounds; round++) {
    const parameter = "offset_" + round;
    const extended = original.get(rates).replace(
      "handling_0(mass: i32) -> i32 { mass % 13 + 0 }",
      `handling_0(mass: i32, ${parameter}: i32) -> i32 { mass % 13 + ${parameter} }`,
    );
    assert.notEqual(extended, original.get(rates), "missing signature edit site");
    const first = round % 7;
    const other = (first + 1) % 7;
    const path = callers[first];
    const partial = original.get(path).replace(call, goodCall);
    const wrongType = partial.replace(call, badCall);
    for (const [kind, signature, changes] of [
      ["break", true, []],
      ["repair-all", true, repaired],
      ["undo-callers", true, []],
      ["undo-signature", false, []],
      ["break-again", true, []],
      ["repair-one", true, [[path, partial]]],
      ["repair-other-package", true, [[path, partial], repaired[other]]],
      ["wrong-type", true, [[path, wrongType], repaired[other]]],
      ["fix-type", true, [repaired[first], repaired[other]]],
      ["finish", true, repaired],
      ["wrong-after-clean", true, [...repaired, [path, wrongType]]],
      ["recover", true, repaired],
      ["undo-signature-first", false, repaired],
      ["undo-all", false, []],
    ]) {
      const files = new Map([...original, ...changes]);
      if (signature) files.set(rates, extended);
      snapshot(round, kind, files, signature ? parameter : undefined);
    }
  }
  return expected;
}

const expected = expectedTrace();
function verify(path) {
  const [header, ...rows] = gunzipSync(readFileSync(path)).toString("utf8").trimEnd().split(/\r?\n/)
    .map(line => JSON.parse(line));
  const footer = rows.pop();
  const {compiler, ...fixture} = header;
  assert.match(compiler, sha256, path + " compiler");
  if (fixture.driver === archivedDriver) {
    assert.deepEqual(fixture, {driver: archivedDriver, n, rounds, startRevision}, path + " archived fixture");
  } else if (fixture.driver === paired006Driver) {
    assert.deepEqual(fixture, {driver: paired006Driver, n, rounds, startRevision, stdin:true}, path + " paired006 fixture");
  } else if (fixture.driver === journalDriver && !fixture.stdin) {
    assert.deepEqual(fixture, {driver:journalDriver, n, rounds, startRevision, stdin:false}, path + " automatic fixture");
  } else {
    assert.equal(typeof fixture.stdin, "boolean", path + " stdin mode");
    assert.deepEqual(fixture, {driver, n, rounds, startRevision, stdin: fixture.stdin}, path + " fixture");
  }
  assert.equal(rows.length, expected.length, path + " generations");
  const observedBySource = new Map();
  const sourceByObserved = new Map();
  let elapsed = 0;
  let incrementalEdits = 0;
  for (const [i, row] of rows.entries()) {
    const saved = expected[i];
    const context = `${path} generation ${saved.generation} ${saved.kind}`;
    for (const [key, value] of Object.entries(saved)) {
      assert.equal(row[key], value, `${context} ${key}`);
    }
    const {source, observed, incremental, ms, writeMs, patch, reconcile} = row;
    assert.match(observed, sha256, `${context} observed revision`);
    assert.equal(observedBySource.get(source) ?? observed, observed, `${context} changed identity on revisit`);
    assert.equal(sourceByObserved.get(observed) ?? source, source, `${context} reused a stale identity`);
    observedBySource.set(source, observed);
    sourceByObserved.set(observed, source);

    assert.equal(typeof incremental, "boolean", `${context} incremental`);
    assert(Number.isFinite(ms) && Number.isFinite(writeMs) && writeMs >= 0 && writeMs <= ms, `${context} external elapsed time`);
    for (const [name, value, required] of [
      ["patch", patch, !row.errors || incremental],
      ["reconcile", reconcile, !row.errors],
    ]) {
      assert.equal(value !== undefined, required, `${context} ${name} presence`);
      if (required) assert(Number.isFinite(value) && value >= 0 && value <= ms + 0.001, `${context} ${name} time`);
    }
    if (i === 0) {
      assert(!incremental && patch === 0, `${context} startup`);
      continue;
    }
    elapsed += ms;
    incrementalEdits += Number(incremental);
  }
  assert.deepEqual(footer, {
    verified: rows.length, distinct: observedBySource.size, incremental: incrementalEdits,
  }, path + " footer");
  return {
    archive: basename(path), compiler, edits: rows.length - 1,
    diagnostics: expected.reduce((total, row) => total + row.errors, 0),
    distinct: observedBySource.size, incremental: incrementalEdits, elapsed_ms: elapsed,
  };
}

for (const result of paths.map(verify)) console.log(JSON.stringify(result));
