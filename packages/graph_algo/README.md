# graph_algo

Directed and weighted graph algorithms (`BFS`, `Kahn` topological sort with cycle detection, `Dijkstra` shortest paths, `Tarjan` strongly connected components) using caller-owned CSR buffers (`@no_alloc`, zero grants, no `trusted`).

- **Capabilities / grants:** none (grant-free, no `trusted`, no `extern "c"`).
- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`

## API

- `GraphError`
- `bfs_distances(offsets, targets, n, start, mut dist)`
- `kahn_topo_sort(offsets, targets, n, mut order)`
- `dijkstra(offsets, targets, weights, n, start, mut dist)`
- `tarjan_scc_count(offsets, targets, n, mut comp_out)`
