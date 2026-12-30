# W05 Evidence · Test a whole system in one process

## Summary

`W05` delivers a single-process deterministic whole-system simulation framework (`slime_replay::sim::world` under `crates/slime-replay/src/world/`, exposed via `crates/slime-replay/src/sim.rs` without touching `crates/slime-replay/src/lib.rs` to stay disjoint from `T02`) alongside pure-Slime `@no_alloc @copy` world-simulation primitives in `std/sim.slime`.

- Work order: `W05` (`v0.1.0/work/W05-test-a-whole-system-in-one-process`)
- Starting base: `fea53599` (`origin/v0.1.0/integration`)
- Merged base before submit: see PR head commit (`origin/v0.1.0/integration`)
- Verification host: remote Linux x86-64 sandbox `bx_2mdf8mcs` (`boat.dev --from slime-v010-base`, deleted after verification) — `Linux 7.0.0-44-generic x86_64`, 8 vCPU, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `cargo 1.101.0 (6b5fa4792 2026-12-16)`.
- Local macOS builds skipped per swarm memory throttle (`#840`).
- Zero edits to `tools/ci_perf_baseline.json`, `Cargo.toml`, `Cargo.lock`, `runtime/`, or `crates/slime-replay/src/lib.rs`; zero `SLIME_PERF_OVERRIDE`; zero `unsafe` (`#![forbid(unsafe_code)]` inherited from `slime-replay`).

## Changes delivered

All writes strictly match the claimed disjoint set:

1. **`std/sim.slime`**:
   - Preserves existing `SimClock`, `SimSeed`, `TickQueue16`, `FaultSchedule16`, `FaultKind`, and `ReplayDigest` unchanged.
   - Adds `@no_alloc @copy` `SimTime` (monotonic + wall clock, clamped drift ppm, forward/backward wall jumps, pause window), `WorldFaultKind`, `WorldFaultEvent`, `WorldFaultSchedule16`, `sim_fnv1a_step`, `SimNetHeader` and `SimWalFrameHeader` (masked 32-bit FNV-1a checksums verified against Slime's checked integer casts), `WorldMetrics`, and 3 new inline unit tests (`6/6` total).
2. **`crates/slime-replay/src/sim.rs`**:
   - Adds `#[path = "world/mod.rs"] pub mod world;` (zero changes to existing `T17` APIs).
3. **`crates/slime-replay/src/world/`**:
   - `mod.rs`: `NodeId`, `WorldDigest` (FNV-1a 64-bit transcript digest), `fnv1a_u32`, `WorldError`, and public re-exports.
   - `clock.rs`: `NodeClock` with independent monotonic offset, wall offset (forward/backward NTP jumps), clamped drift rate (±50,000 ppm), GC/VM pause windows, and `speedup_ratio`.
   - `network.rs`: `SimNetwork` directed link mesh with bounded in-flight queue (`MAX_IN_FLIGHT_PACKETS = 65_536`), drop bursts, delay/jitter, reorder, duplication, single-bit payload corruption, asymmetric/symmetric partitions, flapping, connection resets (`NetEvent::Reset`), and partial stream fragmentation.
   - `disk.rs`: `SimDisk` modeling volatile `page_cache` vs `fsync`ed `durable` storage, `durable_dir` (`sync_dir` tracking for creates/renames/removes), `write_atomic`, `crash(rng)` (unflushed loss, torn prefix/tail flip, reordered unflushed chunks, reverted unsynced creates/renames), `ENOSPC`, `EIO` read/write, silent `bit_rot`, `fsync` stalls, and `oracle_durable_bytes` bypassing cache for independent durability verification.
   - `engine.rs`: `World<'svc>` discrete-event runner (zero host sleeps; jumps straight to next `(at_ns, seq)` event), swarm-testing fault-subset selection per seed, bounded auto-heal for transient outages in `sample_auto_fault` (scripted faults remain exact), `WorldSnapshot` rewind/fork, `VmServiceAdapter<'m>` hosting real `slime_vm::Vm` services via `WorldCapProvider` (`Clock`/`Random`/`Net`/`Fs`/`Timer`/`Client`) with live `BranchEdge` tracing and `SLMSNP01` `snapshot_vm`/`restore_vm`, plus `W05WLD01` `.slimerun` codec and delta-shrinking (`shrink_world_faults_to_slimerun`, `decode_world_faults_from_slimerun`).
   - `search.rs`: `RareStateTracker` (inverse-frequency rarity scoring) and `search_world` combining fresh swarm exploration with prioritized corpus-derived reproducible `u64` seeds.
   - `replicated_store.rs`: N-node (`N=1,3,5`) Raft-like replicated KV store communicating solely via checksummed RPC byte frames over `SimNetwork`, persisting solely via `SimDisk` (`meta.bin`, `wal.log`, `snap.bin`), reading time solely via `NodeClock`, with 10 toggleable protocol/storage bugs (`StoreBug`) injected inside the service itself (zero fault-oracle cheating inside `World`), and an independent `StoreOracle` enforcing vote uniqueness, single leader per term, durable quorum majority (inspecting raw durable disk bytes), term monotonicity, log matching, WAL/snapshot checksum integrity, idempotent apply, write-error safety, atomic snapshot recovery, and ReadIndex linearizability.
4. **`crates/slime-replay/tests/w05_world_sim.rs`**: 7 end-to-end release tests covering disk/network/clock faults, clean `N=1,3,5` + single-node `DiskBitRot` repair + 150-seed multi-fault sweep, all 10 planted bugs discovered by `search_world` and replayed 10/10 times bit-identically, 3 real `slime_vm::Vm` services with MIR branch-edge tracing and `SLMSNP01` rewind/fork, `W05WLD01` codec/shrinking/tamper rejection, and a 7,200 s A22 durable soak with 24,038 acknowledged receipts.

## Real bugs caught in our own replicated store during development

Before the clean store passed 150/150 seeds and the 2-hour soak, `World` immediately caught and drove fixes for 5 genuine Raft/storage bugs inside `ReplicatedStoreNode`:

1. Follower `on_start` set `term = 1` in memory without calling `persist_meta`, causing `term regressed 1 -> 0` on crash/restart (`seed=103`).
2. `recover_from_disk` ignored `DiskError::IoError` on `meta.bin`/`snap.bin`/`wal.log`, booting with `term = 0` under `DiskEioRead` (`seed=202605`); fixed with `recovery_blocked` + retry timer.
3. `step_down`/`start_election`/`RequestVote` ignored `persist_meta` failure and used non-atomic `write_truncate("meta.bin")`; fixed with atomic `meta.bin` writes and rollback on failure.
4. `ReadIndex` returned local `kv` without committing a new-term no-op barrier or checking `last_applied >= commit_index && term_at(commit_index) == Some(self.term)` (`N=5` `seed=105`); fixed per Raft §8.
5. `AppendEntries` capped `commit_index` at `self.last_index()` and replied `match_index: self.last_index()` instead of `last_new_index` (Raft Figure 2 Rule 5), and truncated `wal.log` non-atomically before rewriting (`N=5` `seed=105`, `seed=1000`); plus `needs_snapshot_repair` stops a node with corrupted local `wal.log`/`snap.bin` from voting with a truncated log until repaired by `InstallSnapshot`.

## Proof results (exact Linux x86-64 release build)

```sh
cargo test --locked --release -p slime-replay --test w05_world_sim -- --nocapture
cargo test --locked -p slime-replay --quiet
cargo test --locked -p slime-stdlib --test stdlib_check --test module_editions --test source_no_tests --test std_prune_review_scanner
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked -p slime-cli --bin slime
./target/debug/slime test std/sim.slime
bash tools/check_docs_codeblocks.sh
```

### 10/10 planted faults found & replayed 10/10 times bit-identically

| Planted bug (`StoreBug`) | Seed | Seeds run | Virtual time (ms) | Invariant caught | Speedup |
| --- | ---: | ---: | ---: | --- | ---: |
| `skip_fsync_before_ack` | `1000` | `1` | `575` | `commit_requires_majority` | `8,591x` |
| `skip_wal_checksum` | `1000` | `1` | `4,460` | `wal_integrity` | `36,916x` |
| `ack_without_quorum` | `1000` | `1` | `570` | `commit_requires_majority` | `36,053x` |
| `wall_clock_lease_read` | `1003` | `4` | `6,450` | `linearizable_read` | `103,488x` |
| `non_idempotent_retry` | `1001` | `2` | `336` | `idempotent_apply` | `163,417x` |
| `ignore_term_check` | `1000` | `1` | `2,605` | `log_matching_and_monotonic_term` | `29,425x` |
| `forget_voted_for_on_crash` | `1005` | `6` | `1,946` | `durable_vote_single_per_term` | `95,415x` |
| `ignore_disk_write_error` | `1000` | `1` | `2,070` | `commit_requires_majority` | `33,153x` |
| `follower_serves_stale_read` | `1000` | `1` | `1,170` | `linearizable_read` | `38,810x` |
| `non_atomic_snapshot_no_sync_dir` | `1000` | `1` | `2,584` | `atomic_snapshot_recovery` | `38,697x` |

- **10-bug campaign summary:** `562.6 s` virtual time in `5.79 ms` wall time (**`97,246x`** faster than real; target `>= 1,000x`).
- Every returned failing seed replayed **10/10** consecutive runs with identical `invariant`, `virtual_time_ns`, and `transcript_digest`.

### Controls & scorecard rows (`A01`, `A05`, `A22`)

- **Failing control:** all 10 `StoreBug` variants fail deterministically with their exact expected safety/durability/linearizability invariant.
- **Passing controls (`A01`, `A05`):** clean `StoreBug::None` passes `N=1`, `N=3`, and `N=5` clusters, explicit scripted single-node `DiskBitRot` + crash/restart recovery (`disk_bit_rot_events=1, crashes=1, restarts=1`), and `150` aggressive fault-injected seeds (`crashes=10,625`, `drops=18,832`, `corrupts=1,012`, `virtual_s=5,996.4`, `wall_ms=131.08`, **`45,747x`** speedup, `0` violations).
- **A22 durable 2-hour soak:** `virtual_s=7,200.0`, `wall_ms=304.82`, **`23,620x`** speedup, `write_acks=16,829`, `read_acks=7,209`, **`total_acks=24,038`**, `faults=335` (including `DiskBitRot`), `crashes=56`, `0` violations.
- **Real `slime_vm::Vm` services & rewind/fork:** 3 `Vm` instances verified by `slime_mir::verify_all` executed with `WorldCapProvider`, live MIR branch-edge tracing, and `SLMSNP01` snapshot rewind & divergent partition fork (exact digest match on rewind).
- **`W05WLD01` codec & shrinker:** delta-minimized 5 faults -> 2 faults, round-tripped through `.slimerun`, rejected out-of-range node index, truncated payload, and `u32::MAX` count bomb cleanly.

### Additional suite results

- `cargo test --locked -p slime-replay --quiet`: **27/27 test targets passed** (including all existing `T17`, `T03`, `W04`, and `W05` suites).
- `cargo test --locked -p slime-stdlib --test stdlib_check`: **5/5 passed** (caught and fixed missing `& 0xffffffffu64` mask before `.to_u32()` in `std/sim.slime` checksum helpers).
- `slime test std/sim.slime`: **6/6 passed** (`39.88 ms`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **95/95 passed** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).

## Remaining risks & honest disclosures

- `slime-stdlib::v05_stdlib` reported a pre-existing `std/http.slime` W32 literal error (`E0319`); `std/http.slime` is outside `W05` scope and was not modified.
- Verification ran on Linux x86-64 (`boat.dev`) per host memory throttle (`#840`); macOS/Windows/Wasm reruns remain unrun in this PR.
- In `ReplicatedStoreNode`, simultaneous `DiskBitRot` on `>= quorum` distinct nodes for the same un-snapshotted `wal.log` frame destroys all durable copies (outside CFT single-fault durability bounds); single-node `DiskBitRot` and the 2-hour soak with `DiskBitRot` enabled both pass cleanly.
- `A05` hardware multi-core 100k nested groups / 200k channel items / 40k reset connections and `A22` 2-hour real-wall-clock OS soak with RSS telemetry belong to the runtime/server scorecard campaigns; `W05` proves deterministic simulated equivalents at `23,620x`–`97,246x` speedup.
