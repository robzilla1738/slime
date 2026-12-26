// Keep a timer deadline outside the exact JavaScript Number range.
import { readFileSync } from "node:fs";

export const clockSources = ["timers", "children"].map(name =>
  readFileSync(new URL(`../../../bench/v06/replay/clock/${name}.slime`, import.meta.url), "utf8"));

export function verifyClock(engine, [timers, children]) {
  const timerTape = "clock-v1|0,now_ns,,u64:9007199254740993|0,sleep_until_ns,u64:9007199254740993,u64:1|0,poll_ready_timers,,u64:1|0,delta_secs,,f32:0x3f000000|0,unix_ms,,u64:1570000000000";
  const childTape = "clock-v1|1,now_ns,,u64:7|2,delta_secs,,f32:0x3e800000";
  for (const [originalSource, clockReplay] of [[timers, timerTape], [children, childTape]]) {
    const fix = originalSource.replace("/ divisor", "/ max(divisor, 1u32)");
    const check = (source, verdict, overrides = {}) => {
      const row = engine.proveEdit(source, "rate", [], 200_000, {
        args: ["u32:0"], expectValue: "u32:10", originalSource, clockReplay, ...overrides,
      });
      if (row.verdict !== verdict || row.ok !== (verdict === "fixed_for_case"))
        throw Error(JSON.stringify(row));
      return row;
    };
    const proof = check(fix, "fixed_for_case");
    check(originalSource, "still_broken");
    check(fix.replace("10u32 /", "999u32 /"), "still_broken");
    check(fix, "inconclusive", { sims: 1 });
    check(fix, "inconclusive", { clockReplay: "clock-v1" });
    check(fix, "inconclusive", { clockReplay: clockReplay + "|0,now_ns,,u64:1" });
    const wrong = originalSource === timers
      ? fix.replace("sleep_until_ns(now)", "sleep_until_ns(now + 1u64)")
      : fix.replace("spawn { let _now", "spawn { let _idle = 0u32 }\n        spawn { let _now");
    check(wrong, "diverged");
    if (originalSource === children && ![1, 2].every(id => proof.events.some(e => e.task_id === id)))
      throw Error("Child clock writes lost their task identity");
    const regression = `\ntest "replay" uses { Clock } replay "${clockReplay}" { assert rate(0u32) == 10u32 }\n`;
    for (const source of [fix, originalSource, wrong]) {
      const result = engine.runTests(source + regression);
      if (result.passed !== Number(source === fix) || result.failed !== Number(source !== fix))
        throw Error(JSON.stringify(result));
    }
  }
  return true;
}
