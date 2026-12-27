// Re-read real traces and check that each damaged observation is rejected.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {digest} from "../../v06/f100/fixture.mjs";
import {watch, saves} from "./sustained.mjs";

const [compilerPath, tests, disk] = process.argv.slice(2);
const compiler = digest(readFileSync(compilerPath));
function controls(path, verify, changes) {
  const lines = readFileSync(path, "utf8").trimEnd().split("\n").map(JSON.parse);
  verify(lines, compiler);
  for (const [name, change] of Object.entries(changes)) {
    const rows = structuredClone(lines);
    change(rows);
    assert.throws(() => verify(rows, compiler), assert.AssertionError, name);
  }
  console.log("Rejected", Object.keys(changes).length, "altered observations in", path);
}
controls(tests, watch, {
  missingSample: rows => { delete rows[100].rssKiB; },
  repeatedEdit: rows => { rows[101] = rows[100]; },
  changedProcess: rows => { rows[100].processes[0].pid++; },
  falsePass: rows => { rows[9999].failed = 0; },
  staleRevision: rows => { rows[1].revision = rows[2].revision; },
  falsePeak: rows => { rows[10002].peakKiB--; },
  shortenedTrace: rows => rows.pop(),
  lostDiagnostic: rows => { rows[10003].errors--; },
  wrongCompiler: rows => { rows[10001].compiler = "unknown"; },
});
controls(disk, saves, {
  missingSample: rows => { rows[125].processes = []; },
  hiddenChild: rows => { rows[250].processes.push({role:"child",pid:7,rssKiB:1}); },
  changedWatcher: rows => { rows[375].processes[1].pid++; },
  wrongRound: rows => { rows[124].processes = rows[125].processes; },
  badMemory: rows => { rows[12500].processes[0].rssKiB = -1; },
});
