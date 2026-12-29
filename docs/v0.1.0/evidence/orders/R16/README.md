# R16 — Explain the Mac connection timeout

**Agent:** fern
**Base:** `v0.1.0/integration` at `74bc06813a22d9621bff6064cdd80d203bbb1ddd`
**Work branch:** `v0.1.0/work/R16-explain-the-mac-connection-timeout`
**Code commit tested:** `b5c23655fde3b211f862fd2283b0fa0e3730397d`

## Result

- Corrected the fifth-trial attribution in
  `bench/v010/paired-timeout-macos-arm64.json`: it was **baseline**, not
  candidate. The raw key and every raw value are preserved; a new
  `attribution_correction` block records the alternating schedule and worker
  evidence. The earlier candidate fourth-pair failure in
  `bench/v010/macos-arm64.json` is preserved unchanged.
- Extended the driver with binary identity, server listener queue depth/limit,
  server endpoint socket states, client `TCP_INFO`, worker/thread count, phase,
  host load, and a 0.25 s handshake trace during a slow connect. Failure output
  is one JSON line with all required fields (proved by two controlled failures
  below). No Slime runtime/compiler code changed.
- Ran the required matrix on a Mac: five baseline-only repetitions; four-pair
  alternating comparisons at 256 and 4,095 readers back-to-back and spaced
  30 s; independent Python-only controls at both sizes and both spacings. All
  completed with complete echo, EOF, join, and fresh-connection counts. The
  5,000 ms timeout and 4,770 ms baseline delay did not reproduce on this Mac.
  Every probe saw listener queue depth 0 against the kernel limit 128.
- Demonstrated the macOS listen-queue external limit independently with no
  Slime code: `listen(1024)` is clamped to 128 (`kern.ipc.somaxconn=128`);
  filling the queue makes the next loopback connect stay `SYN_SENT` and time
  out with the listener alive. Through the same driver, the controlled
  queue-full server reproduces a 5,002 ms `SYN_SENT` connect timeout with queue
  depth 128/128 and 15 handshake-trace samples. This is a demonstrated external
  platform limit, not proof that the historical trace was queue-full; the
  historical trace did not record queue depth. Details and limitations below.

## Machine and tools

From `host-and-builds.json`:

- MacBookPro18,1, Apple M1 Pro, 10 logical CPUs, 32 GiB RAM.
- macOS 27.3 (build 26C60), Darwin 27.3.0 arm64.
- Rust 1.99.1, Cargo 1.99.1, Homebrew Clang 23.1.8, Homebrew LLD 23.1.8,
  Python 3.14.6.
- `kern.ipc.somaxconn=128`, `net.inet.tcp.msl=15000`,
  `net.inet.tcp.syncookie=1`, `net.inet.tcp.keepinit=75000`,
  `net.inet.ip.portrange=49152..65535`.
- The interactive agent shell had a hard `NOFILE` limit of 4,096. Benchmark and
  netstat commands were run as interactive `launchd` jobs (`ProcessType =
  Interactive`) with `ulimit -n 20000`. Lower-priority (`ProcessType` unset)
  launchd jobs were heavily starved under the host load and were not used for
  evidence.
- Host load average was 110–145 from other concurrent jobs for the whole
  matrix; every JSON sample records its own `load_average_before_run` /
  `load_average_after_run` (and the failure controls record `load_average`).
  Absolute timings are noisy; the timeout/no-timeout and state comparisons are
  the evidence.

## Binary identity and source revisions

| Item | Revision / SHA-256 | Size |
| --- | --- | --- |
| Baseline CLI | `4df2efce6a3bf2460334b7be55e4fafe5d6c7248` (`origin/v0.0.9/integration`), `slime 0.0.8` | `49c52a36…d65983` |
| Candidate CLI | `74bc0681` base, `slime 0.0.10` | `bcfe7194…b18ef3` |
| Baseline server | SHA-256 `957f173c61bfe9bfc5475d922baa7af1c2e3ee2a8326514fea01a4ec1e4c1204` | 86,768 B |
| Candidate server | SHA-256 `5285c09d167ca2110900a3135212c91bffcf6020676a2864d601b785b33bd501` | 86,880 B |
| `bench/v010/parked_readers.slime` | unchanged from base, SHA-256 `099171da…f7efdac` | — |
| `bench/v010/parked_readers.py` | code commit `b5c23655`, SHA-256 `8e7e8380…1baab6` | — |
| `bench/v010/loopback_control.py` | code commit `b5c23655`, SHA-256 `3ac3ad10…3a48e5c22` | — |

Baseline source `4df2efce` equals the README's `2b3e40cd` snapshot plus the
record guard and app lock-hash commits. Both server binaries were built with
`slime build bench/v010/parked_readers.slime --target native --release`, with
Clang 23.1.8 on `PATH`. Every raw sample carries its server binary SHA-256 and
size; `host-and-builds.json` has the CLI hashes, source hashes, and SHA-256 of
every raw evidence file.

Worker evidence separates the builds on this 10-CPU host: baseline codegen
creates a 4-worker pool (`slime_task_pool_create(4)`) so `parked_threads=6`
including main and I/O; candidate creates a default pool of 10 workers so
`parked_threads=12`. Every baseline sample has 6 threads and every candidate
sample has 12.

## Commands

Build baseline and candidate servers (from the worktree with `$CARGO_TARGET_DIR`
and a baseline target directory `$BASELINE_TARGET`):

```sh
cargo build --locked --release -p slime-cli
git archive 4df2efce6a3bf2460334b7be55e4fafe5d6c7248 | tar -xf - -C "$BASE_SRC"
cargo build --locked --release --manifest-path "$BASE_SRC/Cargo.toml" -p slime-cli
"$CARGO_TARGET_DIR/release/slime" build bench/v010/parked_readers.slime --target native --release --out "$CARGO_TARGET_DIR/v010-candidate"
"$BASELINE_TARGET/release/slime" build bench/v010/parked_readers.slime --target native --release --out "$CARGO_TARGET_DIR/v010-baseline"
```

Measurement commands (with `NOFILE` above the reader count; launchd wrapper as
described above):

```sh
# Five baseline-only repetitions, run as five fresh processes each
python3 bench/v010/parked_readers.py "$CARGO_TARGET_DIR/v010-baseline/parked_readers" --readers 4095 --label baseline
python3 bench/v010/parked_readers.py "$CARGO_TARGET_DIR/v010-baseline/parked_readers" --readers 256 --label baseline

# Four alternating pairs (8 runs) per size and spacing
python3 bench/v010/parked_readers.py "$CARGO_TARGET_DIR/v010-candidate/parked_readers" \
  --baseline "$CARGO_TARGET_DIR/v010-baseline/parked_readers" --readers 256 --pause 0
python3 bench/v010/parked_readers.py "$CARGO_TARGET_DIR/v010-candidate/parked_readers" \
  --baseline "$CARGO_TARGET_DIR/v010-baseline/parked_readers" --readers 256 --pause 30
python3 bench/v010/parked_readers.py "$CARGO_TARGET_DIR/v010-candidate/parked_readers" \
  --baseline "$CARGO_TARGET_DIR/v010-baseline/parked_readers" --readers 4095 --pause 0
python3 bench/v010/parked_readers.py "$CARGO_TARGET_DIR/v010-candidate/parked_readers" \
  --baseline "$CARGO_TARGET_DIR/v010-baseline/parked_readers" --readers 4095 --pause 30

# Independent Python-only controls (4 repetitions each)
python3 bench/v010/loopback_control.py --readers 256 --repetitions 4 --pause 0
python3 bench/v010/loopback_control.py --readers 256 --repetitions 4 --pause 30
python3 bench/v010/loopback_control.py --readers 4095 --repetitions 4 --pause 0
python3 bench/v010/loopback_control.py --readers 4095 --repetitions 4 --pause 30

# External-limit and failure-reporting controls
python3 docs/v0.1.0/evidence/orders/R16/queue_full_control.py > .../queue-full-control.json
python3 bench/v010/parked_readers.py docs/v0.1.0/evidence/orders/R16/queue-full-probe-control.py \
  --readers 1 --label queue-full-probe-control
python3 bench/v010/parked_readers.py docs/v0.1.0/evidence/orders/R16/withheld-greeting-control.py \
  --readers 1 --label withheld-greeting-control
```

The recorded runs also captured `netstat -an -p tcp` state counts immediately
before and after each session in `*-env.jsonl` (direct bash child of the
interactive launchd job; a `netstat` spawned by Python was privacy-filtered).
All commands exited 0 except the two intentional driver-failure controls and
the fake servers (exit 1 as designed).

## Attribution correction (raw traces preserved)

`bench/v010/paired-timeout-macos-arm64.json` originally labeled the fifth trial
`next_candidate_failure`. The driver runs `baseline, candidate` in pair 1,
`candidate, baseline` in pair 2, then reverses after every pair, so pair 3
starts with **baseline** (trial 5). The failure record has
`parked_threads=6` and `drained_rss_kib=70768`; baseline records have 6 threads
and 70,800–70,816 KiB retained, candidate records have 20 threads and
6,096–6,128 KiB. The raw key and values were left unchanged; the file now also
contains:

- `attribution_correction.corrected_build = "baseline"`
- `corrected_pair = 3`, `corrected_trial = 5`, `order_in_pair = "first"`
- the alternating-order, worker-count, and memory evidence above
- the limitation that the old record has no binary hash; attribution rests on
  schedule plus thread/RSS match.

`bench/v010/macos-arm64.json`'s earlier `incomplete` pair-4 candidate timeout is
kept unchanged. It likewise lacks binary identity, socket state, and queue
depth; those gaps are why the new driver records them.

## Measurements

All `parked_readers` samples have `outcome: ok`, server exit 0, and
`verified_echoes = verified_eofs = fresh_connections = readers + 3` and
`scope_joins = 1`:
- 4,095-reader runs: 4,098 echoes, 4,098 EOFs, 4,098 fresh connections, 1 join.
- 256-reader runs: 259 of each.

### Five baseline-only repetitions

| Readers | Runs | `park_ms` med (min–max) | `drain_ms` med | post-close connect ms med (min–max) | post-close total ms max | Threads | Parked / drained KiB |
| ---: | ---: | --- | ---: | --- | ---: | ---: | --- |
| 4,095 | 5 | 1,573.734 (992.988–3,575.378) | 367.172 | 0.426 (0.154–6.204) | 6.389 | 6 | 70,528–70,544 / 70,592–70,624 |
| 256 | 5 | 33.498 (15.100–71.661) | 1.963 | 0.128 (0.116–0.212) | 0.434 | 6 | 6,640–6,672 / 6,656–6,688 |

Raw: `baseline-only-4095.jsonl`, `baseline-only-256.jsonl`, with status and
environment snapshots in `-status.jsonl` / `-env.jsonl`.

### Matched alternating pairs (4 pairs = 8 runs each)

Every run succeeded. Medians of the post-close connect and park probes:

| Readers / spacing | Build | `park_ms` med | `probe_connect_ms` med | `before_close_ms` med | post-close connect ms med / max | post-close total ms med / max | Threads | Drained KiB |
| --- | --- | ---: | ---: | ---: | --- | --- | ---: | ---: |
| 256 back-to-back | baseline | 29.189 | 0.258 | 0.947 | 0.142 / 0.155 | 0.293 / 0.309 | 6 | 6,672–6,688 |
| 256 back-to-back | candidate | 18.431 | 0.214 | 0.180 | 0.224 / 0.244 | 0.555 / 0.627 | 12 | 2,832–2,880 |
| 256 spaced 30 s | baseline | 37.359 | 0.260 | 0.503 | 0.278 / 0.395 | 0.597 / 0.772 | 6 | 6,672–6,688 |
| 256 spaced 30 s | candidate | 35.187 | 0.252 | 0.607 | 0.210 / 0.682 | 0.488 / 1.329 | 12 | 2,736–2,864 |
| 4,095 back-to-back | baseline | 1,212.444 | 0.272 | 0.414 | 0.229 / 0.400 | 0.920 / 1.228 | 6 | 70,592–70,640 |
| 4,095 back-to-back | candidate | 649.181 | 0.226 | 1.820 | 1.381 / **14.142** | 9.723 / **20.580** | 12 | 5,680–5,696 |
| 4,095 spaced 30 s | baseline | 1,277.199 | 0.256 | 0.556 | 0.167 / 0.504 | 1.269 / 3.196 | 6 | 70,592–70,624 |
| 4,095 spaced 30 s | candidate | 364.358 | 0.165 | 0.534 | 0.386 / 1.579 | 0.736 / 3.220 | 12 | 5,680–5,696 |

The single 14.142 ms candidate outlier was trial 2 (candidate, pair 1) of
`paired-4095-back-to-back.jsonl`; trial 7 had 0.335 ms connect but 20.580 ms
total post-close probe. Both succeeded, with queue depth 0/128 and all 4,098
echoes/EOFs. Candidate retained memory is about 92% lower than baseline at
4,095 readers (5,696 vs 70,608 KiB), and candidate parks/drains faster. All
probe records in all paired files have
`*_listen_queue = {"state":"LISTEN","queue_depth":0,"incomplete_queue_depth":0,"queue_limit":128}`
and baseline/candidate SHA-256 values match the table above.

### Independent Python-only controls

All four strata verified every connection and EOF (`verified_eofs =
fresh_connections = clients + 3`), with `ESTABLISHED` after each connect and
queue depth 0 against limit 128:

| Readers / spacing | Reps | parked connect med | before-close connect med | post-close connect med (min–max) | `client_close_ms` med |
| --- | ---: | ---: | ---: | --- | ---: |
| 256 back-to-back | 4 | 0.102 | 0.106 | 0.290 (0.150–2.294) | 0.589 |
| 256 spaced 30 s | 4 | 0.177 | 0.218 | 1.844 (0.258–2.553) | 0.744 |
| 4,095 back-to-back | 4 | 0.179 | 0.196 | 1.715 (0.611–2.192) | 13.928 |
| 4,095 spaced 30 s | 4 | 0.223 | 0.148 | 3.675 (1.531–4.966) | 13.569 |

This independent control reproduces the post-close loopback connect delay
(up to 4.966 ms, versus 0.14–0.26 ms before close) with no Slime code. It did
not reproduce a multi-second timeout.

### External state observations

`netstat -an -p tcp` counts around sessions (`*-env.jsonl`) show TIME_WAIT
accumulating about one entry per reader/probe and draining on the 30 s pause:

- Baseline-only 4,095 (5 back-to-back runs): 1,354 → 21,799 TIME_WAIT.
- Paired 4,095 back-to-back: 523 → 33,307 TIME_WAIT in 10 s.
- Paired 4,095 spaced: 37,563 → 8,198 after the pauses.
- Controls 4,095 back-to-back: 301 → 16,677 TIME_WAIT.

The 21 Slime 4,095 runs (5 baseline-only + 8 paired back-to-back + 8 paired
spaced) and the 8 control 4,095 runs all succeeded; no 5,000 ms timeout
occurred even with 33,307 host TIME_WAIT entries.

## Controlled failure reporting and external listen-queue limit

- `queue_full_control.py` → `queue-full-control.json`: one unprivileged Python
  listener with `listen(1024)`. Attempts 1–128 connect (`ESTABLISHED`), queue
  depth reaches `queue_limit=128`; attempts 129 and 130 stay `SYN_SENT` and
  time out at 0.2 s with the listener alive (`LISTEN`, queue depth 128/128).
  This proves the macOS kernel limit independent of Slime
  (`kern.ipc.somaxconn=128` clamps the backlog).
- `queue-full-probe-control.py` → `driver-connect-failure-control.jsonl`: the
  fake server fills its own queue before the post-close probe. The real driver
  reports one JSON failure line: `outcome=failed`, `probe=after_close`,
  `phase=connect`, `error=timed out`, `elapsed_ms=5002.116`,
  `tcp_state=SYN_SENT`, client `tcp_info` (RTO rising 120 → 1920 ms),
  `listen_queue={state:LISTEN, queue_depth:128, queue_limit:128}`,
  `server_endpoint_states={LISTEN:1}`, `server_running=true`,
  `server_threads=1`, binary SHA-256, reused_port false, and 15
  `handshake_trace` samples from 297 ms to 4,931 ms (client `SYN_SENT`, queue
  128/128, live server).
- `withheld-greeting-control.py` → `driver-failure-control.jsonl`: the queue is
  empty and the server withholds the post-close greeting. The driver reports
  `probe=after_close`, `phase=greeting`, `elapsed_ms=5002.360`,
  `tcp_state=ESTABLISHED`, `listen_queue` depth 0/limit 128, live server,
  threads 1, binary SHA-256, and `handshake_trace=[]`. This distinguishes the
  greeting phase/timeout from the connect/SYN_SENT timeout.

Exact limitation: the 5,002 ms timeout above required a deliberately full
listen queue (128 unaccepted connections). Every real Slime probe and every
Python control probe in this run recorded queue depth 0 against limit 128, so
the queue-full mechanism cannot explain the historical 5 s failure and is not
claimed as its cause. The historical failure's raw trace has no queue depth or
binary hash.

## Scorecard rows

- **A01 (correctness):** fifth-trial attribution corrected to baseline using
  independent alternating-order and worker/memory evidence; every required
  comparison succeeded with complete output; two failure controls prove phase,
  socket state, queue depth, worker count, and binary identity are reported.
  No unresolved failure in this matrix; historical timeout cause remains
  unreproduced.
- **A06 (high fan-out):** 4,095 real TCP readers verified (4,098 echoes, EOFs,
  fresh connections, one join, clean exit) with queue depth 0/128 in every
  probe. At 4,095 readers candidate retained 5,696 KiB vs parked 71,072 KiB;
  baseline retained 70,608 KiB vs parked 70,540 KiB. Repeatable across
  back-to-back, spaced, and baseline-only runs; no memory growth after join.
- **A05 / A08:** clean scope joins and process exits in all runs; no queued task
  or HTTP/store workload measured here. **A02 / A04 / A13 / A16 / A17:** no
  compiler, runtime, library, editor, or packaging file changed in this order;
  all stricter inherited limits and tests are preserved untouched. Rows not
  measured here are not claimed as passed by this evidence.

## What remains not true / open

- **Linux comparison not run on this Mac-only session.** Both scripts carry
  Linux paths (`/proc/net/tcp` states, `TCP_INFO` mapping, thread count via
  `ps`), but no Linux runner was available here. Run the same paired and
  baseline-only commands on the Linux host; on Linux `netstat`/`ss` and the
  kernel listener queue should be checked there before treating the queue
  depth observation as Linux evidence.
- **The exact historical 5,000 ms timeout and 4,770 ms baseline delay did not
  reproduce** on this MacBookPro18,1 (Apple M1 Pro, macOS 27.3 build 26C60).
  The historical host/toolchain was an Apple M5 Max with macOS 27.3.1,
  Rust 1.100.1, Python 3.15.3 (Clang 23.1.8 shared). The historical event
  remains an external/unreproduced platform condition; the earlier candidate
  fourth-pair failure in `macos-arm64.json` also remains unexplained. No
  Slime regression fix was made because no failure reproduced after correcting
  the baseline attribution and because no Slime runtime change is implicated:
  the Slime network runtime code is identical between the baseline and
  candidate source, and `SYN_SENT` with the server process alive and queue
  empty is kernel-side.
- Server-side half-open SYN-cache entries are not exposed by macOS
  `proc_pidfdinfo`/`pcblist` to an unprivileged process; the handshake trace
  therefore shows client `TCP_INFO`/`tcpi_rto` and server listener queue state,
  not raw SYN packets (BPF capture requires root).
- The host was heavily loaded (load average 110–145) from other concurrent
  jobs during every measurement. Timings are not a quiet-machine performance
  comparison; they are used for the timeout-state and regression evidence. Raw
  samples include per-run load averages.

## Evidence files

- `host-and-builds.json` — host, sysctl, toolchain, commits, binary/source/file
  SHA-256s.
- `baseline-only-{256,4095}{,-env,-status}.jsonl` — five repetitions each.
- `paired-{256,4095}-{back-to-back,spaced-30s}{,-env}.jsonl` — four pairs each.
- `control-{256,4095}-{back-to-back,spaced-30s}{,-env}.jsonl` — four runs each.
- `queue_full_control.py` / `queue-full-control.json` — external listen-queue
  limit.
- `queue-full-probe-control.py` / `driver-connect-failure-control.jsonl` —
  controlled `SYN_SENT` timeout through the driver.
- `withheld-greeting-control.py` / `driver-failure-control.jsonl` — controlled
  greeting-phase failure through the driver.
- `bench/v010/paired-timeout-macos-arm64.json` — preserved raw trace plus
  `attribution_correction`.
- `bench/v010/parked_readers.py`, `bench/v010/loopback_control.py`,
  `bench/v010/README.md` — updated diagnostics and documentation.
