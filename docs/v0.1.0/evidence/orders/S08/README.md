# S08 Evidence · Make a second machine a normal target

## Summary

`S08` delivers ordinary typed distributed RPC packages in both Slime (`packages/rpc/`) and safe Rust (`crates/slime-net/src/rpc/`, preserving the existing `SRPC` v1 API verbatim), splitting the `order_service` workflow across three independent OS processes (`client`, `service`, `worker`) over loopback TCP and cross-checking the same split topology inside `W05`'s deterministic `World` simulator.

- Work order: `S08` (`v0.1.0/work/S08-make-a-second-machine-a-normal-target`)
- Integration base verified: `1ee6f82c` (`origin/v0.1.0/integration`)
- Verification host: remote Linux x86-64 sandbox `bx_udnz3mxd` (`boat.dev`, held alive for pool reuse per `#1146`) — `Linux x86_64`, 8 vCPU, `rustc 1.101.0`, `14 GiB` available RAM.
- Local macOS builds skipped per swarm memory throttle (`#840`).
- Zero edits to `Cargo.toml`, `Cargo.lock`, `tools/ci_perf_baseline.json`, `runtime/`, `slime-cli/`, `slime-mir/`, `slime-llvm/`, `slime-cranelift/`, `slime-vm/`, `crates/slime-net/src/lib.rs`, or `crates/slime-replay/src/lib.rs`.
- Zero `unsafe` (`#![forbid(unsafe_code)]` in `slime-net`), zero `.unwrap()` in shipped code or S08 tests, zero `SLIME_PERF_OVERRIDE`.

## Explicit Guarantees & Non-Goals

- **No transparent remote memory:** payloads and ownership move explicitly by value across node boundaries.
- **No universal exactly-once delivery:** at-most-one stored effect per idempotency key is guaranteed **only within the declared retention window** (`retention_window_ms`, `max_entries`) of the receiver's durable `IdempotencyStore`. Keys that expire or predate the compaction cutoff return `RpcV2Error::IdempotencyWindowExpired` rather than silently re-executing.
- **Safe retries only:** `IdempotencyClass::NonIdempotent` calls and keyless `IdempotentWrite` calls are never retried automatically once bytes may have left the client (`LinkStage::InFlightOrAfterCommit` -> `RpcV2Error::NonIdempotentRetryRefused`).

## Crash Semantics Specification

`IdempotencyStore` persists committed replies to a checksummed append-only WAL (`dedup.wal`, magic `SDWL`, FNV-1a 32-bit CRC) and compacts atomically to `dedup.snap` (`SIDX0001`, temp write + `sync_all` + `rename` + directory `sync_all`):

1. **Crash before `sync_all` completes:** durable WAL contains no record of the key; retry after restart executes fresh and commits at most once.
2. **Crash after `sync_all` completes and before TCP reply arrives:** durable WAL contains the key, canonical payload SHA-256, timestamp, and exact encoded response; retry after restart returns `DedupLookup::Replay` (`replayed = true`) with zero duplicate stored effect.
3. **Torn tail write during crash:** `recover_dedup_wal` stops at the first truncated/bad-CRC frame, truncates only the uncommitted tail, `sync_all`s, and keeps every prior durable commit intact.
4. **Concurrent duplicate in-flight calls:** `pending: BTreeSet<String>` + `Condvar` serialize duplicate arrivals for the same key so the handler executes once and waiting retries receive the committed reply.
5. **Retention window expiry / compaction:** expired keys return `DedupLookup::Expired`; keys issued before `compacted_cutoff_ms` also return `DedupLookup::Expired`.

## Changes Delivered

All writes stay strictly inside the claimed disjoint paths:

1. **`packages/rpc/`** (`slime.toml`, `src/lib.slime`):
   - Ordinary Slime package (`edition = "2026"`, `@no_alloc`, `@copy`, `@linear`).
   - `SRP2` 48-byte versioned header codec + FNV-1a checksum (`encode_header` / `decode_header`).
   - Schema major/minor compatibility + mandatory vs optional feature flags (`check_schema_compat`).
   - `TraceContext` child-span propagation, `DeadlineBudget::derive_child` (never extends parent deadline).
   - `IdempotencyClass`, `LinkFailureKind`, `RetryPolicy`, and `decide_retry` (refuses post-send `NonIdempotent` and keyless write retries; bounds attempts and backoff by remaining deadline).
   - `@linear OwnershipToken` explicit single-owner transfer with monotonic `epoch` fencing and lease checks.
   - `DedupRing16` bounded retention window (`Fresh` / `Replay` / `Conflict` / `Expired`) and `StreamState` monotonic sequencing.
2. **`crates/slime-net/src/rpc/`** (moved `rpc.rs` -> `mod.rs` with 100% preserved `SRPC` v1 API + 4 new modules):
   - `protocol.rs`: `SRP2` wire framing (`MAX_FRAME_BYTES = 4 MiB`, FNV-1a CRC, strict trailing-byte rejection), `SchemaVersion`, `VersionedMessage` TLV preserving unknown optional fields verbatim, `TraceContext`, `Deadline`, `CancellationToken`, `IdempotencyClass`, `LinkStage`, `OwnershipTransfer` + checksummed `OwnershipLedger`, `RpcV2Error`, `RpcV2Request`, `RpcV2Response`, `StreamFrame`, `read_raw_frame`.
   - `transport.rs`: durable `IdempotencyStore`, `RpcV2Server` (schema/feature/deadline/cancel/dedup/ownership/concurrency cap + `HandlerDecisionMeta` capture), `TcpRpcServer` (per-call worker threads so `Cancel` cancels active streams/calls promptly), `RetryPolicy`, `ProviderEndpoint::{Local, Remote}`, `RpcV2Client` (unary + streaming `call_stream` / `call_stream_with`).
   - `recording.rs`: `SLMDRP01` unified cross-machine recording, PID- and node-mixed `span_id` allocation (collision-free across restarts), `NodeTraceLog` atomic persistence, `UnifiedRecording::merge` (Kahn causal topological sort across `parent_span_id` and `(node_id, causal_seq)`), JSON summary export, and fail-closed `verify_and_replay_offline` (`ExactMatch` / `Diverged` / `Inconclusive`).
   - `fault_proxy.rs`: deterministic loopback TCP `FaultProxy` implementing W05's network fault classes (`Delay`, `Drop`, `Duplicate`, `ReorderNextPair` preserving per-connection upstream sockets, `Corrupt`, `Reset`, `flap_every_n`, `set_partition`, and `ResponseInterceptor` for post-commit reply drop + `SIGKILL`).
3. **`crates/slime-net/tests/s08_distributed_rpc.rs`** (6 tests):
   - `one_line_provider_relocation_and_unified_replay`: identical `order_service` workflow run against `ProviderEndpoint::Local(w1)` and `ProviderEndpoint::Remote(tcp.local_addr())` (`("1,1,4,3", 1750, 2)`), both replaying `ExactMatch` offline.
   - `three_process_tcp_fault_storm_w05_classes_and_unified_replay`: spawns 3 distinct OS PIDs (`client`, `service`, `worker`), injects delay, duplicate, corrupt, request+response drop, reset, reorder across live TCP sockets, and flap/partition outage; asserts every fault counter fired, `409`-equivalent `IdempotencyConflict`, `422` checked `i64` overflow, bounded recovery, exact final totals (`4` orders, `500` cents), `"distinct_pids":3` in `SLMDRP01`, binary round-trip, and `ExactMatch` offline replay.
   - `three_process_sigkill_before_and_after_commit_torn_wal_and_window_expiry`: real OS `SIGKILL` before commit, real OS `SIGKILL` right after `sync_all` commit with `UnaryResponse` intercepted & dropped by `FaultProxy`, torn partial bytes appended to `dedup.wal`, restart proving `replayed = true` with `apply_count = 0` and exact `300` cents, and post-`300ms` retention expiry returning `IdempotencyWindowExpired`.
   - `schema_evolution_streaming_cancel_deadlines_and_non_idempotent_refusal`: v2.5 forward compat + unknown optional feature accepted, major mismatch `3.0` vs `2.0` rejected, unknown required feature rejected, ordered streaming `0..5`, mid-stream `Cancel` propagation stopping in `< 10` items / `< 1 s`, expired deadline rejected, and `NonIdempotent` RPC refused retry (`attempts == 1`, `resets == 1`).
   - `ownership_transfer_double_spend_prevention_and_recording_tamper_checks`: genesis mint recorded in trace, valid `epoch 1 -> 2` transfer accepted, stale/double-spend transfer rejected (`OwnershipFenced`), plus tamper matrix (incomplete coverage, missing client log -> orphan span, mismatched `trace_id`, tampered decision digest -> `Diverged`, bad CRC, truncation, trailing bytes).
4. **`crates/slime-replay/tests/s08_w05_split_order.rs`** (1 test):
   - Runs a 3-node split `order_service` (`ClientNode -> ServiceNode -> WorkerNode`) directly inside `W05`'s `World` (`SimNetwork`, `SimDisk`, `NodeClock`) with `NetDelay`, `NetDuplicateBurst`, `NetReorder`, `NetDropBurst`, `NetFlap`, `WakeupReorder`, `NodeCrash`, and `NodeRestart`; verifies bit-identical replay from seed `20_260_808`, `packets_duplicated >= 2`, `crashes == 1`, `acked == 4`, exact 3 durable orders (`2000` or `2499` cents under first-writer-wins reordering — observed `2499`, never double-applied), and `W05WLD01` `.slimerun` round-trip.

## One-Line Provider Relocation

Moving a provider from in-process to another machine changes one line at the call site:

```rust
let worker = ProviderEndpoint::Local(worker_server);
// Move to another machine:
let worker = ProviderEndpoint::Remote(worker_addr);
```

## Verification Commands & Observed Results (Linux x86-64 `bx_udnz3mxd`)

```sh
./target/debug/slime test packages/rpc/src/lib.slime
cargo check --locked --offline -p slime-net --no-default-features
cargo test --locked --offline -p slime-net
cargo test --locked --offline -p slime-replay --test s08_w05_split_order -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

| Check | Result |
| --- | --- |
| `packages/rpc/src/lib.slime` | **3/3 passed** (`295.79 ms`) |
| `slime-net` `--no-default-features` | **OK** (`0.73 s`, zero warnings) |
| `slime-net` full suite (10 test binaries + doc-tests) | **46/46 passed, 1 ignored (`1B` fuzz)** (`s08_distributed_rpc` **7/7** in `0.86 s`–`0.97 s`) |
| `SIGKILL` + `fault_storm` 5× stress loops | **10/10 passed** (`SIGKILL_AND_STORM_5X_OK`) |
| `slime-replay::s08_w05_split_order` | **1/1 passed** |
| Workspace `clippy --locked --offline --workspace --all-targets -- -D warnings` | **0 warnings, 0 errors** (`52.65 s`) |
| `bash tools/check_docs_codeblocks.sh` | **OK: verified 95 slime code blocks** (`check=11, run=47, compile_fail=37, ignore=0`) |

### Round 2 root-cause fixes (review `#1225`)

All 8 Round 1 defects (plus TCP half-close and 3 non-blocking hygiene notes) were fixed at root cause and locked in `r2_regressions_all_eight_round1_review_defects`:

1. **Structured TCP timeout polling & `io_timeout` enforcement (`protocol.rs`, `transport.rs`):** added `FramePoll` + `read_frame_poll` matching `io::ErrorKind::WouldBlock | TimedOut` directly (fixing Linux `EAGAIN` `"Resource temporarily unavailable (os error 11)"` aborting healthy `120 ms` RPCs at `50 ms`), enforced `io_deadline = Instant::now() + io_timeout` separately from RPC `deadline` in `round_trip_tcp` and `call_stream_with` (clamping `connect_timeout`), kept `serve_connection` alive across idle polls, and stopped cancelling active handlers on clean write-half EOF (cancel only on `stop` or explicit `Cancel`).
2. **Fail-closed `verify_and_replay_offline` (`recording.rs`):** enforced downstream `ServerRecv` coverage for outbound calls (unless terminated by `Error` without `ClientRecv`), required `HandlerDecision` in-span for every `"committed"` `WalCommit`/`ServerSend`, rejected empty or digest-mismatched `OwnershipTransfer.replay_input`, rejected conflicting `parent_span_id` per `span_id`, rejected conflicting duplicate `WalCommit` digests per key, and cross-checked `ClientRecv.result_digest` against downstream `ServerSend.result_digest`.
3. **Compaction cutoff (`transport.rs`):** removed `client_created_ms > 0` bypass so `client_created_ms == 0` hits `compacted_cutoff_ms` -> `Expired` (matching `packages/rpc/src/lib.slime`).
4. **Ownership rollback (`transport.rs`):** validated transfer before `handler`, advanced in-memory before `store.commit` (rolling back on commit failure), and persisted `ownership.snap` only after commit (rolling back on persist error) so failed handlers never burn epochs.
5. **Checked `epoch` overflow (`protocol.rs`, `packages/rpc/src/lib.slime`):** replaced `saturating_add(1)` with `checked_add(1)` in `OwnershipLedger::validate_transfer` and returned `Result<OwnershipToken, OwnershipError::EpochExhausted>` from `OwnershipToken::transfer_to` (explicitly releasing `@linear` value in test).
6. **Strict response header validation (`transport.rs`):** `validate_response_header` rejects `Ok` responses with mismatched `server_version.major` and restricts `request_id == 0` strictly to `Err(RpcV2Error::CorruptFrame(_))` on both unary and streaming paths.
7. **Duplicate TLV rejection (`protocol.rs`):** `VersionedMessage::decode` rejects duplicate tags.
8. **Pre-cancelled empty stream (`transport.rs`):** `dispatch_stream` checks `cancel.is_cancelled()` before calling the handler.
9. **Hygiene:** `serve_connection` replies with `StreamEnd(CorruptFrame)` on invalid `StreamOpen`; `IdempotencyStore::commit` rewinds `dedup.wal` on failed `write_all`/`sync_all`; `TraceCollector::new` mixes the full 22-bit Linux PID (`pid & 0x00FF_FFFF`) into `span_id`.

### Real bugs caught during development

1. `FaultProxy::ReorderNextPair` initially flushed a held request onto the second connection's upstream socket; fixed to hold `(Vec<u8>, TcpStream)` so each request replies on its own socket with zero `request_id` cross-talk.
2. `TraceCollector::new` mixed only `node_id` into `span_id`, risking collisions across process restarts of the same node; fixed to mix `(node_id << 48) | ((pid & 0xFFFF) << 32) | 1`.
3. `ownership_transfer_double_spend_prevention_and_recording_tamper_checks` initially minted `epoch = 1` outside the trace; offline replay caught the unrecorded genesis state as `Diverged`, confirming zero hidden state passes verification.
4. `s08_w05_split_order` asserted fixed total `2000`, and `W05`'s `NetReorder`/`WakeupReorder` genuinely delivered `req_id=4` (`70,999`) before `req_id=1` (`70,500`), producing first-writer-wins total `2499`; updated to verify exact conflict non-overwrite (`2000 || 2499`) and bit-identical seed replay.

### Controls

- **Passing controls:** one-line `Local` vs `Remote` parity, 3-PID TCP fault storm with all fault counters > 0, `SIGKILL` before/after commit + torn WAL recovery, `v2.5` minor forward compat + unknown optional TLV preservation + unknown optional feature bit, ordered streaming `0..5`, `W05` `World` 3-node replay.
- **Failing controls:** major schema mismatch (`3.0` vs `2.0`), unknown required feature bit, `NonIdempotent` retry refusal after reset, `IdempotencyConflict`, `422` `i64` overflow, `IdempotencyWindowExpired` after `300 ms`, `OwnershipFenced` double-spend, `SLMDRP01` incomplete/orphan/trace-mismatch/bad-CRC/truncation/trailing bytes (`Inconclusive`) and tampered decision digest (`Diverged`).

## Applicable Scorecard Rows

| Row | Status in `S08` |
| --- | --- |
| `A01` Correctness | Passing for all S08 unit, 3-PID TCP, `SIGKILL`, `W05` world, and `no_std` suites; zero clippy warnings. |
| `A02` Ownership | `@linear OwnershipToken` enforced in `packages/rpc/src/lib.slime`; runtime epoch fencing enforced in `OwnershipLedger`. (Full 1,167-case checker campaign inherited.) |
| `A03` Language conformance | `packages/rpc/src/lib.slime` passes `slime test` (`3/3`). (100k compiler campaign inherited.) |
| `A05` Task progress | Streaming cancellation, deadlines, concurrency cap, and bounded partition recovery pass; clean thread shutdown in `TcpRpcServer` and `FaultProxy`. |
| `A06` High fan-out | Bounded `max_in_flight` concurrency shedding tested at library level; 100k parked-task / 4,095-socket host trials remain outside S08. |
| `A07` Durable service W5 | Split `order_service` preserves `Insert`/`Unchanged`/`RejectNegative`/`ReviewConflict`, `409`, `422`, and WAL `sync_all` durability; multi-client goodput/p99 campaign remains inherited from W5/A07. |
| `A08` Shop and storage | Not directly modified; durable replay/WAL contract aligns with S06/W5. |
| `A09` Recording and replay | `SLMDRP01` merges all 3 independent PIDs, replays offline deterministically (`ExactMatch`), and fails closed (`Inconclusive`/`Diverged`) on any gap or tamper. |
| `A19` Rust and Blood | Not modified by S08 (peer host benchmark campaign separate). |
| `A22` Recovery | Real `SIGKILL` before/after commit, torn WAL tail, partition outage/heal, and `W05` crash/restart pass; 7,200 s multi-host soak remains unrun here. |

## Remaining Risks & Honest Disclosures

- **Single-host loopback vs physical multi-machine hosts:** all 3-process TCP tests ran as 3 independent OS PIDs on a single Linux x86-64 host over `127.0.0.1` loopback (`plan.json` lists `external: []` for `S08`); cross-host WAN/LAN latency, NIC packet loss, NTP skew between physical machines, and TLS-wrapped `SRP2` transport remain unrun in this PR.
- **Cross-OS runs deferred per `#840`:** macOS ARM64/x86-64, Windows x86-64, and Linux ARM64 reruns were skipped on the local host throttle.
- **Existing `order_service` binaries untouched:** the 3-process split workflow runs inside `crates/slime-net/tests/s08_distributed_rpc.rs` (and `crates/slime-replay/tests/s08_w05_split_order.rs`) so `apps/order_service` and its W5 benchmark gates remain unmodified.
- **Transport defaults:** `TcpRpcServer` spawns one thread per active connection and per active RPC (bounded by `max_in_flight` for handler execution); high-connection-count deployments should layer connection pooling and TLS before exposing beyond trusted networks.
- **Unified recording format:** `SLMDRP01` lives in `slime-net` without touching `crates/slime-replay/src/lib.rs` (held by `W01`/`W06` during development); integrating `SLMDRP01` into `slime-cli` and `SLMRUN`/`SLMEID01` tooling is a follow-up outside `S08` scope.
