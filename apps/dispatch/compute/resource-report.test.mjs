import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { verifyResourceReport } from "./resource-report.mjs";

assert.equal(process.argv.length, 3, "Usage: node resource-report.test.mjs <resource-report.json>");
const report = JSON.parse(readFileSync(process.argv[2], "utf8"));
verifyResourceReport(report);

function reject(mutate, diagnostic) {
  const changed = structuredClone(report);
  const ops = (label) => changed.rows.find((row) => row.label === label).operations;
  mutate(changed, ops);
  assert.throws(() => verifyResourceReport(changed), diagnostic);
}

reject((_, ops) => {
  const resident = ops("resident");
  const copy = resident.findIndex(([op]) => op === "copy");
  resident.splice(copy, 0, resident[copy]);
}, /resident WebGPU operations/);
reject((_, ops) => {
  const injected = ops("injected copy");
  injected.splice(injected.findIndex(([op]) => op === "copy"), 1);
}, /genuine duplicate/);
reject((_, ops) => {
  const resize = ops("resize");
  const allocation = resize.findIndex(([op]) => op === "alloc");
  resize.unshift(resize.splice(allocation, 1)[0]);
}, /resize WebGPU operations/);
reject((_, ops) => {
  ops("cold one-byte refusal").push(["device"]);
}, /cold one-byte refusal WebGPU operations/);
reject((_, ops) => {
  ops("exact-budget cold").find(([op]) => op === "write").pop();
}, /exact-budget cold WebGPU operations/);
reject((_, ops) => {
  ops("resident").find(([op]) => op === "read").at(-1)[4] ^= 1;
}, /resident WebGPU operations/);
reject((changed) => {
  changed.sources["index.mjs"] = "0".repeat(64);
}, /capture source hashes/);
reject((changed) => {
  changed.inputs.query.radius++;
}, /fixture digest/);
reject((changed) => {
  changed.adapters[0].isFallbackAdapter = true;
}, /physical WebGPU adapter/);

console.log("Rejected 9 resource report mutations");
