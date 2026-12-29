# E03 · Can recording cost under two percent?

**Status:** submitted for independent review. **Decision:** conditional yes
for the per-core buffer event path; full recording on the Mac order service
still misses 98% and T02 keeps the 98% target open.

## Question and decision

Question: recording keeps 81–92% of full speed today. Can it keep 98%?

First experiment: measure the cost of one event in a per-core buffer, then
multiply by the events in one request.

Measured result:

- One 32-byte event header in a 4 MiB per-core ring costs **1.2015 ns**
  in the prototype process (standalone microbenchmark net of loop overhead:
  1.34575 ns).
- The live order-service prototype emits **19.75 events/request** (632 hooks
  over 32 orders); the independent SLMRUN02 capture has **19.375 events/order**
  (620 frames over 32 orders).
- Cost model: `1.2015 ns/event × 19.75 events/request = 23.729625 ns/request`.
- Measured prototype event-path cost (alternating control/events/bytes replay
  trials over the exact live order-service event trace): **25.34375 ns/request**.
- Model error: **6.37%**, inside the required 10%.
- Copying all event payload/detail bytes once into the ring adds a separately
  measured **245.36875 ns/request** (5,797.59 payload bytes/request). Even
  event headers plus payload copy total **270.7 ns/request**, far below 2% of
  an order request.

Decision: **conditional**. The per-core buffer event path is cheap enough for
the 98% target; the remaining cost is not the buffer. The live prototype in
`bytes` mode did not retain 98% on this Mac in the alternating runs (median
throughput ratio 0.867 at c=1 and 0.770 at c=4) because it links the existing
store recording path, which on macOS lacks SQLite preupdate hooks and
serializes full table snapshots per transaction, and the shared host was
heavily loaded (load average 111–128 at run start). The fallback remains:
keep the full recording ready and record a sample of requests for longer if
T02 cannot remove the non-buffer store/heap/encoding costs; T02 keeps the 98%
target open.

Later orders changed: **T02** (use per-core buffers and compact payload
capture; do not rely on full snapshots on macOS; keep the 98% target open and
qualify on a quiet host and Linux delta path), and its dependents **T04,
W01, W06, Y05, V04** if the sampling fallback is needed.

## Exact build and host

- Measurement build commit: `748fe4c90e9c52e0e7c586608e93ca93d0e78b94`
  (`E03: add per-core event buffer prototype and alternating benchmark`).
  Results and this evidence are added in the following commit.
- Compiler binary SHA-256: `89b320acac209d1e9bc65bc45c3030128a7989e5d8ab4fe3d76f6c75c9763345`
  (built with `cargo build --locked --release -p slime-cli`, rustc 1.99.1).
- Default order-service binary SHA-256: `caaa8296c1e11093a64c89aef98c373c528597bc2ee4181e31dbee48c5c87e61`
  (506,968 bytes).
- Recording order-service binary SHA-256: `56a248073057b02119fe0c5a83ad6817f9e438d5e9838e637cc789f76e350bd5`
  (665,624 bytes).
- Prototype order-service binary SHA-256: `c0473b7d3b804c9c4234c60a2e1279e87067d633b167333cc2f4799e6c558824`
  (772,600 bytes).
- Host: macOS 27.3 (Darwin 27.3.0 arm64), Apple M1 Pro, 2 users, shared
  swarm host. Load average at final run start: 111.14 / 121.24 / 127.98.
- Tool versions: rustc 1.99.1, Homebrew clang 23.1.8 (native builds and
  prototype link), Apple clang 21.0.0 (`cc` for microbenchmark, replay and
  load client), Node 25.6.1, Python 3.14.6.
- Build flags: `--backend native --release` for default/recording; the
  prototype links the compiler's `--emit-llvm --record-runtime` IR with
  repository runtime sources and `prototype/proto_record.c` using
  `-O3 -ffp-contract=off -DSLIME_STORE_RECORDING -DSLIME_CAP_DB_ACTIVE
  -DSLIME_HAS_TASKS`. No file outside `experiments/v010/e03/` was modified.

## Exact commands

Run from the repository root with LLVM 23 on `PATH`, `CARGO_BUILD_JOBS=2`,
`SLIME_ENFORCE_TIMING=0`, and `CARGO_TARGET_DIR` on the 1 TB volume:

```sh
cargo build --locked --release -p slime-cli
python3 experiments/v010/e03/run.py all \
  --slime "$SLIME" --work "$WORK" \
  --pairs 30 --cells 1:32:300,4:64:500
python3 experiments/v010/e03/verify.py
python3 experiments/v010/e03/controls.py
```

`$WORK` was an ignored directory outside Git. Raw artifacts are committed in
`experiments/v010/e03/results/`; large logs stayed outside Git:

- final run log SHA-256: `2efdf082b0bc7d718f62ee399575f9772386214a0a8cc91216a8ee0dbda6b3b6`
- SLMRUN02 capture SHA-256: `6cbcf1505653ed6745a24af34290cd0f13705bc2c7ec044371b171ecdd4314e6`
- prototype event trace SHA-256: `996ec8c174ee4bbc120463a6f0b3ea98d61f046d0d3580e1c56197af63731e1f`

## Before and after

**Before (failing control).** The first commit on the branch (`5cda4d28`)
added `verify.py` before any implementation. Running it failed:

```
E03 verification failed: missing raw artifact experiments/v010/e03/results/per_event.json
exit=1
```

**After (passing control).** `python3 experiments/v010/e03/verify.py` exits 0
with:

```json
{
  "ok": true,
  "c_event_ns": 1.2015,
  "events_per_request": 19.75,
  "model_ns_per_request": 23.729625,
  "measured_events_ns_per_request": 25.34375,
  "measured_bytes_ns_per_request": 245.36875,
  "relative_error": 0.06368927250308266,
  "measured_retention": {"1": 0.8670342240141704, "4": 0.7704988219657969},
  "decision": "conditional"
}
```

`python3 experiments/v010/e03/controls.py` reports:

```
passing control accepted
failing control rejected: cost model 23.730 ns/request is 27.5% from measured prototype 32.746 ns/request (limit 10%)
```

The failing control scales the measured prototype event cost by 1.25; the
verifier rejects it because the model misses the 10% bound.

## Raw numbers

Microbenchmark (`results/per_event.json`, 4 MiB ring, 11 trials, CPU-time
clock, median ns/op):

| Mode | ns/op |
| --- | ---: |
| `event32_batched` (32-byte header, publish every 64) | 1.5855 |
| `control_loop_events` (loop overhead control) | 0.23975 |
| `event16_batched` (16-byte compact event) | 0.6185 |
| `event32_release_each` (Release publish per event) | 0.68875 |
| `event32_plus_payload` (32-byte event + 1024 B runtime copy) | 20.912 |
| `copy_payload_only` (1024 B copy) | 17.415 |
| `event32_copy_empty` | 1.195875 |

Event volume (`results/event_stats.json`):

- Independent SLMRUN02 capture: 32 orders, 620 frames, 19.375 events/order,
  646,582 bytes. Kinds: `CapCall` 296, `HandleClose` 50, `HandleOpen` 50,
  `RequestStart` 32, `ResponseSent` 32, `TxCommitIntent` 32, `TxOutcome` 32,
  `TxPrestate` 96.
- Live prototype hooks: 32 orders, 632 events, 19.75 events/order, 185,523
  payload bytes, 5,797.59 payload bytes/order. Prototype/capture event ratio:
  1.019.

Prototype replay (`results/replay.json`, 20,000 passes, 15 alternating
trials, CPU-time clock):

- Control median: 136.5 ns/pass.
- Events median: 947.5 ns/pass → 25.34375 ns/request.
- Bytes median: 7,988.3 ns/pass → 245.36875 ns/request.
- In-process unit event: 1.47325 ns/event; unit control: 0.27175 ns/event;
  net 1.2015 ns/event.

Live alternating order-service runs (`results/runs.json`, 30 pairs per cell,
fresh database per arm, C11 closed-loop W5 client, every receipt and SQLite
database checked):

| Clients | Default mean latency median | Prototype mean latency median | Median throughput ratio | Min | Max |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1,622,260 ns | 2,020,442 ns | 0.8670 | 0.2821 | 6.0023 |
| 4 | 2,682,894 ns | 3,148,242 ns | 0.7705 | 0.1608 | 7.7841 |

The live wall-clock spread is dominated by the shared host load (load average
111–128) and the Mac full-snapshot store path; it cannot resolve a
sub-microsecond buffer cost. The model check therefore uses the direct
prototype replay of the exact live order-service event trace, while the live
runs remain recorded raw for functional and end-to-end evidence.

## What is still not true

- The live prototype in `bytes` mode did not retain 98% on this Mac in these
  runs (median 0.867 at c=1, 0.770 at c=4). This is not evidence that the
  per-core buffer fails; it includes the existing store recording path's full
  table snapshots on macOS (no SQLite preupdate hook) and host contention.
  A30 remains unproven and T02 owns the 98% target.
- The prototype omits heap allocation/free tracking, JSON/redaction/checksum
  encoding and compression. The validated model covers fixed 32-byte event
  headers; payload/detail copying is measured separately (245.4 ns/request)
  and is not part of the per-event formula.
- The prototype ring is anonymous memory, not a memory-mapped crash-safe file;
  the under-50 MB ten-minute retention and forced-kill readability requirements
  of A30 are not tested here.
- No Linux x86-64 run was made; the Linux delta/preupdate path and quiet-host
  qualification remain open.
- The live alternating runs are noisy under the shared host load; no p99
  regression claim is made from them.
