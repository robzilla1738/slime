// Exercise offline checks against a real save log, including negative controls.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {digest} from "../../v06/f100/fixture.mjs";
import {verify} from "./verify-save.mjs";

const [binary, log] = process.argv.slice(2);
const lines = readFileSync(log, "utf8").trimEnd().split("\n").map(line => JSON.parse(line));
const compiler = digest(readFileSync(binary));
verify(lines, compiler);
const changes = {
  wrongTransport: rows => { rows[0].handoff = !rows[0].handoff; },
  impossibleAdoption: rows => { rows[1].adopted = 2; },
  missingEdit: rows => rows.splice(2, 1),
  staleRevision: rows => { rows[1].observed = rows[0].startupObserved; },
  staleFile: rows => { rows[3].version = rows[1].version; },
  misordered: rows => { rows[1].generation++; },
  spuriousWakeup: rows => { rows[2].wakeup = "poll"; },
  droppedControl: rows => { delete rows.at(-1).controls.recovered; },
  wrongError: rows => { rows.at(-1).controls.diagnostic = "E0301"; },
  bogusDuration: rows => { rows[3].ms = -1; },
  overlappingPhases: rows => { rows[1].phasesMs.refresh = rows[1].phasesMs.settle + 1; },
  partialVnode: rows => {
    delete rows[1].refreshedPaths;
    delete rows[1].adopted;
    rows[1].phasesMs.acquire = 0;
  },
  missingStale: rows => { delete rows.at(-1).staleConflicts; },
  wrongTail: rows => { rows.at(-1).leaf.p95++; },
  differentCompiler: rows => { rows[0].compiler = "wrong"; },
};
for (const [name, change] of Object.entries(changes)) {
  const edited = structuredClone(lines);
  change(edited);
  assert.throws(() => verify(edited, compiler), assert.AssertionError, name);
}
console.log("Rejected", Object.keys(changes).length, "altered editor reports");
