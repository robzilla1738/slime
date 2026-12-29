# E02 evidence — Can multicore runs replay from lock order alone?

**Decision: NO.** In the native Slime order service on 4 worker threads, logging
only the order of channel, lock and wake events is **not** sufficient to replay
runs exactly. We measured this with 1,000 gated replays of a realistic
concurrent workload, 400 additional gated replays across focused scenarios,
and 400 ungated repetitions with sync logs. Every mismatch is classified
below. Two independent proofs are decisive:

1. **Byte-identical full sync logs produce different outputs.** In 100 runs of
   a two-request conflict scenario, 13 distinct full logs (60 of 100 runs)
   occur with both winners. Fixture logs `conflict_run_0000.log` and
   `conflict_run_0002.log` have the same SHA-256
   `51d1ce8b06d16e95c1ab46bf82b2eb789eeb6ff474872a7813e1a8bbca7c1eea`
   (459 bytes), yet one leaves order 900 at cents 1 (`ledger=1`) and the other
   at cents 2 (`ledger=2`). See `experiments/v010/e02/fixtures/`.
2. **Even a trace-matching replay diverges.** Two of 100 conflict replays
   (`i=47`, `i=83`) reproduced the reference channel/lock/wake event trace
   exactly (`trace_match=true`) and still returned the other winner's HTTP
   replies and durable rows. The missing input is which payload crossed the
   channel first (message identity / request arrival order), which is not in
   the order log.

A third, independent missing input is timing-dependent nonblocking poll
outcomes: the same serialized workload produced identical outputs across 100
runs but **23 distinct sync-call logs** (69–74 gate events); strict replay
matched only 97/200 of those runs. Atomics (`cancel_mask` load/store) and
clock deadlines are also absent from the log: 100 cancellation runs produced
4 different durable/HTTP outcomes.

## Exact build and host

- Repository revision tested: `be386d0b9dade3ce6c16d885163c08ee14a66008`
  (`v0.1.0/next` base of the E02 branch).
- E02 experiment code commit: `b72808faa592e74f729418bb9ab49a37e60d9fb7`
  (all files under `experiments/v010/e02/`; the evidence commit adds only this
  report).
- Host: macOS 27.3 (build 26C60), Apple M1 Pro, 10 logical CPUs visible
  (8 performance + 2 efficiency). macOS has no supported hard CPU pinning, so
  "4 cores" is implemented as the runtime worker pool size 4
  (`SLIME_E02_WORKERS=4`); the OS scheduler may place those 4 workers on any
  logical CPU. No Linux, Windows, GPU or 64-core checks were done.
- Tools: Rust 1.99.1, Homebrew LLVM/Clang 23.1.8, Python 3.14.6.
- Compiler (`cargo build --locked --release -p slime-cli`):
  SHA-256 `e81d614b69dd860c20ebba2aef5bd141a467bf8c410f0a93fe4b9612eeab05c5`.
- Order-service source `apps/order_service/slime_native/src/main.slime`:
  SHA-256 `5cf0336448d4ef377bf4101852abdda673e4deccc5173ec3a1007c1953463971`.
- Unmodified baseline binary: 506,968 bytes, SHA-256
  `c8c3033e3e9d28b1eef0965b048ccacd069bdf250009182ccf5f8688a3904575`.
- Instrumented binary: 507,512 bytes, SHA-256
  `06a36e33dd66ef78a024b0a570b1f489b4c63139377f8b6194a1cce431314f55`.
- Instrumentation source `experiments/v010/e02/instrument/e02_instrument.c`:
  SHA-256 `391cb872f9628246309e115752d195c2b4141127098e76b53fee33695301d7a9`.
- Patched scratch runtime `slime_tasks.c`: SHA-256
  `42c70d97dfa94da7c4ff8fc3d19fa8d852f011684aa2c8ed22e16959cc2f8ea3`.
- All measurements below used the instrumented binary SHA-256
  `06a36e33…f55` built from the commit above. No tracked runtime or
  application file was changed; `build.py` intercepts only the compiler's
  scratch `slime_tasks.c` via a `clang` shim.

### Commands

```sh
# Swarm environment: PATH with LLVM/Clang 23, CARGO_BUILD_JOBS=2,
# SLIME_ENFORCE_TIMING=0, CARGO_TARGET_DIR on the SSD.
cargo build --locked --release -p slime-cli
SLIME="$CARGO_TARGET_DIR/release/slime" python3 experiments/v010/e02/build.py --out target/e02

python3 experiments/v010/e02/run.py record --binary target/e02/instrumented/main \
  --scenario concurrent --out target/e02/final/concurrent-record --workers 4
python3 experiments/v010/e02/run.py replay --binary target/e02/instrumented/main \
  --scenario concurrent \
  --reference-log target/e02/final/concurrent-record/reference.log \
  --replays 1000 --out target/e02/final/concurrent-replays --workers 4

# Same pattern for serial (200 replays), conflict (100), deadline_cancel
# (--timeout-ms 40, 100), and plain sweeps of 100 runs each:
# experiments/v010/e02/reproduce.sh contains the exact command list.
python3 experiments/v010/e02/controls.py verify-pair
python3 experiments/v010/e02/controls.py perturb --binary target/e02/instrumented/main \
  --reference-log target/e02/final/serial-record/reference.log \
  --scenario serial --out target/e02/final/perturb-control
```

`build.py` reports a cold compiler build of 20m48s on this shared host; the
order-service builds take a few seconds. The 1,000-replay concurrent campaign
took **47.65 s real** (`5.12 s user`, `10.38 s sys`); its raw result JSONL is
605,803 bytes. Reference logs are 459–1,175 bytes. Raw artifacts are ignored
under `target/e02/final/`; their hashes are listed below.

## Method

The experiment instruments a scratch copy of `runtime/slime-rt-tasks/slime_tasks.c`
for `--backend native --release`:

- **Logged events** (five integers `seq kind task resource extra`):
  channel `try_send_owned`, `recv_state`, blocking `recv_wait`, `send_wait`,
  `close`; lock `acquire`/`release`/`poll`; plus wake events (`wake_task`
  target+caller, and `chan_signal_wake_locked` wake-fd signal). No payloads,
  message values, HTTP/JSON bytes, SQL rows or clock values are written to the
  replay log.
- **Replay gate**: the replay process reads only gate-event lines (kinds
  1–19). Each synchronization-primitive entry must match the next logged
  `(kind, task, resource)`; a mismatch exits 87 with
  `e02-replay-error same-task-sync-mismatch ... expected(...) actual(...)`, a
  different task waits on a condvar for its turn (1 s timeout -> exit 87). The
  replay trace records actual gate + wake events and is compared with the
  reference log. Only channel/lock calls are gated; wake events are observed
  and compared, not gated.
- **Termination**: after the workload the driver waits 5 ms for the listener
  to return to idle `Net.wait`, sends SIGTERM and wakes the poll with one short
  loopback connection, then waits for exit 0. This avoids the service's
  1-second poll timeout while keeping graceful shutdown deterministic.
- **Captured outputs/traps per run**: every raw HTTP response header+body
  keyed by connection/request index, final SQLite logical rows (`orders`,
  `requests`, `ledger` sorted), stdout with the assigned ephemeral port
  normalized to `PORT`, stderr, and process exit code/signal. Every one of the
  1,400 runs was compared on all of these fields. No Slime trap occurred; all
  400 plain runs and every trace-matching replay exited 0 with empty stderr.
  A gate mismatch exits 87 from the experiment's own diagnostic `_Exit`, not
  from a Slime trap.

The four scenarios are fixed in `experiments/v010/e02/run.py`:

- `concurrent`: 4 connections, 13 requests total including a same-order
  conflict (`X0`/`X1` both touch order 900 with cents 1 vs 2), unique imports,
  retries, lookups, health and error responses.
- `serial`: one persistent connection with sequential requests plus three
  separate error/404 connections; every response is deterministic.
- `conflict`: two simultaneous one-request connections `P0` (`900,1`) and
  `P1` (`900,2`), then a probe of `/orders/900`.
- `deadline_cancel` with `--timeout-ms 40`: an incomplete body that expires,
  two valid imports closed by the client immediately (`Q0`,`Q1`), then probes
  of `/requests/Q0`, `/requests/Q1` and `/orders/100`.

## Results

### 1. Main campaign — 1,000 gated replays, `concurrent`

Reference: 95 gate events (`chan_try_send_owned` 14, `chan_recv_state` 55,
`chan_recv_wait` 10, `chan_send_wait` 13, `chan_close` 3), 11 wake events,
log SHA-256 `a8f42bdae8be10701c251c1f56e9b527279b6686a85668656627a32a822239ae`,
result SHA-256 `5e64b33dc0073046acaae794ef6fea65f6aab96fb43549cab2200b496f7d1e0b`.
Raw JSONL SHA-256
`1af34559a02c695038b469aba4d800f202a90540c90f1e0c6a71991a445d06d9`
(summary SHA-256
`dd078e02b69e7ee57843d9bc8ff806aae7169be8cc13a6234df2f3414714c51a`).

| Replays | Match (outputs+DB+exit+trace) | Mismatch | Mismatch category |
| ---: | ---: | ---: | --- |
| 1,000 | 0 | 1,000 | `gate_same_task_sync_mismatch` (all exit 87) |

Every one of the 1,000 mismatches is the replay gate refusing a timing-shifted
`Net.wait` poll boundary between the listener and writer, with these exact
diagnostics (100% of runs accounted for; raw `replays.jsonl` keeps each run's
own diagnostic and result hash):

| Count | First differing event (expected -> actual) at gate position |
| ---: | --- |
| 220 | `pos=11/95` `chan_recv_state(task2, reply_ch)` -> `chan_try_send_owned(task2, job_ch)` |
| 215 | `pos=10/95` same pair |
| 197 | `pos=9/95` same pair |
| 193 | `pos=8/95` same pair |
| 132 | `pos=13/95` same pair |
| 35 | `pos=15/95` same pair |
| 3 | `pos=17/95` same pair |
| 2 | `pos=39/95` `chan_try_send_owned(task2, job_ch)` -> `chan_recv_state(task2, reply_ch)` |
| 2 | `pos=36/95` `chan_recv_state` -> `chan_try_send_owned` |
| 1 | `pos=76/95` `chan_recv_state` -> `chan_try_send_owned` |

Explanation for every row: `recv_state(reply_ch)` on task 2 is the
`Net.wait` entry/drain poll in `slime_net_v1_wait`/the listener loop;
`try_send_owned(job_ch)` is job admission. The reference run happened to call
`Net.wait`'s nonblocking `recv_state` a different number of times before/after
socket and reply readiness than the replay. The log records each call entry
but not whether it returned `Empty` or `Item`, so the replay cannot know which
empty polls may be skipped or inserted. Replay aborts at the first divergence;
the compared outputs therefore show missing/incomplete HTTP replies and a
partial/empty database (reference ledger 27 vs replay 0 in the example), plus
exit 87 vs 0. This is not a program trap: it is the experiment gate's
diagnostic exit.

Context (ungated `concurrent`, 100 runs): 28 distinct output hashes, 100
distinct full logs, 100 distinct gate sequences. Request arrival order and
group-commit batching change cumulative `total_cents` replies even when the
sync call pattern is similar.

### 2. Controlled replays

| Scenario | Reference gates / wakes | Reference log SHA-256 | Replays | Match | Mismatch breakdown |
| --- | ---: | --- | ---: | ---: | --- |
| `serial` | 72 / 16 | `fde27fbd908daf8fe980636df4bb60db4514e7a34d70200a1a70cd24c1486dba` | 200 | 97 | 103 `gate_same_task_sync_mismatch` |
| `conflict` | 36 / 6 | `e542e19a6ff929d2587f22b332ffa65bed080f4a7016cd4ac7f46310f2457c5e` | 100 | 10 | 88 gate mismatch, **2 `durable_state_diff` with `trace_match=true`** |
| `deadline_cancel` (`--timeout-ms 40`) | 57 / 12 | `bd11ccf6451cb0bb482fd201d6aebfdfc58ed9d72bca1b0cfd5d0823e220eacf` | 100 | 9 | 91 gate mismatch |

- **`serial`** (`result SHA 055320f9…06c2`): matched replays also had exact
  full wake-trace equality (`trace_match_count=97`). The 103 mismatches split
  into 51 at `pos=59/72`, 38 at `pos=58/72` (`recv_state(reply_ch)` expected,
  `try_send_owned(job_ch)` actual) and 14 at `pos=69/72`
  (`recv_state(reply_ch)` expected, `send_wait(job_ch)` actual during
  shutdown). All are the same extra/missing empty `Net.wait` poll around job
  admission/stop, caused by whether the listener's read or writer's reply
  became visible before the next poll. Raw JSONL SHA-256
  `d15caf88d02337d380ce2dc28f0d4dd9abeef56c901c9f4085337a27571fe16a`
  (summary `f0a0c7efbb81aeae7bdc8bb8371921fdd76b85272e8ef765fd0031e9d9d7d8ac`).
- **`conflict`** (`result SHA 4cc3d3d9…13b0`, P1 wins, order 900 cents 2,
  ledger 2): the 88 gate mismatches split into 5 diagnostics (31 at
  `pos=8/36`, 26 at `pos=9/36`, 16 at `pos=10/36`, 12 at `pos=24/36`, 3 at
  `pos=23/36`; all `recv_state(reply_ch)` vs `try_send_owned(job_ch)`, the same
  poll timing cause). The **2 durable-state mismatches** (`i=47`, `i=83`)
  matched the entire gate+wake trace (`trace_match=true`) and returned result
  SHA `4387c597…0739` (P0 wins, order 900 cents 1, ledger 1): their HTTP
  replies and durable rows differ because which request payload crossed the
  channel first is not in the log and is not enforced by gating same-shaped
  channel calls. Raw JSONL SHA-256
  `fd30034db45495d4509925bb5d84f1ef7d2a8ddd2ff46552cb8c4ef96ed2bf3e`
  (summary `f4b80cb30021b1874a43634b002b0ac240ec6d2ab5f468301689b14a9d2d93ae`).
- **`deadline_cancel`** (`result SHA 0226e759…ffc`, neither Q0 nor Q1
  committed, 404 probes): the 91 mismatches split into 10 diagnostics. 69 are
  listener `recv_state(reply_ch)` expected vs `try_send_owned(job_ch)` actual
  (poll timing); 22 are writer `recv_state(job_ch)` expected vs
  `send_wait(reply_ch)` actual (`pos=15/57` 19, `pos=24/57` 3) because the
  replay writer saw a different number of queued jobs before replying.
  Explanation: nonblocking channel batch drains depend on
  socket/cancellation timing, and `cancel_mask` atomic operations and clock
  expiry decisions are not in the log at all. Raw JSONL SHA-256
  `29d528d10085a5333b10e20429ac9df606663c7b564a753d65991fe28cc2d36b`
  (summary `43230afa786e09786281e69cbfcada292763e54c4c28b78f1e8c733b843fa5ba`).

### 3. Ungated repetition sweeps (raw log variation and same-log divergence)

Every run is a fresh process, fresh database, 4 workers; all 400 exited 0
with empty stderr and no traps.

| Scenario | Runs | Distinct outputs | Distinct full logs | Distinct gate seqs | Max outputs for one full log | Raw JSONL SHA-256 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `serial` | 100 | 1 | 23 | 23 | 1 | `020520e96c76cd223f01282cfdcba98d6230f708449ef00fa59cd41f07ff423c` |
| `concurrent` | 100 | 28 | 100 | 100 | 1 | `fbca218554ca28b123f1235e38159ee630f1477c52fea2f2ee869611893ef555` |
| `conflict` | 100 | 2 (47/53) | 48 | 48 | **2** | `66b2f2ce560ce906e9560e26f9322fe054a8526cc8bd47f46291791ada043f91` |
| `deadline_cancel` (`--timeout-ms 40`) | 100 | 4 (89/3/2/6) | 93 | 91 | 1 | `256ce62274aa78a7914406232972899eacf9946ee021d8f088bf9171b992ff49` |

- `serial`: all 100 outputs are byte-identical (SHA
  `055320f9…06c2`), yet gate-event counts vary `{69:4, 70:11, 71:16, 72:68,
  74:1}` and full logs are 23 distinct values. The sync log itself is
  timing-dependent even when the program's observable output is not.
- `conflict`: the only two outputs are P0-wins (order 900 = 1, ledger 1) and
  P1-wins (order 900 = 2, ledger 2), 47/53 runs. **13 full-log groups
  (covering 60 runs) contain both winners.** The committed fixture pair
  `conflict_run_0000.log`/`conflict_run_0002.log` has identical SHA-256
  `51d1ce8b…1eea` but result hashes `4387c597…0739` and `4cc3d3d9…13b0`;
  `controls.py verify-pair` verifies `logs_identical=true` and
  `outputs_identical=false`.
- `deadline_cancel`: four durable/HTTP outcomes occur across 100 runs:
  89 runs neither Q0 nor Q1 committed (`orders=[]`), 3 only Q1 committed
  (`orders=[["101",3]]`), 2 both committed, 6 only Q0 committed
  (`orders=[["100",3]]`). The log contains **zero atomic events**: the source
  uses `AtomicU64` `cancel_mask.load()/store()` in `is_job_cancelled`,
  `alloc_job_slot`, `mark_job_cancelled`
  (`apps/order_service/slime_native/src/main.slime`) and `Clock.now_ns()` /
  `Clock.deadline_after_ns()` deadline checks, none of which are channel, lock
  or wake events.
- Lock coverage: the order service creates no Slime `Lock<T>`, so gate/log
  counts show **0 lock events**. Locks inside SQLite and the C runtime are
  outside this log (single writer means no SQLite writer-lock contention here).

## Controls

- **Passing control — deterministic workload/output capture**: `serial` plain
  100/100 runs produced the same output hash
  `055320f9f27ce3d57bd5f1f3e149597be88ea9bc2f6723284c8b36403d3906c2`
  (exit 0, empty stderr, normalized stdout `{"port":"PORT"}`). The gate is also
  not vacuous: 97/200 serial replays and 10/100 conflict replays passed with
  `trace_match=true`, exit 0 and byte-equal outputs.
- **Failing control — identical sync log, different output**:
  `python3 experiments/v010/e02/controls.py verify-pair` returns 0 with
  `logs_identical=true`, `outputs_identical=false`, order 900 = `1` vs `2`
  (fixture above). This is a direct counterexample to sufficiency.
- **Failing control — tampered log rejected**: `controls.py perturb` changes a
  post-startup gate event to an impossible kind/resource; replay exits 87 with
  `e02-replay-error same-task-sync-mismatch pos=20/72
  expected(kind=9,task=1,res=777) actual(kind=4,task=1,res=2)` (perturbed log
  SHA `d16fa883912fbfd2e3b29fc45942a245619d011f72846aeb641c1bf329d85e83`).
  The gate is genuinely enforcing the recorded order.
- **Grand control (all 1,000 main replays vs exact outputs/traps)**: 0/1,000
  matched; every mismatch carries a per-run diagnostic in `replays.jsonl`
  (and the summary hashes above), with 100% mapped to the poll-timing table
  above and no unexplained mismatch.

## Decision, missing inputs and affected orders

**Decision: NO.** For safe Slime's native order service on 4 workers, sync
order is not the only missing input and logging it alone cannot replay runs.
The missing inputs found:

1. **Message identity / arrival order across channels.** Identical
   channel/lock/wake order (and even exact replay trace) permits both P0 and
   P1 to win the same order conflict. Channel payloads / per-task message logs
   (the fallback) or recorded request arrival/matching are required.
2. **Nonblocking poll outcomes and readiness timing.** The log records
   `recv_state`/`try_send_owned` calls without whether they returned
   Empty/Item/Full; the number of empty `Net.wait` polls varies with socket
   and reply readiness, changing the call sequence between otherwise identical
   runs. A replay log must record outcomes/readiness/linearization (or the
   replay must drive external delivery from a recorded schedule), otherwise
   even deterministic serialized workloads fail half the time.
3. **Atomics, clock and foreign/runtime locks.** `cancel_mask` atomic
   load/store order, `Clock` deadline values/expiry decisions, SQLite/runtime
   internal locks and batch-drain timing are not in the channel/lock/wake log;
   cancellation runs produce 4 different durable states. The service uses no
   Slime `Lock<T>` at all, so lock semantics were not exercised.

Later orders this changes:

- **W01 (multicore replay)**: do not implement "log sync order and replay" as
  currently worded. The log format must include per-task message identity or
  receive outcomes/readiness, atomic operation order, and clock/external input
  control (or a replay scheduler that supplies them); otherwise 10,000/10,000
  exact replay is impossible on this service. Also add a lock-using workload
  because the order service has zero Slime locks. A36 remains open.
- **T02 (recorder)**: wire and extend sync/atomic/time event capture. In the
  current tree `slime_tasks.c` emits only partial `RuntimeEvent`s through an
  optional hook that the native runtime never installs; `--record-runtime`
  (SLMRUN02) records HTTP/SQLite events, not channel/lock/wake/atomic
  ordering. Add outcomes/message identity and bounded per-core buffers; this
  prototype's mutex+`fflush` logger is only for the experiment.
- **S01 (task semantics)**: define observable scheduling inputs to include
  message matching/arrival identity, nonblocking poll outcomes, atomics and
  deadline/clock interaction; make failure selection deterministic.
- **E03/T02 recording cost**: per-event outcome/message logging increases the
  recorded event volume; cost model and 98% target must include it (this
  experiment did not measure speed retention; no A36 claim).
- **Q02 / future replay qualification**: schedule campaigns must compare
  outputs and traps across message/time/atomic inputs, not only sync-order
  traces.

## Applicable scorecard rows (linked to exact build)

- **A01 Correctness**: zero unexplained mismatches. All **1,284 gated
  mismatches** among 1,400 gated replays (1,000 concurrent + 103 of 200 serial
  + 90 of 100 conflict + 91 of 100 deadline) and all 400 ungated repetitions
  (1,800 executions total) are accounted for and explained by the tables
  above; no wrong `match` was observed; zero Slime traps occurred. This
  experiment does **not** qualify A01 and the finding is that a replay from
  sync order alone produces wrong/incomplete results; keep the stricter
  inherited limits.
- **A36 Multicore replay**: required is 10,000/10,000 exact replays while
  recording keeps 98% of full speed (moonshot 100,000 on 64 cores). E02 ran
  1,000 replays on 4 worker threads and got **0/1,000** exact matches for the
  concurrent log (97/200 serial, 10/100 conflict, 9/100 deadline controlled
  replays). No 98% recording overhead measurement was made. **A36 is not met
  and stays open for W01**; the 10,000/64-core requirement is preserved.

## What is still not true / remaining risks

- Scope is only the native macOS ARM64 order service with 4 worker threads on
  a 10-logical-CPU host, not physically pinned to 4 CPUs (macOS has no
  supported affinity interface); Linux, Windows, JIT/VM/Wasm/GPU, 1-core and
  64-core behavior are untested.
- The replay gate enforces channel/lock call entries; wake order was logged
  and compared in the trace, not explicitly gated. Matching runs had exact
  wake traces; strict enforcement of wake order is still to be designed.
- Replay used live loopback networking and live wall clock, not replayed
  external effects; the experiment intentionally tests the claim that only
  sync order is missing, so this is part of the finding, but a production
  replay must also replay/replace those inputs.
- Termination uses SIGTERM plus a loopback wake; port numbers and SQLite
  physical rowid order are normalized away, and the deadline scenario's
  incomplete-body expiry closes the socket (EOF) rather than returning a 504.
- The instrumented logger is a blocking mutex + per-event `fflush` prototype;
  its recording speed cost against baseline was not measured, and it is not
  production-quality for A36's 98% target.
- Raw logs are large (`replays.jsonl` up to 605,803 bytes) and kept out of
  Git under ignored `target/e02/final/`; only their SHA-256 hashes and the
  small conflict fixtures are committed. The build/run scripts must be rerun
  on a quiet host for independent validation.
