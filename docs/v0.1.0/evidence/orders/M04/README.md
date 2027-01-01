# Order M04 Evidence — Spread one program across many machines

## Summary

- **Order:** `M04` (*Spread one program across many machines*)
- **Base branch:** `v0.1.0/integration` at `e079f8e135f8af1c692562c227ec153d48f8ef70`
- **Work branch:** `v0.1.0/work/M04-spread-one-program-across-many-machines`
- **Scope:** `packages/cluster/`, `crates/slime-cluster/`, `docs/v0.1.0/evidence/orders/M04/` (zero root `Cargo.toml`/`Cargo.lock`, `runtime/`, or `crates/slime-cli/tests/golden/help.txt` edits; zero native files inside pure-Slime `packages/cluster/`).
- **Machine:** macOS 27.3.1 (26C91, arm64), Apple M5 Max (18 cores: 6P + 12E, 128 GiB RAM, 40-core Metal 4 GPU) — single host loopback multi-process validation.
- **Tool versions:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Python 3.15.3`.

## Deliverables

1. **Standalone zero-dependency Rust cluster crate (`crates/slime-cluster/`, `#![forbid(unsafe_code)]`, isolated `[workspace]`):**
   - `src/sha256.rs`: FIPS-180-4 SHA-256 over arbitrary bytes and IEEE-754 LE `f32`/`f64` arrays.
   - `src/wire.rs`: `SLMCLST1` framed binary protocol (36 B header + payload + 32 B SHA-256 trailer, `MAX_FRAME_BYTES = 16 MiB`), validating magic, version, `FrameType` (`1..=5`), and zeroed reserved header bytes before allocating payload buffers; `LinkAccounting` enforcing split-brain stale-epoch fencing, rank bounds, duplicate `(epoch, rank, seq)` rejection, and directed `(from, to)` byte totals.
   - `src/graph.rs`: typed `ClusterGraph` spanning CPU, multiple GPUs (`DeviceKind::Gpu(u32)`), and separate nodes (`NodeId`), with Kahn DAG cycle rejection, duplicate node/stage rejection, overflow-checked link byte accounting separating intra-node and inter-machine bytes, memory capacity enforcement, and CPU pinning for `Checkpoint`/`EffectCommit` stages when unspecified.
   - `src/collectives.rs`: exact `i128` fixed-point superaccumulation (`FIXED_SCALE = 1e12`, rejecting `NaN`/`Inf`/`|x| > 1e20` and checked overflow) for strictly associative, commutative `all_reduce_exact_sum_i128` across arbitrary shard partitions; rank-ordered Neumaier `all_reduce_rank_ordered_f64`, `all_gather_f64`, `reduce_scatter_f64`, and `broadcast_f64`.
   - `src/effect_log.rs`: idempotent `EffectLedger::execute_once` and `CheckpointSnapshot` (`SLMSNP01` magic + embedded SHA-256 + atomic `tmp`/`sync_all`/`rename`), rejecting truncation, bad magic, hash mismatch, non-finite floats (both encode and decode), `u32`/usize overflows, huge `elen` before allocation, and trailing bytes.
   - `src/text_model.rs` & `src/bin/slime-cluster-worker.rs`: generalized M03 causal text model (`vocab=8, d_model=4, num_heads=2, seq=6, 80 params` matching `packages/ml/src/train.slime`) across 1, 2, and 4 real OS worker processes over TCP loopback (`127.0.0.1:0`), verifying response `FrameType`, `rank`, and `seq` on every reply, with `WorkerPool` `Drop` cleanup, deterministic seeded SIGKILL fault injection + epoch bump + snapshot recovery + committed-effect replay probing.
2. **Pure-Slime package (`packages/cluster/`, `edition = "2026"`, zero `unsafe`, zero native inputs, zero implicit capabilities):**
   - `src/graph.slime`: typed `DeviceKind`, `StageRef`, `TensorEdge`, `LinkTraffic`, and overflow-checked `validate_edges` separating `intra_device_bytes`, `intra_node_bytes` (including `Cpu(0) <-> Gpu(0)` on the same node), and `inter_machine_bytes`.
   - `src/protocol.slime`: `SLMCLST1` 36-byte header encode/decode validating magic, version, `frame_type` (`1..=5`), zero reserved bytes, `payload_len <= 16 MiB`, epoch fence, and rank bounds; idempotent `EffectLog::commit_once`.
   - `src/collectives.slime`: overflow-guarded `all_reduce_sum_f64` (rank-ordered Neumaier), `all_gather_f64`, and `broadcast_f64` rejecting non-finite values and shape mismatches.
3. **Independent Python oracle (`docs/v0.1.0/evidence/orders/M04/verify_m04.py`):**
   - From-scratch Python implementation of SplitMix64 initialization, causal multi-head self-attention, Welford LayerNorm, softmax cross-entropy, backward pass, `10^12`-scaled integer `all_reduce`, AdamW, and `f32` LE SHA-256 hashing.

## Commands

```sh
cargo clippy --manifest-path crates/slime-cluster/Cargo.toml --all-targets -- -D warnings
cargo test --release --manifest-path crates/slime-cluster/Cargo.toml -- --nocapture
python3 -B docs/v0.1.0/evidence/orders/M04/verify_m04.py \
  c961aa0b454b48b2578183e29c57c1a0a783fddfe91aea00440ec70e31492d0f \
  96b41ce8dbaea6a9ef140ad8db3c6d4804cc076ddcbd59dbb6f665f111be0d16
slime check packages/cluster --offline
slime test packages/cluster/tests --backend vm
slime test packages/cluster/tests --backend jit
```

## Results

### Correctness, Parity, Fault Recovery, and Controls

- **`cargo clippy --manifest-path crates/slime-cluster/Cargo.toml --all-targets -- -D warnings`:** passed (0 warnings, 0 errors).
- **`cargo test --release --manifest-path crates/slime-cluster/Cargo.toml -- --nocapture`:** `5 passed; 0 failed` (`2.20s`).
  - **Failing-first control (`fips_sha256_and_naive_float_partition_drift_control`):** verifies FIPS-180-4 SHA-256(`"abc"`) and proves naive FP64 grouping changes bits (`(1e16 + 1) + (-1e16 + 1) = 0.0` vs `(1e16 + -1e16) + (1 + 1) = 2.0`), while exact `i128` `all_reduce_exact_sum_i128` produces identical values across 1-, 2-, and 4-way partitions.
  - **Negative controls (`wire_fencing_tamper_snapshot_and_negative_controls`):** rejects tampered trailer byte (`ChecksumMismatch`), truncated frame, bad magic, unsupported version, nonzero reserved header byte, stale epoch (`StaleEpoch`), out-of-bounds rank (`RankOutOfBounds`), duplicate `(epoch, rank, seq)` (`DuplicateSequence`), `NaN`/`Inf`/`1e30` gradients, `i128::MAX + 1` overflow, corrupted snapshot byte, and valid-SHA-256 crafted snapshot with `elen = u32::MAX` (`truncated effect list`, zero OOM); confirms `EffectLedger::execute_once` executes once (`count == 1`) and returns `AlreadyCommitted` on replay.
  - **Graph placement & link bytes (`typed_multi_machine_gpu_graph_placement_link_bytes_and_collectives`):** 2 nodes (`node-a` with `Cpu, Gpu(0), Gpu(1)`, `node-b` with `Cpu, Gpu(0)`), 4 stages; checkpoint stage lands on `Cpu`; exact link bytes `inter_machine = 16,384 B`, `intra_node = 8,192 B` (`4,096 B` GPU0->GPU1 + `4,096 B` GPU0->CPU); rejects cycle (`E_GRAPH_CYCLE`), unpinned `Checkpoint` on GPU-only node (`E_PLACEMENT_CAPACITY`), empty `reduce_scatter_f64` (`E_EMPTY_PAYLOAD`), overflowing finite Neumaier sums (`[1.0e308] + [1.0e308]` -> `E_NON_FINITE`), and out-of-bounds broadcast root; verifies `all_reduce_rank_ordered_f64`, `all_gather_f64`, `reduce_scatter_f64`, and `broadcast_f64`.
  - **Distributed M03 parity & kill recovery (`m03_text_model_exact_hash_parity_across_1_2_4_processes_and_kill_recovery`):**
    - `M04_PARITY sha256=c961aa0b454b48b2578183e29c57c1a0a783fddfe91aea00440ec70e31492d0f loss0=2.240902 lossN=0.000589 tx4=177600 rx4=325440 kills=[0, 16, 21, 36] recoveries=4 effects=60/60`
    - 1-, 2-, 4-worker clean runs and 4-worker fault-injected run (`kills=[0, 16, 21, 36]`, covering step 0 and three deterministic seeded mid-run kills) produce the exact same 32-byte SHA-256 digest with `4` recoveries and `60/60` unique effect executions (zero repeats).
- **Independent Python oracle (`verify_m04.py`):**
  - `ORACLE_PARITY_60 sha256=c961aa0b454b48b2578183e29c57c1a0a783fddfe91aea00440ec70e31492d0f loss0=2.240902 lossN=0.000589`
  - `ORACLE_SCALE_8 sha256=96b41ce8dbaea6a9ef140ad8db3c6d4804cc076ddcbd59dbb6f665f111be0d16`
  - `ORACLE_CROSS_LANG_EXACT_MATCH`
- **Pure-Slime `packages/cluster`:**
  - `slime check packages/cluster --offline`: `ok: package cluster (1 package(s) checked, 0 errors)`
  - `slime test packages/cluster/tests --backend vm`: `3 passed; 0 failed (24.79 ms)`
  - `slime test packages/cluster/tests --backend jit`: `3 passed; 0 failed (336.93 ms; compile 323.39 ms, run 0.49 ms)`
  - Includes `Cpu(0) -> Gpu(0)` same-node link accounting (`intra_device_bytes == 512`, `intra_node_bytes == 5120`, `inter_machine_bytes == 16384`), invalid `frame_type = 99`, oversized `payload_len = 16777217`, stale epoch, OOB rank, idempotent effect log, and non-finite/shape-mismatch collectives.

### Multi-Process Scaling (1, 2, 4 OS Worker Processes, TCP Loopback, Full Per-Step `fsync`)

All runs keep full `SLMCLST1` SHA-256 framing, TCP loopback transport, exact `i128` AllReduce, and atomic per-step `sync_all()` snapshot persistence enabled (`steps = 8, total_batch = 8, seed = 2026, lr = 0.08`, identical `sha256 = 96b41ce8dbaea6a9ef140ad8db3c6d4804cc076ddcbd59dbb6f665f111be0d16`):

| `extra_iters` | `w=1` | `w=2` (speedup, eff) | `w=4` (speedup, eff) | Notes |
| --- | ---: | ---: | ---: | --- |
| `1,500` | `130.21 ms` | `86.51 ms` (`1.51×`, `75.3%`) | `89.96 ms` (`1.45×`, `36.2%`) | Dominated by ~6 ms/step serial `fsync` (~49 ms over 8 steps) |
| `12,000` | `609.47 ms` | `342.61 ms` (`1.78×`, `88.9%`) | `201.90 ms` (`3.02×`, `75.5%`) | `w=4` still ~24% serial `fsync` |
| `24,000` (committed test) | `1120.12 ms` | `590.90 ms` (`1.90×`, `94.8%`) | `345.07 ms` (`3.25×`, `81.2%`) | Exceeds 80% linear efficiency on both `w=2` and `w=4` |

### Costs and Build Footprint

- `crates/slime-cluster` has zero external dependencies (`[dependencies]` empty), compiles in `0.85s` (`release`) and `0.17s` (`clippy` check).
- `packages/cluster` adds zero native inputs and zero capabilities; VM tests run in `24.79 ms` and JIT tests run in `0.49 ms` (`323.39 ms` compile).
- Wire overhead for 60 steps on 4 workers: `tx4 = 177,600 B`, `rx4 = 325,440 B` (`68 B` header+SHA-256 trailer per frame; `672 B` shard request payload, `1,288 B` `i128` gradient response payload).

## Still Open / Honest Limits

- **External owner-list items (unrun, stays open):**
  - `hardware`: four physical machines with GPUs on one network.
  - `money`: renting them, if not owned.
- **Software/workload honesty notes:**
  - All 1/2/4-worker runs executed as separate OS processes over `127.0.0.1:0` loopback on a single Apple M5 Max host; real multi-machine NIC latency, packet loss, TLS/mTLS transport auth, RDMA/NCCL collectives, and GPU kernel sharding across separate machines remain unrun pending the four-machine GPU cluster above.
  - Un-amplified 80-parameter M03 math (`extra_iters = 1`) is IPC/`fsync`-bound per step on a single host; `extra_iters = 24,000` models compute-bearing micro-batches while preserving per-step `fsync` durability.
  - `crates/slime-cluster` is a standalone workspace crate and is not yet wired as a compiler pass inside `slime-mir`/`slime-llvm` codegen.
  - Applicable fleet-wide scorecard rows (`A01`, `A22` 7,200 s endurance run, `A32` six-vendor GPU bit-exactness) remain open outside this order's single-host scope.

## Wave 1E Addendum — Authenticated/Encrypted `SLMCLST2` Transport & Remote `--listen`/`--peers`

- **Added `crates/slime-cluster/src/auth.rs` (`#![forbid(unsafe_code)]`, zero deps):**
  - RFC 2104 `hmac_sha256` (verified against RFC 4231 test case 2), constant-time `ct_eq32`, `SessionKey::from_hex`, SHA-256 CTR keystream Encrypt-then-MAC (`SLMCLST2` magic, version `2`, unique `(epoch, rank, seq)` nonce per frame), and mutual peer-identity challenge proofs (`peer_auth_proof` / `verify_peer_auth_proof`).
  - Strictly rejects wrong key, header/ciphertext/tag tamper, plaintext `SLMCLST1` downgrade (`BadMagic`), duplicate `(epoch, rank, seq)` replay, stale epoch, and out-of-bounds rank.
- **Configurable bind/remote peers (`src/bin/slime-cluster-worker.rs` + `run_cluster_training_with_auth` in `src/text_model.rs`):**
  - Supports `--connect ADDR`, `--listen BIND_ADDR`, `--rank R`, and `--auth-key-hex 64HEX` alongside legacy `<addr> <rank>` args; when `--auth-key-hex` is set, plaintext frames are refused.
- **Verification (`cargo clippy --all-targets -- -D warnings` 0w/0e; `cargo test --release`):**
  - `m04_cluster` **6/6 passed** (including `slmclst2_auth_encryption_tamper_downgrade_and_live_tcp_training` matching exact `c961aa0b...` SHA-256 on both 2-process `SLMCLST2` and `--listen`/`--peers` remote worker mode; `M04_SCALE w1=1218.27ms w2=647.06ms (94.1% eff) w4=379.15ms (80.3% eff)`).
  - `m04_review_birch_adversarial` **4/4 passed**.
  - External 4-machine physical GPU cluster remains open on the owner list.

## Wave 4D Addendum — End-to-End `slime cluster` CLI & Multi-Process Runtime

- **Files changed:**
  - `crates/slime-cluster/src/worker.rs` (exported from `lib.rs`): shared authenticated `SLMCLST2` worker server (`serve_worker_stream`, `run_worker_listen` printing `READY <local_addr>` for race-free `:0` binding), checkpointed peer coordinator (`run_on_live_workers`), exact single-node reference (`single_node_exact_sha256`), and self-contained fault-recovery rehearsal (`verify_multi_process_with_faults`).
  - `crates/slime-cli/Cargo.toml` & `Cargo.lock`: added local path dependency `slime-cluster = { path = "../slime-cluster" }` (`+1` line in `Cargo.lock`, zero external crates).
  - `crates/slime-cli/src/commands/cluster/mod.rs`: added top-level `slime cluster <plan|worker|run|verify>` (`cli` count `51 -> 52`):
    - `plan <file.slime> [--pipeline FN] [--elems N] [--topology JSON|PATH] [--json]`: compiles real Slime pipelines via `slime_lower::compute_graph::compile_pipeline_from_source` and places them via `slime_cluster::mir_bridge::place_mir_compute_graph` (failing closed on impure/invalid/empty-topology/unbounded graphs).
    - `worker --listen ADDR --rank N --secret HEX|env:VAR [--world-size N]`: standalone `SLMCLST2` authenticated TCP worker OS process.
    - `run --workers ADDRS --secret HEX|env:VAR [--steps N] [--batch N] [--seed N] [--lr F] [--checkpoint-dir DIR] [--json]`: drives live separate worker OS processes with atomic checkpoints and idempotent `EffectLedger` commits.
    - `verify [--workers N] [--steps N] [--batch N] [--kill-step K] [--seed N] [--lr F] [--json]`: spawns real `slime cluster worker` child OS processes, `SIGKILL`s one worker mid-run, recovers from checkpoint with zero repeated effects, and asserts exact 256-bit SHA-256 weight parity vs single-node exact `i128` execution.
  - `packages/cluster/src/{graph,lib}.slime`: added pure-Slime `format_topology_json` emitting canonical `slime cluster plan --topology` JSON (verified in inline self-test; `packages/cluster` remains 100% pure Slime, zero capabilities).
  - `crates/slime-cli/tests/w4d_cluster_e2e.rs`: end-to-end multi-OS-process CLI tests (`plan` positive + bad-topology + impure-GPU controls, `verify` with `SIGKILL` + exact SHA-256 parity + `6/6` effects, and `worker` + `run` over `SLMCLST2` TCP with `env:` secret + checkpoint file).
  - CLI goldens & generated facts synced (`51 -> 52`): `crates/slime-cli/tests/golden/{help.txt,commands/completions/output.txt,commands/cluster/*}`, `docs/contributing/{architecture,governance}.md`, `docs/spec/00-overview.md`, `docs/spec/generated/*`, `docs/book/offline-help.html`.
- **Exact commands & results (macOS ARM64, LLVM 23):**
```sh
cargo test --locked --offline -p slime-cluster
cargo test --locked --offline -p slime-cli --test w4d_cluster_e2e --test cli_command_goldens
cargo clippy --locked --offline --no-deps -p slime-cluster -p slime-cli --all-targets -- -D warnings
slime check packages/cluster --offline && slime test packages/cluster --offline --no-record && slime test packages/cluster/tests --offline --no-record --backend vm
python3 -B tools/spec_facts.py --check && python3 -B -m unittest tools/tests/test_spec_facts.py
python3 -B tools/q05/build_offline_help.py --check
```
  - `slime-cluster`: all suites passed (`m04_cluster` **6/6**, `m04_review_birch_adversarial` **4/4**, `m04_review_cedar_auth_adversarial` **3/3**, `w3e_*` all green).
  - `cli_command_goldens`: **2/2 PASS** (`28.14s`).
  - `w4d_cluster_e2e`: **3/3 PASS** (`0.24s`).
  - `clippy --no-deps -p slime-cluster -p slime-cli --all-targets -- -D warnings`: **0 warnings, 0 errors**.
  - `packages/cluster`: `check` **0 errors**, self-test **1/1**, `tests/` **3/3**.
  - `spec_facts.py --check` (`cli=52`), `test_spec_facts.py` **9/9**, `build_offline_help.py --check` (`172,682 B`, `20` sections).
- **Still open (honest):** external 4-machine physical GPU cluster (`OWNER-LIST.md`) and `slime cluster plan` arbitrary multi-machine heuristic sharding across GPUs (currently prefers GPU0 on pure pipelines and pins impure effects to CPU).
