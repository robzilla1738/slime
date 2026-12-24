// A row count and phase can participate in several independently balanced
// comparisons. Sharing a workload ID would pool incompatible ordering cycles.
export function* particleGroups(contract, full) {
  const sizes = full ? contract.row_count_strata : [100000];
  for (const n of sizes) {
    for (const [armSet, variants] of Object.entries(contract.arms)) {
      // Preserve the existing four-way workload name for report consumers.
      const workloadId = armSet === "layout_4way" ? "W3_particles" : `W3_particles_${armSet}`;
      for (const phase of Object.keys(contract.timing_boundaries)) {
        yield { n, phase, variants, workloadId };
      }
    }
  }
}
