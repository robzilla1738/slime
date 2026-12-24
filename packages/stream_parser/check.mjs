import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {pathToFileURL} from "node:url";

const root = mkdtempSync(join(tmpdir(), "slime-stream-"));
const client = join(root, "client");
const parser = join(root, "parser");
mkdirSync(client);
mkdirSync(parser);
for (const file of ["slime.toml", "lib.slime"]) {
  copyFileSync(new URL(file, import.meta.url), join(client, file));
}
copyFileSync(new URL("../../std/json.slime", import.meta.url), join(parser, "lib.slime"));
writeFileSync(join(parser, "slime.toml"), '[package]\nname = "json"\nversion = "0.3.0"\n');

const cases = new Map([
  ["[1]", 4], ["[]", 3], ["true", 2], ['{"a":1,"b":[true,null,-0.5]}', 11],
  ["[1,]", 0], ['{"a":1,"a":2}', 0], ['["é"]', 4], ["[" + "1,".repeat(55) + "1]", 59],
]);
for (const profile of ["debug", "release"]) {
  const out = join(root, profile);
  execFileSync(process.env.SLIME ?? "target/debug/slime", ["build", client, "--offline", "--lib",
    "--target", "web", "--" + profile, "--out", out]);
  const {loadScan} = await import(pathToFileURL(join(out, "scan.mjs")));
  const scan = await loadScan(readFileSync(join(out, "scan.wasm")));
  for (const [input, expected] of cases) {
    const data = new TextEncoder().encode(input);
    // The last value selects the single-slice implementation.
    for (let i = 0; i <= data.length + 1; i++) {
      assert.equal(scan.count_events(data, i), expected, input + " split at byte " + i);
    }
  }
}
console.log("Streaming and whole-input JSON event counts passed in debug and release");
