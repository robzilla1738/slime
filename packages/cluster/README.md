# `cluster` — Pure-Slime Typed Cluster Graph, Wire Protocol & Collectives

Pure Slime (`edition = "2026"`, zero `unsafe`, zero native inputs, zero implicit capabilities) package paired with standalone Rust runtime [`crates/slime-cluster`](../../crates/slime-cluster):

- `src/graph.slime`: typed CPU/GPU/machine edges separating intra-device, intra-node, and inter-machine byte accounting with overflow guards.
- `src/protocol.slime`: `SLMCLST1` 36-byte header encode/decode, split-brain epoch fencing, rank bounds checks, and idempotent `EffectLog`.
- `src/collectives.slime`: rank-ordered Neumaier-compensated `all_reduce_sum_f64`, `all_gather_f64`, and `broadcast_f64` rejecting non-finite values and shape mismatches.
