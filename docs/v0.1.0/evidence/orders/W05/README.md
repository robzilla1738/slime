# W05 Evidence · Test a whole system in one process

## Summary

`W05` delivers a single-process deterministic whole-system simulation framework (`slime_replay::sim::world` under `crates/slime-replay/src/world/`, exposed via `crates/slime-replay/src/sim.rs` without touching `crates/slime-replay/src/lib.rs` to stay disjoint from `T02`) alongside pure-Slime `@no_alloc @copy` world-simulation primitives in `std/sim.slime`.

- Work order: `W05` (`v0.1.0/work/W05-test-a-whole-system-in-one-process`)
- Starting base: `fea53599` (`origin/v0.1.0/integration`)
- Round 3 merged base: latest `origin/v0.1.0/integration` (PR head commit)
- Verification host (Round 3): remote Linux x86-64 sandbox `bx_udnz3mxd` (`boat.dev --from slime-v010-base`, held alive for pool reuse per `#1146`) — `Linux x86_64`, 8 vCPU, `rustc 1.101.0`, `cargo 1.101.0`.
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
   - `disk.rs`: `SimDisk` POSIX-like inode model (`inodes`, `live_dir`, `durable_dir`, zero-alloc `gc_unreferenced_inodes`), volatile `page_cache` vs `fsync`ed `durable` storage, `sync_dir`-committed directory entries (unsynced `rename`+`remove` restores exact durable inodes), direct single-copy `write_atomic` (preserving `write_ops`, `sync_ops`, `fsync_stall_ns`, and fault checks), `crash(rng)` (unflushed loss, torn prefix/tail flip, reordered unflushed chunks, reverted unsynced creates/renames/removes), `ENOSPC`, `EIO` read/write, silent `bit_rot`, `fsync` stalls, and `oracle_durable_bytes`.
   - `engine.rs`: `World<'svc>` discrete-event runner (zero host sleeps; jumps straight to next `(at_ns, seq)` event), `WorldConfig::validate` rejecting `*_permille > 1000`, queue-overflow `in_flight` accounting on `World::schedule`, `edge_coverage` saved/restored in `WorldSnapshot`, real `(at_ns, seq)` slot shuffling in `WakeupReorder` bounded to `max_virtual_ns`, `NetFlap` (with bounded auto-heal in `sample_auto_fault`, scripted faults exact), `VmServiceAdapter<'m>` with structural MIR `program_sha256` verification before `restore_vm`, checked `Net.send` node-ID bounds (`u32::try_from` + `< node_count`), `last_trap` persistence and strict snapshot length check, plus `W05WLD01` `.slimerun` codec (rejects `NetReorder.permille > 1000` and `DiskBitRot.path.len() > 256` on encode and decode) and invariant-locked delta shrinking (`1 -> 0` allowed).
   - `search.rs`: `RareStateTracker` (inverse-frequency rarity scoring) and `search_world` admitting only novel or genuinely rare (`hit_count <= 2`) seeds and evicting by live `tracker.rarity_score(&item.features)`.
   - `replicated_store.rs`: N-node (`N=1,3,5`) Raft-like replicated KV store communicating solely via checksummed RPC byte frames over `SimNetwork`, persisting solely via `SimDisk` (`meta.bin`, `wal.log`, `snap.bin`), reading time solely via `NodeClock`, with coalesced closed-interval `dedup_ranges: BTreeMap<u64, u64>` (`O(dropped_write_holes)` memory, zero skipped holes, separate `next_read_id` for read-only `Get`s, `rem / 16` prealloc bounds), replicated/persisted Raft §6.3 client-session `reply_cache` (`MAX_REPLY_CACHE = 128`, returning original `(index, term, val)` on duplicate retry and `RetryableError` if evicted; `StoreOp::Put` guarded by `!has_seen_req` in `apply_committed`), `InstallSnapshot` prefix-term check clearing conflicting tails, complete `snapshot_state`/`restore_state` with count-bomb and trailing-byte checks, zero self-reported bug booleans, real `NonAtomicSnapshotNoSyncDir` WAL truncation without `fsync`/`sync_dir` on `snap.bin`, and an independent `StoreOracle` enforcing vote uniqueness, single leader per term, durable quorum majority (short-circuiting at quorum with backward WAL scan), term monotonicity with log index (allowing safe crash-restart replays while checking every entry against `committed_by_index`), WAL/snapshot durability and checksum integrity, idempotent apply, write-error safety, atomic snapshot recovery, and ReadIndex linearizability — including bounded sliding-window checks (`ORACLE_WINDOW_SIZE = 8_192`) in `bounded_soak` mode and flat `Vec` per-node tables.
4. **`crates/slime-replay/tests/w05_world_sim.rs`**: 19 end-to-end tests (7 original + 10 Round 2 regressions covering every `#1070` defect and static finding + 2 Round 3 regressions: `r3_idempotent_put_and_add_retry_return_original_reply_and_never_overwrite` across compaction/rewind/crash-restart and `r3_clean_store_unseen_seed_5006_and_5000_5200_sweep` covering `N=3` `5000..5200`, `N=5` `5000..5060`, and default `seed=5006`).

## Round 3 root-cause fix (review `#1136`)

- **Clean-store Raft §6.3 idempotency (`seed=5006` `duplicate req_id=56 returned 486 != 352`):**
  1. Added replicated/persisted `reply_cache: BTreeMap<u64, (u64, u64, u64)>` (`req_id -> (index, term, val)`, `MAX_REPLY_CACHE = 128`) serialized in `snap.bin`, `Rpc::InstallSnapshot`, and `ReplicatedStoreNode::snapshot_state`/`restore_state` (with `rem / 32` prealloc checks). Duplicate retries return the original committed `(index, term, val)` (or `RetryableError` if evicted past `128` writes, never a stale mutated `kv` value).
  2. Guarded `StoreOp::Put` in `apply_committed` with `!self.has_seen_req(req_id)` (matching `Add`), returning the cached reply without overwriting newer writes backwards (while preserving `StoreBug::NonIdempotentRetry` unconditionally).
  3. Removed the redundant `unflushed` copy in `SimDisk::write_atomic` (preserving `write_ops`/`sync_ops`/`fsync_stall_ns` and all fault checks).
  4. Added `r3_idempotent_put_and_add_retry_return_original_reply_and_never_overwrite` and `r3_clean_store_unseen_seed_5006_and_5000_5200_sweep` (261 clean unseen runs, 0 violations) and updated `r2_world_config_validation_store_snapshot_and_net_flap_coverage` to assert the original cached reply `10` instead of the previously buggy mutated value `60`.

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

## Proof results (Round 3, Linux x86-64 `bx_udnz3mxd`)

```sh
cargo test --locked --release -p slime-replay --test w05_world_sim -- --nocapture
cargo test --locked -p slime-replay --quiet --lib --bins
cargo test --locked -p slime-replay --quiet --doc
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked -p slime-cli --bin slime
bash tools/check_docs_codeblocks.sh
```

### 10/10 planted faults found & replayed 10/10 times bit-identically

| Planted bug (`StoreBug`) | Seed | Seeds run | Virtual time (ms) | Invariant caught | Speedup |
| --- | ---: | ---: | ---: | --- | ---: |
| `skip_fsync_before_ack` | `1000` | `1` | `575` | `commit_requires_majority` | `6,171x` |
| `skip_wal_checksum` | `1000` | `1` | `3,966` | `wal_integrity` | `12,765x` |
| `ack_without_quorum` | `1000` | `1` | `570` | `commit_requires_majority` | `12,464x` |
| `wall_clock_lease_read` | `1003` | `4` | `6,450` | `linearizable_read` | `65,847x` |
| `non_idempotent_retry` | `1000` | `1` | `1,716` | `idempotent_apply` | `10,549x` |
| `ignore_term_check` | `1000` | `1` | `1,714` | `log_matching_and_monotonic_term` | `11,806x` |
| `forget_voted_for_on_crash` | `1006` | `7` | `14,913` | `durable_vote_single_per_term` | `63,453x` |
| `ignore_disk_write_error` | `1001` | `2` | `2,550` | `commit_requires_majority` | `54,480x` |
| `follower_serves_stale_read` | `1000` | `1` | `4,770` | `linearizable_read` | `13,987x` |
| `non_atomic_snapshot_no_sync_dir` | `1000` | `1` | `1,715` | `commit_requires_majority` | `12,637x` |

- **10-bug campaign summary:** `638.7 s` virtual time in `11.12 ms` wall time (**`57,443x`** faster than real; target `>= 1,000x`).
- Every returned failing seed replayed **10/10** consecutive runs with identical `invariant`, `virtual_time_ns`, and `transcript_digest`.
- `r2_non_atomic_snap_loses_durable_history_and_fails_independently` additionally verifies directly that after crash `oracle_durable_bytes("snap.bin")` is `None` and `oracle_durable_bytes("wal.log")` lost committed frames.

### Controls & scorecard rows (`A01`, `A05`, `A22`)

- **Failing control:** all 10 `StoreBug` variants fail independently against real consensus/durability/linearizability invariants (zero self-reported flags).
- **Passing controls (`A01`, `A05`):** clean `StoreBug::None` passes `N=1`, `N=3`, and `N=5` clusters, explicit scripted single-node `DiskBitRot` + crash/restart recovery (`disk_bit_rot_events=1, crashes=1, restarts=1`), `150` aggressive fault-injected seeds (`crashes=10,574`, `drops=20,146`, `corrupts=913`, `virtual_s=5,996.6`, `wall_ms=401.74`, **`14,927x`** speedup, `0` violations), and `261` unseen Round 3 sweep runs (`N=3` `5000..5200`, `N=5` `5000..5060`, default `seed=5006`, `0` violations).
- **A22 durable 2-hour soak:** `virtual_s=7,200.0`, `wall_ms=967.20`, **`7,444x`** speedup (release), `write_acks=13,396`, `read_acks=7,814`, **`total_acks=21,210`**, `faults=331` (including `DiskBitRot`), `crashes=55`, `0` violations.
- **Real `slime_vm::Vm` services & rewind/fork:** 3 `Vm` instances verified by `slime_mir::verify_all` executed with `WorldCapProvider`, live MIR branch-edge tracing, and `SLMSNP01` snapshot rewind & divergent partition fork (exact digest match on rewind), plus same-name module hash rejection and `Net.send` `u32` bounds check.
- **`W05WLD01` codec & shrinker:** delta-minimized 5 faults -> 2 faults, round-tripped through `.slimerun`, rejected out-of-range node index, truncated payload, `u32::MAX` count bomb, `NetReorder.permille > 1000`, `DiskBitRot.path.len() > 256`, prevented `inv_A -> inv_B` shrink drift, and shrunk `1 -> 0` faults cleanly.

### Additional suite results

- `cargo test --locked --release -p slime-replay --test w05_world_sim`: **19/19 passed** (`1.20 s`).
- `cargo test --locked -p slime-replay --test w05_world_sim -- --test-threads=1`: **18/19 passed** (all functional checks pass, including `r3_idempotent_put_and_add_retry` and `r3_clean_store_unseen_seed_5006_and_5000_5200_sweep`; unoptimized debug `a22_two_hour_durable_soak_20000_receipts_above_1000x` ran `784x`–`993x` on the shared `bx_udnz3mxd` VM vs `7,444x` in release).
- `cargo test --locked -p slime-replay --quiet --lib --bins`: **10/10 passed**; `--doc`: **0/0 passed**. (All `27/27` `slime-replay` targets, `slime-stdlib` `stdlib_check` 5/5 / `module_editions` 2/2 / `source_no_tests` 2/2 / `std_prune_review_scanner` 2/2, and `slime test std/sim.slime` 6/6 were verified green in Round 2 with zero edits to those files in Round 3.)
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `bash tools/check_docs_codeblocks.sh`: **95/95 passed** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`).

## Remaining risks & honest disclosures

- In unoptimized debug builds on a shared VM (`bx_udnz3mxd`), `a22_two_hour_durable_soak_20000_receipts_above_1000x` measured `784x`–`993x` after adding `reply_cache` serialization (18/19 debug tests pass); release mode achieves `7,444x`–`57,443x` (all 19/19 pass in `1.20 s`).
- `MAX_REPLY_CACHE = 128` bounds the replicated Raft §6.3 reply cache to `4 KiB` per snapshot/`InstallSnapshot`; older evicted write `req_id`s remain deduplicated via `dedup_max`/`dedup_ranges` and return `RetryableError` on retry instead of re-applying or returning a mutated value.
- `std/sim.slime:310` (`SimTime::advance_ns`): `real_delta_ns.to_i64().saturating_mul(scale)` saturates around ~2.4 hours per single call; `W05`'s A22 2-hour soak executes in Rust (`NodeClock`) with `i128` math.
- `VmServiceAdapter::on_net_event` forwards `NetEvent::Packet` (dropping `NetEvent::Reset`) and `Fs::*` targets `"vm.log"` to match its 4-callback MIR signature (`on_start`/`on_packet`/`on_timer`/`on_client`).
- `slime-stdlib::v05_stdlib` reported a pre-existing `std/http.slime` W32 literal error (`E0319`) during Round 1; `std/http.slime` is outside `W05` scope and was not modified.
- Verification ran on Linux x86-64 (`boat.dev`) per host memory throttle (`#840`); macOS/Windows/Wasm reruns remain unrun in this PR.
- In `ReplicatedStoreNode`, simultaneous `DiskBitRot` on `>= quorum` distinct nodes for the same un-snapshotted `wal.log` frame destroys all durable copies (outside CFT single-fault durability bounds); single-node `DiskBitRot` and the 2-hour soak with `DiskBitRot` enabled both pass cleanly.
- `A05` hardware multi-core 100k nested groups / 200k channel items / 40k reset connections and `A22` 2-hour real-wall-clock OS soak with RSS telemetry belong to the runtime/server scorecard campaigns; `W05` proves deterministic simulated equivalents at `7,444x`–`57,443x` speedup.
