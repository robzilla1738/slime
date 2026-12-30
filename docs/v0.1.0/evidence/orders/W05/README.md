# W05 Evidence · Test a whole system in one process

## Summary

`W05` delivers a single-process deterministic whole-system simulation framework (`slime_replay::sim::world` under `crates/slime-replay/src/world/`, exposed via `crates/slime-replay/src/sim.rs` without touching `crates/slime-replay/src/lib.rs` to stay disjoint from `T02`) alongside pure-Slime `@no_alloc @copy` world-simulation primitives in `std/sim.slime`.

- Work order: `W05` (`v0.1.0/work/W05-test-a-whole-system-in-one-process`)
- Starting base: `fea53599` (`origin/v0.1.0/integration`)
- Round 2 merged base: latest `origin/v0.1.0/integration` (PR head commit)
- Verification host (Round 2): remote Linux x86-64 sandbox `bx_hh7ma322` (`boat.dev --from slime-v010-base`, deleted after verification) — `Linux x86_64`, 8 vCPU, `rustc 1.101.0`, `cargo 1.101.0`.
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
   - `clock.rs`: `NodeClock` with independent monotonic offset, `i128` wall offset (no wrap above `i64::MAX`, forward/backward NTP jumps), clamped drift rate (±50,000 ppm), GC/VM pause windows, and `speedup_ratio`.
   - `network.rs`: `SimNetwork` directed link mesh with bounded in-flight queue (`MAX_IN_FLIGHT_PACKETS = 65_536`), drop bursts, delay/jitter, reorder, duplication, single-bit payload corruption (propagated consistently to duplicates), asymmetric/symmetric partitions, flapping, connection resets (`NetEvent::Reset`), and atomic partial-stream fragmentation (no silent prefix truncation near cap; duplicates fragment identically).
   - `disk.rs`: `SimDisk` POSIX-like inode model (`inodes`, `live_dir`, `durable_dir`, zero-alloc `gc_unreferenced_inodes`), volatile `page_cache` vs `fsync`ed `durable` storage, `sync_dir`-committed directory entries (unsynced `rename`+`remove` restores exact durable inodes), `write_atomic`, `crash(rng)` (unflushed loss, torn prefix/tail flip, reordered unflushed chunks, reverted unsynced creates/renames/removes), `ENOSPC`, `EIO` read/write, silent `bit_rot`, `fsync` stalls, and `oracle_durable_bytes`.
   - `engine.rs`: `World<'svc>` discrete-event runner (zero host sleeps; jumps straight to next `(at_ns, seq)` event), `WorldConfig::validate` rejecting `*_permille > 1000`, queue-overflow `in_flight` accounting on `World::schedule`, `edge_coverage` saved/restored in `WorldSnapshot`, real `(at_ns, seq)` slot shuffling in `WakeupReorder` bounded to `max_virtual_ns`, `NetFlap` (with bounded auto-heal in `sample_auto_fault`, scripted faults exact), `VmServiceAdapter<'m>` with structural MIR `program_sha256` verification before `restore_vm`, checked `Net.send` node-ID bounds (`u32::try_from` + `< node_count`), `last_trap` persistence and strict snapshot length check, plus `W05WLD01` `.slimerun` codec (rejects `NetReorder.permille > 1000` and `DiskBitRot.path.len() > 256` on encode and decode) and invariant-locked delta shrinking (`1 -> 0` allowed).
   - `search.rs`: `RareStateTracker` (inverse-frequency rarity scoring) and `search_world` admitting only novel or genuinely rare (`hit_count <= 2`) seeds and evicting by live `tracker.rarity_score(&item.features)`.
   - `replicated_store.rs`: N-node (`N=1,3,5`) Raft-like replicated KV store communicating solely via checksummed RPC byte frames over `SimNetwork`, persisting solely via `SimDisk` (`meta.bin`, `wal.log`, `snap.bin`), reading time solely via `NodeClock`, with coalesced closed-interval `dedup_ranges: BTreeMap<u64, u64>` (`O(dropped_write_holes)` memory, zero skipped holes, separate `next_read_id` for read-only `Get`s, `rem / 16` prealloc bounds), `InstallSnapshot` prefix-term check clearing conflicting tails, complete `snapshot_state`/`restore_state` with count-bomb and trailing-byte checks, zero self-reported bug booleans, real `NonAtomicSnapshotNoSyncDir` WAL truncation without `fsync`/`sync_dir` on `snap.bin`, and an independent `StoreOracle` enforcing vote uniqueness, single leader per term, durable quorum majority (short-circuiting at quorum with backward WAL scan), term monotonicity with log index (allowing safe crash-restart replays while checking every entry against `committed_by_index`), WAL/snapshot durability and checksum integrity, idempotent apply, write-error safety, atomic snapshot recovery, and ReadIndex linearizability — including bounded sliding-window checks (`ORACLE_WINDOW_SIZE = 8_192`) in `bounded_soak` mode and flat `Vec` per-node tables.
4. **`crates/slime-replay/tests/w05_world_sim.rs`**: 17 end-to-end tests (7 original + 10 Round 2 regressions covering every `#1070` defect and static finding: `NonAtomicSnapshotNoSyncDir` real durable loss, `bounded_soak` idempotency + log divergence, `mark_seen_req` hole safety across 520 ops, inode `rename`+`remove` crash recovery, `WakeupReorder` distinct timestamps, corrupted+dup+atomic network fragmentation, queue-overflow `in_flight` + `edge_coverage` rewind + large `mono_offset_ns`, `VmServiceAdapter` same-name module hash + trailing bytes + `Net.send` `u32` overflow, `W05WLD01` bounds + invariant lock + `1 -> 0` shrink + corpus flooding, and `WorldConfig::validate` + store snapshot count-bomb/compacted-dedup-rewind + `InstallSnapshot` term mismatch + `NetFlap` auto-fault sampling).

## Round 2 root-cause fixes (review `#1070`)

All 11 `#1070` defects and 5 static findings were fixed at root cause (plus 3 additional defects caught during Round 2 verification):

1. Removed all self-reported bug booleans (`loaded_corrupt_wal`, `loaded_corrupt_snap`, `bad_disk_write_acked`, `double_applied_req`, `snapshot_lost_commit`, `compact_in_progress_applied`) from `ReplicatedStoreNode`; `NonAtomicSnapshotNoSyncDir` now truncates and `fsync`s `wal.log` while leaving `snap.bin` unsynced, genuinely losing committed history, and `StoreOracle` checks raw durable bytes + `commit_index > last_index` independently.
2. `bounded_soak_oracle = true` now uses bounded `8,192`-entry sliding windows (`committed_by_index`, `acked_writes`/`acked_order`, `pending_write_keys`, FIFO `ref_seen_order`) with real write keys instead of skipping safety checks.
3. Replaced `dedup_tail` hole-skipping cap (and `BTreeSet<u64>` growth past `InstallSnapshot`'s `1024`-entry wire limit) with coalesced closed intervals `dedup_ranges: BTreeMap<u64, u64>` plus separate `next_read_id` for `Get`s, preserving every unapplied hole in `O(dropped_write_holes)` space.
4. Rewrote `SimDisk` with explicit POSIX inodes and separate `live_dir` / `durable_dir` maps (zero-alloc `gc_unreferenced_inodes`).
5. `WakeupReorder` now shuffles `(at_ns, seq)` slots across popped events bounded by `max_virtual_ns`.
6. `SimNetwork::send` computes fragment slots atomically up front (no silent prefix truncation near `MAX_IN_FLIGHT_PACKETS`) and routes originals and duplicates through one `push_copy` closure preserving `corrupted` and fragmentation.
7. `World::schedule` returns `bool` and calls `network.note_delivered()` + increments `packets_dropped` on `MAX_EVENTS` overflow; `WorldSnapshot` saves and restores `edge_coverage`.
8. `NodeClock` computes and stores `wall_offset_ns` in `i128` so `mono_offset_ns > i64::MAX` never wraps.
9. `VmServiceAdapter` hashes structural MIR (`format!("{module:?}")`), enforces `snap.header.program_sha256 == self.program_sha256` before `restore_vm`, persists/restores `last_trap`, rejects trailing bytes, and validates `Net.send` targets via `u32::try_from` + `< node_count`.
10. `W05WLD01` rejects `NetReorder.permille > 1000` and `DiskBitRot.path.len() > 256` on encode and decode; `shrink_world_faults_to_slimerun` locks exact initial invariant and allows `1 -> 0` shrinking (`push_payload_scrubbed` is infallible, returning `u64`).
11. `search_world` admits only novel or rare (`hit_count <= 2`) entries and sorts by live `tracker.rarity_score(&item.features)` on eviction.
12. Static cleanups: `InstallSnapshot` clears conflicting tail entries on `base_term` mismatch; `ReplicatedStoreNode::snapshot_state`/`restore_state` serialize all fields with count-bomb (`check_count` after reading `u32`) and trailing-byte checks; removed dead duplicate `IgnoreTermCheck` branch; added `NetFlap` (with bounded auto-heal) to `sample_auto_fault` and `*_permille > 1000` validation to `WorldConfig::validate`.
13. Additional bugs caught by Round 2 tests: `StoreOracle::last_applied_by_node` now tracks `(index, term)` (allowing crash-restart WAL replays while catching real term regressions with increasing index) and uses flat per-node `Vec`s; `StoreOracle::check_world` checks `snap.bin` durability on `just_restarted || base_index_changed` so mid-run `DiskBitRot` before restart does not false-positive on clean nodes; `check_disk_durable_req` scans `wal.log` backward, compares `req_id` before FNV-1a CRC, and `StoreOracle::on_ack` short-circuits at quorum.

## Real bugs caught in our own replicated store during Round 1 development

1. Follower `on_start` set `term = 1` in memory without calling `persist_meta`, causing `term regressed 1 -> 0` on crash/restart (`seed=103`).
2. `recover_from_disk` ignored `DiskError::IoError` on `meta.bin`/`snap.bin`/`wal.log`, booting with `term = 0` under `DiskEioRead` (`seed=202605`); fixed with `recovery_blocked` + retry timer.
3. `step_down`/`start_election`/`RequestVote` ignored `persist_meta` failure and used non-atomic `write_truncate("meta.bin")`; fixed with atomic `meta.bin` writes and rollback on failure.
4. `ReadIndex` returned local `kv` without committing a new-term no-op barrier or checking `last_applied >= commit_index && term_at(commit_index) == Some(self.term)` (`N=5` `seed=105`); fixed per Raft §8.
5. `AppendEntries` capped `commit_index` at `self.last_index()` and replied `match_index: self.last_index()` instead of `last_new_index` (Raft Figure 2 Rule 5), and truncated `wal.log` non-atomically before rewriting (`N=5` `seed=105`, `seed=1000`); plus `needs_snapshot_repair` stops a node with corrupted local `wal.log`/`snap.bin` from voting with a truncated log until repaired by `InstallSnapshot`.

## Proof results (Round 2, Linux x86-64 `bx_hh7ma322`)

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
| `skip_fsync_before_ack` | `1000` | `1` | `575` | `commit_requires_majority` | `5,625x` |
| `skip_wal_checksum` | `1000` | `1` | `3,966` | `wal_integrity` | `11,622x` |
| `ack_without_quorum` | `1000` | `1` | `570` | `commit_requires_majority` | `11,238x` |
| `wall_clock_lease_read` | `1003` | `4` | `6,450` | `linearizable_read` | `56,575x` |
| `non_idempotent_retry` | `1000` | `1` | `1,716` | `idempotent_apply` | `9,008x` |
| `ignore_term_check` | `1000` | `1` | `1,714` | `log_matching_and_monotonic_term` | `15,456x` |
| `forget_voted_for_on_crash` | `1006` | `7` | `14,913` | `durable_vote_single_per_term` | `54,405x` |
| `ignore_disk_write_error` | `1001` | `2` | `2,550` | `commit_requires_majority` | `51,105x` |
| `follower_serves_stale_read` | `1000` | `1` | `4,770` | `linearizable_read` | `14,103x` |
| `non_atomic_snapshot_no_sync_dir` | `1000` | `1` | `1,715` | `commit_requires_majority` | `11,217x` |

- **10-bug campaign summary:** `638.7 s` virtual time in `12.69 ms` wall time (**`50,318x`** faster than real; target `>= 1,000x`).
- Every returned failing seed replayed **10/10** consecutive runs with identical `invariant`, `virtual_time_ns`, and `transcript_digest`.
- `r2_non_atomic_snap_loses_durable_history_and_fails_independently` additionally verifies directly that after crash `oracle_durable_bytes("snap.bin")` is `None` and `oracle_durable_bytes("wal.log")` lost committed frames.

### Controls & scorecard rows (`A01`, `A05`, `A22`)

- **Failing control:** all 10 `StoreBug` variants fail independently against real consensus/durability/linearizability invariants (zero self-reported flags).
- **Passing controls (`A01`, `A05`):** clean `StoreBug::None` passes `N=1`, `N=3`, and `N=5` clusters, explicit scripted single-node `DiskBitRot` + crash/restart recovery (`disk_bit_rot_events=1, crashes=1, restarts=1`), and `150` aggressive fault-injected seeds (`crashes=10,574`, `drops=20,146`, `corrupts=913`, `virtual_s=5,996.6`, `wall_ms=240.86`, **`24,897x`** speedup, `0` violations).
- **A22 durable 2-hour soak:** `virtual_s=7,200.0`, `wall_ms=565.39`, **`12,734x`** speedup, `write_acks=13,396`, `read_acks=7,814`, **`total_acks=21,210`**, `faults=331` (including `DiskBitRot`), `crashes=55`, `0` violations (also passes `>= 1,000x` in unoptimized debug: `17/17` in `6.63 s`).
- **Real `slime_vm::Vm` services & rewind/fork:** 3 `Vm` instances verified by `slime_mir::verify_all` executed with `WorldCapProvider`, live MIR branch-edge tracing, and `SLMSNP01` snapshot rewind & divergent partition fork (exact digest match on rewind), plus same-name module hash rejection and `Net.send` `u32` bounds check.
- **`W05WLD01` codec & shrinker:** delta-minimized 5 faults -> 2 faults, round-tripped through `.slimerun`, rejected out-of-range node index, truncated payload, `u32::MAX` count bomb, `NetReorder.permille > 1000`, `DiskBitRot.path.len() > 256`, prevented `inv_A -> inv_B` shrink drift, and shrunk `1 -> 0` faults cleanly.

### Additional suite results

- `cargo test --locked --release -p slime-replay --test w05_world_sim`: **17/17 passed** (`0.57 s`).
- `cargo test --locked -p slime-replay --test w05_world_sim`: **17/17 passed** (`6.63 s`).
- `cargo test --locked -p slime-replay --quiet`: **27/27 test targets passed** (doc-tests `0`; verified prior to removing unused `BTreeSet` import and unneeded `return;`, followed by final clean `w05_world_sim` release+debug runs).
- `cargo test --locked -p slime-stdlib --test stdlib_check --test module_editions --test source_no_tests --test std_prune_review_scanner`: **`stdlib_check` 5/5, `module_editions` 2/2, `source_no_tests` 2/2, `std_prune_review_scanner` 2/2 passed**.
- `slime test std/sim.slime`: **6/6 passed** (`107.84 ms`).
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **95/95 passed** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).

## Remaining risks & honest disclosures

- `std/sim.slime:310` (`SimTime::advance_ns`): `real_delta_ns.to_i64().saturating_mul(scale)` saturates around ~2.4 hours per single call; `W05`'s A22 2-hour soak executes in Rust (`NodeClock`) with `i128` math.
- `VmServiceAdapter::on_net_event` forwards `NetEvent::Packet` (dropping `NetEvent::Reset`) and `Fs::*` targets `"vm.log"` to match its 4-callback MIR signature (`on_start`/`on_packet`/`on_timer`/`on_client`).
- `slime-stdlib::v05_stdlib` reported a pre-existing `std/http.slime` W32 literal error (`E0319`) during Round 1; `std/http.slime` is outside `W05` scope and was not modified.
- Verification ran on Linux x86-64 (`boat.dev`) per host memory throttle (`#840`); macOS/Windows/Wasm reruns remain unrun in this PR.
- In `ReplicatedStoreNode`, simultaneous `DiskBitRot` on `>= quorum` distinct nodes for the same un-snapshotted `wal.log` frame destroys all durable copies (outside CFT single-fault durability bounds); single-node `DiskBitRot` and the 2-hour soak with `DiskBitRot` enabled both pass cleanly.
- `A05` hardware multi-core 100k nested groups / 200k channel items / 40k reset connections and `A22` 2-hour real-wall-clock OS soak with RSS telemetry belong to the runtime/server scorecard campaigns; `W05` proves deterministic simulated equivalents at `12,734x`–`50,318x` speedup.
