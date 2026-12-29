# E03 · Can recording cost under two percent?

**Status:** resubmitted for independent review after reviewer violet returned
the first submission for verifier tamper gaps. **Decision:** conditional yes
for the per-core buffer event path; full recording on the Mac order service
still misses 98% and T02 keeps the 98% target open.

## Question and decision

Question: recording keeps 81–92% of full speed today. Can it keep 98%?

First experiment: measure the cost of one event in a per-core buffer, then
multiply by the events in one request.

Measured result (current raw results):

- One 32-byte event header in a 4 MiB per-core ring costs **1.3715 ns**
  in the prototype process (standalone microbenchmark net of loop overhead:
  1.312 ns).
- The live order-service prototype emits **19.875 events/request** (636 hooks
  over 32 orders); the independent SLMRUN02 capture has **19.375 events/order**
  (620 frames over 32 orders).
- Cost model: `1.3715 ns/event × 19.875 events/request = 27.2585625 ns/request`.
- Measured prototype event-path cost (alternating control/events/bytes replay
  trials over the exact live order-service event trace): **29.3796875 ns/request**.
- Model error: **7.22%**, inside the required 10%.
- Copying all event payload/detail bytes once into the ring adds a separately
  measured **244.5578125 ns/request** (5,797.59 payload bytes/request). Even
  event headers plus payload copy total **273.9 ns/request**, far below 2% of
  an order request.

Decision: **conditional**. The per-core buffer event path is cheap enough for
the 98% target; the remaining cost is not the buffer. The live prototype in
`bytes` mode did not retain 98% on this Mac in the alternating runs (median
throughput ratio 0.925 at c=1 and 0.872 at c=4) because it links the existing
store recording path, which on macOS lacks SQLite preupdate hooks and
serializes full table snapshots per transaction, and the shared host was
heavily loaded (load average 141/151/139 at run start). The fallback remains:
keep the full recording ready and record a sample of requests for longer if
T02 cannot remove the non-buffer store/heap/encoding costs; T02 keeps the 98%
target open.

Later orders changed: **T02** (use per-core buffers and compact payload
capture; do not rely on full snapshots on macOS; keep the 98% target open and
qualify on a quiet host and Linux delta path), and its dependents **T04,
W01, W06, Y05, V04** if the sampling fallback is needed.

## Reviewer return and fixes

Reviewer violet confirmed the committed raw stats/controls were
self-consistent and reproduced the model/measurements, but found five
adversarial tamper cases where `verify.py` still exited 0:

1. popping the clients=4 cell from `runs.json` while `decision.json` still
   reported `retained_throughput["4"]`;
2. setting `per_event.json` `event32_batched.raw_ns` to all 1;
3. setting a `runs.json` arm `samples_ns` to all 1;
4. changing `runs.json` `default_sha256` or `event_stats.json`
   `prototype_sha256`;
5. `run.py all` regenerated raw results but not `decision.json`, leaving a
   stale decision after a fresh run.

Fixes in this resubmission:

- `test_verify.py` was added first as a failing test (commit `c6af0aca`):
  before the verifier fix it reported 31 accepted tamper cases and one
  missing-schema failure. It now covers 41 tamper cases and all are rejected.
- `verify.py` now recomputes every cached per-event median/mean/p10/p90 from
  `raw_ns`, every arm mean/median/p99 and throughput from `samples_ns`, every
  replay median and derived cost from raw trials, event-volume cached fields
  from raw counts, and requires the exact `1:32:300,4:64:500` cell set and
  decision keys. It cross-checks commit, compiler, default, recording and
  prototype hashes across `per_event.json`, `event_stats.json`, `replay.json`,
  `runs.json` and `decision.json`.
- `run.py all` now regenerates `decision.json` from the raw results and runs
  the local verifier by path; `run.py decision` regenerates only the decision.
- README now states accurately that the model uses the in-process unit-event
  measurement from `replay.json`, while the standalone `per_event.json`
  microbenchmark is recomputed from raw trials and cross-checked against it.

## Exact build and host

- Measurement build commit: `69374c6dd37be58021ec46e9d68521c317ff6c12`
  (`E03: fail-closed verifier and reproducible decision regeneration`).
  Follow-up commits: `c6af0aca` failing tamper tests, `8b087e0d` local
  verifier path in `run.py all`, `08ccc79a` decision values from raw replay
  trials; results and this evidence are added in the following commit.
- Compiler binary SHA-256: `89b320acac209d1e9bc65bc45c3030128a7989e5d8ab4fe3d76f6c75c9763345`
  (built with `cargo build --locked --release -p slime-cli`, rustc 1.99.1).
- Default order-service binary SHA-256: `caaa8296c1e11093a64c89aef98c373c528597bc2ee4181e31dbee48c5c87e61`
  (506,968 bytes).
- Recording order-service binary SHA-256: `56a248073057b02119fe0c5a83ad6817f9e438d5e9838e637cc789f76e350bd5`
  (665,624 bytes).
- Prototype order-service binary SHA-256: `c0473b7d3b804c9c4234c60a2e1279e87067d633b167333cc2f4799e6c558824`
  (772,600 bytes).
- Host: macOS 27.3 (Darwin 27.3.0 arm64), Apple M1 Pro, shared swarm host.
  Load average at final run start: 140.83 / 150.77 / 138.58.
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
python3 experiments/v010/e03/test_verify.py
python3 experiments/v010/e03/controls.py
```

`$WORK` was an ignored directory outside Git. Raw artifacts are committed in
`experiments/v010/e03/results/`; large logs stayed outside Git:

- final run log SHA-256: `d3bd197aa2e5850da4919f580c1e223b97d34ba66eca2c9fabfb2d46c8f20294`
- SLMRUN02 capture SHA-256: `b159b352e96d8c0c2daa505e7759470535618438702729c18bc26424111d9cd5`
- prototype event trace SHA-256: `5a4f81037709ff10271ec33466c48691b5dcff6eed60a941b44afa6e757f5872`

## Before and after

**Before (failing controls).** The first commit on the branch (`5cda4d28`)
added `verify.py` before any implementation and failed with:

```
E03 verification failed: missing raw artifact experiments/v010/e03/results/per_event.json
exit=1
```

After reviewer violet's return, the new tamper tests (`c6af0aca`) failed
before the verifier fix with 31 accepted tamper cases, including the five
reported cases.

**After (passing controls).** `python3 experiments/v010/e03/verify.py` exits 0
with:

```json
{
  "ok": true,
  "c_event_ns": 1.3715,
  "events_per_request": 19.875,
  "model_ns_per_request": 27.2585625,
  "measured_events_ns_per_request": 29.3796875,
  "measured_bytes_ns_per_request": 244.5578125,
  "relative_error": 0.07219698984204646,
  "measured_retention": {"1": 0.9254130359442836, "4": 0.8715438401173519},
  "decision": "conditional"
}
```

`python3 experiments/v010/e03/test_verify.py` reports:

```
E03 tamper tests passed: 41 tamper cases rejected; passing control accepted
```

`python3 experiments/v010/e03/controls.py` reports:

```
passing control accepted
failing control rejected: cost model 27.259 ns/request is 27.9% from measured prototype 37.804 ns/request (limit 10%)
```

The failing control scales the measured prototype event cost by 1.25; the
verifier rejects it because the model misses the 10% bound.

## Raw numbers

Microbenchmark (`results/per_event.json`, 4 MiB ring, 11 trials, CPU-time
clock, median ns/op):

| Mode | ns/op |
| --- | ---: |
| `event32_batched` (32-byte header, publish every 64) | 1.550625 |
| `control_loop_events` (loop overhead control) | 0.238625 |
| `event16_batched` (16-byte compact event) | 0.5875 |
| `event32_release_each` (Release publish per event) | 0.695 |
| `event32_plus_payload` (32-byte event + 1024 B runtime copy) | 21.751 |
| `copy_payload_only` (1024 B copy) | 17.912 |
| `event32_copy_empty` | 1.222 |

Event volume (`results/event_stats.json`):

- Independent SLMRUN02 capture: 32 orders, 620 frames, 19.375 events/order,
  646,582 bytes. Kinds: `CapCall` 296, `HandleClose` 50, `HandleOpen` 50,
  `RequestStart` 32, `ResponseSent` 32, `TxCommitIntent` 32, `TxOutcome` 32,
  `TxPrestate` 96.
- Live prototype hooks: 32 orders, 636 events, 19.875 events/order, 185,523
  payload bytes, 5,797.59 payload bytes/order. Prototype/capture event ratio:
  1.026.

Prototype replay (`results/replay.json`, 20,000 passes, 15 alternating
trials, CPU-time clock):

- Control median: 138.1 ns/pass.
- Events median: 1,078.25 ns/pass → 29.3796875 ns/request.
- Bytes median: 7,963.95 ns/pass → 244.5578125 ns/request.
- In-process unit event: 1.642 ns/event; unit control: 0.2705 ns/event;
  net 1.3715 ns/event.

Live alternating order-service runs (`results/runs.json`, 30 pairs per cell,
fresh database per arm, C11 closed-loop W5 client, every receipt and SQLite
database checked):

| Clients | Default mean latency median | Prototype mean latency median | Median throughput ratio | Min | Max |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 4,091,205 ns | 4,274,648 ns | 0.9254 | 0.5745 | 1.5350 |
| 4 | 2,577,534 ns | 3,220,175 ns | 0.8715 | 0.1558 | 4.6450 |

The live wall-clock spread is dominated by the shared host load (load average
141–151) and the Mac full-snapshot store path; it cannot resolve a
sub-microsecond buffer cost. The model check therefore uses the direct
prototype replay of the exact live order-service event trace, while the live
runs remain recorded raw for functional and end-to-end evidence.

## What is still not true

- The live prototype in `bytes` mode did not retain 98% on this Mac in these
  runs (median 0.925 at c=1, 0.872 at c=4). This is not evidence that the
  per-core buffer fails; it includes the existing store recording path's full
  table snapshots on macOS (no SQLite preupdate hook) and host contention.
  A30 remains unproven and T02 owns the 98% target.
- The prototype omits heap allocation/free tracking, JSON/redaction/checksum
  encoding and compression. The validated model covers fixed 32-byte event
  headers; payload/detail copying is measured separately (244.6 ns/request)
  and is not part of the per-event formula.
- The prototype ring is anonymous memory, not a memory-mapped crash-safe file;
  the under-50 MB ten-minute retention and forced-kill readability requirements
  of A30 are not tested here.
- No Linux x86-64 run was made; the Linux delta/preupdate path and quiet-host
  qualification remain open.
- The live alternating runs are noisy under the shared host load; no p99
  regression claim is made from them.
