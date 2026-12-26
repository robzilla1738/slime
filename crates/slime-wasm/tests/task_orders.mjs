// Run the same fixtures in Node and in the shipped browser engine.
import { readFileSync } from "node:fs";

export const fixtures = Object.fromEntries(
  ["orig", "fixed", "race", "trapping", "nested"].map(name => [
    name, readFileSync(new URL(`../../../bench/v06/replay/schedules/${name}.slime`, import.meta.url), "utf8"),
  ]),
);

export function verifyOrders(engine, sources) {
  const proof = (name, opts, budget = 200_000) => engine.proveEdit(sources[name], "settle", [], budget, {
    args: ["u64:0"], originalSource: sources.orig, expectValue: "u64:18", ...opts,
  });
  function check(result, verdict, passed, attempted) {
    if (result.verdict !== verdict || result.ok !== (verdict === "fixed_for_case") ||
        result.sim_runs_passed !== passed || result.sim_attempted !== attempted) {
      throw Error(JSON.stringify(result));
    }
  }
  const fixed = proof("fixed", { sims: 5 });
  check(fixed, "fixed_for_case", 5, 5);
  if (fixed.sim_model !== "vm_sibling_order" || !fixed.events.length || fixed.truncated)
    throw Error("Reference trace or schedule model missing");
  check(proof("fixed", { sims: 6 }), "inconclusive", 5, 5);
  check(proof("nested", { sims: 3 }), "fixed_for_case", 3, 3);
  check(proof("nested", { sims: 4 }), "inconclusive", 3, 3);
  // Capturing divisor again in the inner scope adds a second environment.
  // The same result for this input must still fail the cleanup comparison.
  const extraCapture = sources.nested.replace("3u64", "3u64 / max(divisor, 1u64)");
  const changed = engine.proveEdit(extraCapture, "settle", [], 200_000, {
    args: ["u64:0"], originalSource: sources.orig, expectValue: "u64:18", sims: 3,
  });
  check(changed, "inconclusive", 0, 0);
  if (!changed.summary.includes("completed cleanup changed")) throw Error(JSON.stringify(changed));
  for (const name of ["race", "trapping"]) {
    check(proof(name, { continueSim: true }), "fixed_for_case", 1, 1);
    const failure = proof(name, { sims: 5 });
    check(failure, "still_broken", 1, 2);
    if (JSON.stringify(failure.sim_last_choices) !== "[[3,1],[2,0]]")
      throw Error("Missing failing dispatch history");
  }
  const limited = proof("fixed", { sims: 5 }, 100);
  if (limited.verdict !== "inconclusive" || !limited.summary.includes("step limit") ||
      limited.sim_runs_passed < 1 || limited.sim_attempted !== limited.sim_runs_passed + 1)
    throw Error(JSON.stringify(limited));
  for (const invalid of [{ sims: -1 }, { sims: 1.5 }, { sims: "2" }, { continueSim: "yes" }]) {
    if (proof("fixed", invalid).verdict !== "inconclusive") throw Error("Invalid request accepted");
  }
  return true;
}
