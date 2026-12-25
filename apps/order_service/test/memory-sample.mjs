import { getHeapStatistics } from "node:v8";

export function isolate() {
  const stats = getHeapStatistics();
  return {
    heapBytes: stats.used_heap_size, physicalBytes: stats.total_physical_size,
    externalBytes: stats.external_memory,
  };
}
