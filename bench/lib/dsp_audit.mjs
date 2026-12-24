// Save the raw streams before interpreting the gate, including failures.
import { writeFileSync } from "node:fs";
import path from "node:path";

export const dspLog = "dsp-audit.log";

export function recordDspAudit(outDir, result) {
  const log = path.join(outDir, dspLog);
  const output = [result.stdout, result.stderr, result.error?.message]
    .filter(value => value != null).join("\n");
  writeFileSync(log, output, { flag: "wx" });
  if (result.status !== 0) throw new Error("Cranelift DSP audit failed, see " + log + "\n" + output);

  return parseDspAudit(output, log);
}

export function parseDspAudit(output, log = "DSP output") {
  const rows = {};
  for (const line of output.split("\n")) {
    const row = line.match(/DSP 48kHz (\d+)f \(budget ([\d.]+)ms\): p50=([\d.]+)ms p95=([\d.]+)ms p99=([\d.]+)ms worst=([\d.]+)ms underruns=(\d+)/);
    if (row) {
      const [, frames, budget_ms, p50_ms, p95_ms, p99_ms, worst_ms, underruns] = row.map(Number);
      if (rows[frames + "f"] || underruns !== 0) throw new Error("invalid DSP gate result in " + log);
      rows[frames + "f"] = { frames, budget_ms, p50_ms, p95_ms, p99_ms, worst_ms, underruns };
    }
    const tail = line.match(/DSP (\d+)f p999_ns=(\d+) max_ns=(\d+)/);
    if (tail) {
      const [, frames, p999_ns, max_ns] = tail.map(Number);
      const summary = rows[frames + "f"];
      if (!summary || summary.p999_ns !== undefined || p999_ns > max_ns ||
          max_ns > Math.round(frames * 1e9 / 48000)) {
        throw new Error("invalid DSP tail in " + log);
      }
      Object.assign(summary, { p999_ns, max_ns });
    }
  }
  // Historical compiler checkouts emitted only the per-size millisecond lines.
  const allocation = output.match(/DSP 900 callbacks: host_allocations=(\d+)/);
  const sizes = ["64f", "128f", "256f"];
  const hasTail = sizes.some(key => rows[key]?.p999_ns !== undefined);
  if (sizes.some(key => !rows[key]) || Object.keys(rows).length !== sizes.length ||
      ((hasTail || allocation) && (allocation?.[1] !== "0" || sizes.some(key => rows[key].p999_ns === undefined)))) {
    throw new Error("incomplete or allocating DSP audit in " + log);
  }
  return rows;
}
