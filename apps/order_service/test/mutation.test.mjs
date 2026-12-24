import assert from "node:assert/strict";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { loadImporter, parseImport } from "../importer.mjs";
import { openStore } from "../store.mjs";
import { snapshot, wasm } from "./driver.mjs";
import { expected, initial, step } from "./model.mjs";

const fixture = JSON.parse(readFileSync(new URL("./split-transaction.json", import.meta.url)));
const importer = await loadImporter(wasm);
const directory = mkdtempSync(join(tmpdir(), "slime-mutation-"));
let counter = 0;

function replay(trace, split) {
  const database = join(directory, String(counter++));
  const db = new DatabaseSync(database);
  const failure = new Error("injected failure persisting request");
  const prepare = db.prepare.bind(db);
  db.prepare = sql => {
    if (!sql.startsWith("INSERT INTO requests")) return prepare(sql);
    return { run() {
      if (split) db.exec("COMMIT");
      throw failure;
    } };
  };
  const execute = openStore(db, importer);
  let state = initial;
  let job;
  try {
    for (const event of trace) {
      const next = step(state, event);
      if (!next) return null;
      if (event[0] === "submit") job = parseImport(importer, Buffer.from(JSON.stringify(fixture.input)));
      if (event[0] === "commit") {
        assert.throws(() => execute({
          ...job, cancelled: new Int32Array(new SharedArrayBuffer(4)), deadline: performance.now() + 2000,
        }), error => error === failure);
        // The storage failure must cancel the operation before acknowledgement.
        state = step(state, ["cancel", event[1]]);
      } else {
        state = next;
      }
    }
  } finally {
    db.close();
  }
  return { expected: expected(state), observed: snapshot(database) };
}

test("failure to persist a request rolls back orders and total", () => {
  const run = replay(fixture.trace, false);
  assert.deepEqual(run.observed, run.expected);
});

test("independent oracle detects and minimizes a split-transaction mutation", () => {
  const violation = { expected: fixture.expected, observed: fixture.observed };
  let trace = [["query", "B"], ["submit", "A"], ["duplicate", "A"], ["commit", "A"], ["restart"], ["query", "A"]];
  assert.deepEqual(replay(trace, true), violation);
  for (let i = trace.length - 1; i >= 0; i--) {
    const shorter = trace.toSpliced(i, 1);
    const run = replay(shorter, true);
    if (run && JSON.stringify(run) === JSON.stringify(violation)) trace = shorter;
  }
  assert.deepEqual(trace, fixture.trace);
  assert.deepEqual(replay(trace, true), violation);
  for (let i = 0; i < trace.length; i++) {
    assert.notDeepEqual(replay(trace.toSpliced(i, 1), true), violation);
  }
});
