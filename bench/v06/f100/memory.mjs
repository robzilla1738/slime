// Sample after the repaired revision, outside the timed interval. Use one
// process table for simultaneous RSS. Linux additionally exposes VmHWM.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {readFileSync} from "node:fs";

export function sample(roots) {
  const table = execFileSync("ps", ["-axo", "pid=,ppid=,rss="], {encoding:"utf8"});
  const processes = table.trim().split("\n").map(line => {
    const [pid, parent, rssKiB] = line.trim().split(/\s+/).map(Number);
    return {pid, parent, rssKiB};
  });
  const selected = new Map();
  function add(pid, role) {
    const entry = processes.find(row => row.pid === pid);
    assert(entry && entry.rssKiB > 0 && !selected.has(pid), "missing or duplicate process " + pid);
    const row = {...entry, role};
    if (process.platform === "linux") {
      const status = readFileSync("/proc/" + pid + "/status", "utf8");
      row.highWaterKiB = Number(/^VmHWM:\s+(\d+) kB$/m.exec(status)?.[1]);
      assert(Number.isSafeInteger(row.highWaterKiB) && row.highWaterKiB > 0);
    }
    selected.set(pid, row);
    for (const child of processes) if (child.parent === pid) add(child.pid, "child");
  }
  for (const [role, pid] of Object.entries(roots)) add(pid, role);
  return [...selected.values()];
}
