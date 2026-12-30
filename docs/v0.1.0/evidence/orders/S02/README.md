# S02 evidence — Bring parked waits to the VM

## Result

S02 replaces `slime-vm`'s `E0426` refusal on parked waits with an explicit
cooperative scheduler, pin-free compact continuations, wait sets, virtual time,
deterministic cancellation, lowest-task-id trap selection, deadlock reporting,
and reproducible seeded schedules (`TaskSchedule::seeded` / `from_history`).
Because `slime-wasm` embeds `slime-vm` directly without depending on
`slime-tasks`, the browser host reuses the exact same semantics. Freestanding
`wasm32` executables emitted by `slime-llvm/src/ops/module.rs` intentionally
keep `E0426` until S04 adds growable frames there.

Key changes:

- `docs/v0.0.10-runtime.md`: added the normative "Compact parked-task frame
  layout" (`CompactTaskHeader` <= 64 B, dense live-only `CompactFrameBuf`,
  lazy `CompactCold`) and updated "What runs where" for `slime-vm`/`slime-wasm`
  vs freestanding `wasm32`.
- `crates/slime-tasks/src/frame.rs`, `crates/slime-tasks/src/lib.rs`: added
  shared contract constants (`PARKED_FRAME_BUDGET_BYTES = 1024`,
  `PARKED_FRAME_HEADER_BYTES = 64`), `ParkedWaitKind` (`0..=8`), and
  `TaskFrame::approx_total_bytes()`.
- `crates/slime-vm/src/conc/parked.rs`: compact pin-free continuation snapshot
  (`CompactTaskHeader` compile-time asserted <= 64 B, measured `40 B`),
  `CompactFrameBuf` encoding live locals only with inline `Span`, `u64`
  invocation, multi-step `RefTarget::{Local,Heap,Temp}`, `Slice`,
  `Vec2/3/4/Mat4`, and bounded recursive `Struct`/`Enum`/`Tuple`/`Array`
  (<= 32 elems, depth <= 4), lazy `CompactCold` (`Box<[Value]>` /
  `Box<[Place]>`), `CompactRef`, boxed `NetWaitArgs`/`SocketArgs`/`SlotArgs`,
  `LockWithGuard` (compact `caller_dst_local` + optional spill), and
  `VmParkedBytesReport`.
- `crates/slime-vm/src/conc/scheduler.rs`: cactus-stack VM scheduler preserving
  invariant `RefTarget::Local { frame }` indices via `base_depth`/`top_depth`,
  `DEFAULT_YIELD_QUANTUM = 256` (yields only when another task is runnable),
  explicit wait sets (`ChanRecv`, `ChanSend`, `Lock`, `Socket`, `NetWait`,
  `Slot`, `Join`), exact contract linearization order, FIFO ticket locks with
  same-task re-entrancy still trapping `Panic (5)`, `Lock.with` guard unwind,
  zero `std::thread::sleep` in `slime-vm`, virtual clock jumps to earliest
  deadline, cooperative `RealOs` waits via `wait_external_event`, reverse
  `@on_cancel` unwind + unstarted `discard`, lowest-task-id trap selection,
  and structured deadlock reporting.
- `crates/slime-vm/src/caps.rs`, `crates/slime-cli/src/cap_providers.rs`,
  `crates/slime-cli/src/commands/test/mod.rs`: added 5 default capability hooks
  (`clock_now_ns`, `is_virtual_clock`, `advance_virtual_clock_to`,
  `try_call_net_in_task`, `wait_external_event`) without making implicit
  `Clock.now_ns` calls against strict replay providers.
- `crates/slime-vm/src/task_schedule.rs`: added `TaskSchedule::seeded(seed)`
  (SplitMix64) and `TaskSchedule::from_history(history)` while keeping
  `TaskSchedule::default()` / `advance()` / `history()` compatible with
  `slime-replay` and `slime-wasm/tests/task_orders.mjs`.
- `crates/slime-vm/src/vm.rs`, `calls/invoke.rs`, `calls/statements.rs`,
  `conc/intrinsics.rs`, `conc/tasks.rs`, `conc/mod.rs`, `lib.rs`: removed
  `parked_task_error()`, wired all channel/lock/net/scope/spawn intrinsics to
  the scheduler, upgraded atomic read-modify-write intrinsics to
  `Ordering::SeqCst`, and added cooperative `Net.*` socket parking.
- Expectations updated from VM `E0426` to full execution (preserving
  freestanding `wasm32` `E0426`):
  `crates/slime-vm/src/vm/tests.rs`, `crates/slime-vm/tests/preflight.rs`,
  `crates/slime-cli/tests/contracts_v007_sync.rs`,
  `bench/v008/conformance/channels.py`,
  `bench/v008/conformance/channels_audit.py`,
  `bench/v008/semantics/run.mjs`,
  `bench/v008/verify/semantic_evidence.py`,
  `formal/semantics/h04_providers.py`,
  `formal/semantics/tests/test_library.py`.
- New tests:
  - `crates/slime-vm/tests/s02_parked_waits.rs` (11 tests)
  - `crates/slime-vm/src/conc/parked.rs` `#[cfg(test)]` (2 round-trip tests)
  - `crates/slime-lower/tests/s02_vm_parity.rs` (4 tests)
  - `crates/slime-cli/tests/s02_loopback_and_cli.rs` (2 tests)
  - `crates/slime-wasm/src/lib.rs` `runs_parked_waits_without_e0426`

No `Cargo.toml` or `Cargo.lock` files were modified; `slime-vm` still does not
depend on `slime-tasks`, and zero `async` annotations were added to user code.

## Revisions

- Started from `origin/v0.1.0/integration` at
  `1a45942b` (merged `9ce090ad`, then `1c110baa` PR #64 `std-prune`, then
  `269381296a44540aa5ebfa4e60fde3bd742a5610` PR #65 `T01`).
- Failing baseline proof commit: `f5700b51c86d0c908026614c6e75b97cbb43f1da`
  (`S02: add failing baseline proof for VM parked waits`).
- Integration merge commit (includes `T01`):
  `a86b31c6e48daf81c124f2becbbe499175a5c0db`.
- S02 implementation and test commit (Round 1):
  `34d2510ba12899963bdf5f2e89f55105cebb40fd`; Round 1 evidence commit
  `c926b6dbf221761b36bf7648677dfdc00df2cc2a` (PR #69, returned in board #195).
- Integration merges for Round 2: `origin/v0.1.0/integration` `438dbda7`
  (`T08`) at `a634fd6f`, then `250534ebdc8f4b6430e7fb16041df12ec39e3906`
  (PR #66).
- Round 2 review-fix commit: `be702b78e4b7ca649e026998f5c56d2b6b7f7a36`
  (`S02: fix review defects in nested frame save, on_cancel, Net.wait, fairness, and Socket bytes`).
- Evidence commit updates only `docs/v0.1.0/evidence/orders/S02/README.md` on
  top of `be702b78e4b7ca649e026998f5c56d2b6b7f7a36`.

## Machine and toolchain

- Host: macOS `27.3.1` (`26C91`), Darwin `27.3.0`, `arm64`, Apple M5 Max,
  128 GiB RAM (`137438953472` bytes).
- Toolchain: `rustc 1.100.1 (20ddd0171 2026-11-25)`,
  `cargo 1.100.1 (3acc79c0c 2026-11-05)`, Node `v26.15.1`, Homebrew Python 3.15
  (used for `formal/semantics/tests/test_library.py` which uses `kw_only`).
- Note: local `rust-objcopy` on this toolchain emits a benign
  `libLLVM.dylib` stripping warning on test/binary links.
- Note: `crates/slime-wasm/Cargo.lock` has pre-existing drift (`slime-mir` dep
  entry) on `v0.1.0/integration`, so `slime-wasm` commands ran with `--offline`
  and `git checkout -- crates/slime-wasm/Cargo.lock` kept the lockfile untouched.

## Baseline proof (failing vs passing control on `9ce090ad`)

At commit `f5700b51` on unmodified `slime-vm` (`9ce090ad`):

- Passing control: `control_non_parking_tasks_return_42` — **ok** (`Value::U64(42)`).
- Failing baseline (4/4 failed with `[E0426]`):
  - `refill_two_slot_parked_recv_and_send_wait_returns_42` — FAILED (`E0426`).
  - `contended_lock_parks_other_task_while_same_task_traps` — FAILED (`E0426`).
  - `virtual_deadline_60s_times_out_without_host_sleep` — FAILED (`E0426`).
  - `internal_channel_deadlock_is_reported` — FAILED (`E0426`).

## Parked-task frame byte measurements (post-fix `34d2510b`)

Target ceiling from `S02.md` raised bar: `<= 1,024 B` per waiting task
(`CompactTaskHeader <= 64 B`, measured `40 B`).

### `slime-vm` (shared by `slime-wasm`)

| Wait kind | Header | Raw MIR test (`s02_parked_waits`) | Lowered Slime (`s02_vm_parity`) |
| --- | ---: | ---: | ---: |
| `ChanRecv` | 40 B | 189 B | 426 B (2 frames + `LockWithGuard` inside `spawn { lk.with { ch.recv_wait } }`) |
| `ChanSend` | 40 B | 178 B | — |
| `Lock` | 40 B | 178 B | 252 B |
| `Slot` | 40 B | 210 B | — |
| `Join` | 40 B | 178–189 B | 239 B |
| `Socket` | 40 B | 627 B | — |
| `NetWait` | 40 B | 644 B | — |

Pre-optimization measurements hit `NetWait = 1,140 B` (raw MIR) and
`ChanRecv = 1,221 B` (lowered Slime `spawn { lk.with { ch.recv_wait } }`).
Introducing `CompactRef`, boxed `NetWaitArgs`/`SocketArgs`/`SlotArgs`,
inline `Span`/`invocation`/`RefStep`/small aggregates, `Box<[Value]>`/
`Box<[Place]>` `CompactCold`, and `Option<Box<[LockWithGuard]>>` reduced
them to `644 B` and `426 B` respectively (all well below `1,024 B`).

Accounting note: `approx_parked_bytes()` sums `CompactTaskHeader` (`40 B`) +
`CompactFrameBuf` bytes + cold heap (including nested `Vec`s in spilled
values) + `WaitState` + `WaitOutcome` + `SocketArgs::call_args` nested
`Value` heap bytes (e.g. `socket_wait_bytes_with_128_u32_buf = 44,002 B` vs
`21,504 B` array floor) + `LockWithGuard` + `PendingStart`. It excludes Rust
`VmTask` struct, `BTreeMap` task/scope/timer entries, and `Chan::send_waiters`
overhead; S04 owns the full million-task 1 GB RSS measurement across every
engine.

### `slime-tasks` (Rust task pool reference)

- `tasks_suite::hundred_thousand_parked_tasks_under_200mb`:
  `100,000 parked tasks approx_task_bytes = 9600000 B (9.16 MiB)` (`96 B/task`).
- `TaskFrame::approx_total_bytes()` was added in `crates/slime-tasks/src/frame.rs`
  alongside the shared `PARKED_FRAME_BUDGET_BYTES = 1024` /
  `PARKED_FRAME_HEADER_BYTES = 64` / `ParkedWaitKind` contract definitions.

## Commands and observed results

All Rust commands used:

```sh
export PATH="/Users/rcourson/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
```

### 1. Workspace clippy

```sh
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Observed: exit `0`, zero warnings across the workspace (prior to final
2-line test-only edit in `crates/slime-lower/tests/s02_vm_parity.rs` to accept
both serialized multi-threaded JIT lock orders `4212 | 4221`).

### 2. VM unit and parked-wait suites

```sh
cargo test --locked -p slime-vm --lib --test s02_parked_waits -- --nocapture
```

Observed: `slime-vm` `--lib` `6 passed; 0 failed` (including compact frame
bit-exact round-trip for scalars, `-0.0`, NaN, `Vec2`/`Vec3`/`Vec4`,
`Struct`, `Enum`, `Tuple`, `Slice`, multi-step refs, inline `Span`, `u64`
invocation, and cold spill path). `s02_parked_waits` `11 passed; 0 failed`
(`0.00s`), including:

- `control_non_parking_tasks_return_42`
- `refill_two_slot_parked_recv_and_send_wait_returns_42` (`Value::U64(42)`)
- `contended_lock_parks_other_task_while_same_task_traps`
- `virtual_deadline_60s_times_out_without_host_sleep` (`caps.0 == 60_000_000_000`, `< 500 ms` elapsed)
- `internal_channel_deadlock_is_reported`
- `committed_handoff_survives_cancellation_and_lowest_task_id_trap_wins` (`Value::U64(1177)`)
- `fifo_lock_ticket_order_and_parked_frame_budget_under_1kb` (`Value::U64(123)`)
- `net_wait_virtual_deadline_completes_without_host_sleep` (`Value::U32(3)`, `caps.0 == 60_000_000_000`, `< 500 ms`)
- `chan_send_slot_and_socket_bytes_are_measured_under_1kb` (`ChanSend=178 B`, `Slot=210 B`, `Socket=627 B`, `Join=189 B`)
- `seeded_schedule_produces_distinct_orders_and_replays_identically` (`>= 3` distinct orders, exact same-seed and `from_history` replay)
- `cancelled_parked_waiters_run_on_cancel_in_reverse_order_and_discard_unstarted` (`Value::U64(5321)`)

Full `slime-vm` crate test run (prior to the clippy-only refactor):

```sh
cargo test --locked -p slime-vm
```

Observed: exit `0` across `--lib`, `gpu_oracle`, `preflight`, `ref_table_model`,
`s02_parked_waits`, `task_identity`, and `vm_tests`.

### 3. Lowered Slime VM/JIT/native parity and audit reproductions

```sh
cargo test --locked -p slime-lower --test s02_vm_parity -- --nocapture
cargo test --locked -p slime-lower --test task_orders --test task_borrow_failure --test r09_capture_lifetime -- --nocapture
```

Observed:

- `s02_vm_parity`: `4 passed; 0 failed` (`0.15s`):
  - `audit_repros_refill_forever_and_controls_return_42_in_vm_and_jit`
    (`control.slime`, `refill.slime`, `controlforever.slime`, `forever.slime`
    all print `42\n` in both VM and Cranelift JIT with zero leaks).
  - `seeded_vm_schedule_replays_refill_deterministically_across_seeds`
    (5 seeds replay identically and match `TaskSchedule::from_history`).
  - `rendezvous_channel_and_lock_with_parking_match_across_vm_and_jit`
    (deterministic VM `4212`, multi-threaded JIT `4212 | 4221`; `ChanRecv=426 B`,
    `Lock=252 B`, `Join=239 B`).
  - `corrected_loopback_http_programs_match_across_vm_jit_and_native` (compiles
    and verifies both two-task HTTP loopback sources under S01 `@linear`/`Sync`
    rules; executed across all three backends in `s02_loopback_and_cli`).
- `r09_capture_lifetime`: `4 passed; 0 failed` (`0.06s`).
- `task_borrow_failure`: `8 passed; 0 failed` (`1.31s`).
- `task_orders`: `3 passed; 0 failed` (`0.01s`).

### 4. CLI end-to-end suites

```sh
cargo test --locked -p slime-cli --test s02_loopback_and_cli --test contracts_v007_sync --test r09_task_admission --test r09_task_graphs -- --nocapture
cargo test --locked -p slime-cli --test t11_t12_host_e2e -- --nocapture
```

Observed:

- `s02_loopback_and_cli`: `2 passed; 0 failed` (`3.17s`): all 4 audit repros
  (`control`, `refill`, `controlforever`, `forever`) return `42\n` with zero
  `E0426` on `--backend vm`, `jit`, and `native`; both corrected loopback HTTP
  programs (`07_web_page` and `39_http_loopback` patterns) print exact HTML /
  `{"ok":true}` across `--backend vm`, `jit`, and `native` with
  `--grant-net loopback`.
- `contracts_v007_sync`: `4 passed; 0 failed` (`17.15s`; VM executes parked
  channel contracts while freestanding `wasm32` still refuses with `E0426`).
- `r09_task_admission`: `16 passed; 0 failed` (`3.66s`).
- `r09_task_graphs`: `1 passed; 0 failed` (`18.67s`).
- `t11_t12_host_e2e`: `2 passed; 0 failed` (`2.99s`).

### 5. `slime-tasks` suite

```sh
cargo test --locked -p slime-tasks --test s01_runtime --test tasks_suite -- --nocapture
```

Observed: `s01_runtime` `5 passed; 0 failed` (`0.01s`); `tasks_suite`
`10 passed; 0 failed` (`19.51s`), `100,000 parked tasks approx_task_bytes = 9600000 B (9.16 MiB)`.

### 6. Browser host (`slime-wasm`)

```sh
cargo test --offline --manifest-path crates/slime-wasm/Cargo.toml -- --nocapture
cargo build --offline --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown --release
git checkout -- crates/slime-wasm/Cargo.lock
node crates/slime-wasm/tests/node_smoke.mjs
```

Observed:

- `slime-wasm` unit tests: `11 passed; 0 failed` (`0.02s`), including
  `runs_parked_waits_without_e0426` (`forever.slime` prints `42\n`,
  `Chan.rendezvous` + `Lock.with` returns `42`, zero `E0426`).
- `node_smoke.mjs` (includes `task_orders.mjs` and `clock_replay.mjs`):
  `PASS slime_wasm.wasm (8655540 B raw / 2161720 B gz-9): engine checks and automatic release order passed.`
- Direct Node execution of `docs/v0.1.0/evidence/0.0.10/forever.slime` via
  `site/engine.mjs` against `slime_wasm.wasm`:
  `wasm forever.slime ok: 42 steps: 59`.

### 7. Channel conformance, semantics oracle, and formal provider table

```sh
cargo build --locked -p slime-cli
python3 bench/v008/conformance/channels.py --slime target/debug/slime --out "$SCRATCH/channels64"
python3 bench/v008/conformance/channels_audit.py --slime target/debug/slime --out "$SCRATCH/channels64" --self-test
node bench/v008/semantics/run.mjs target/debug/slime "$SCRATCH/semantics"
python3 -m unittest formal/semantics/tests/test_library.py
```

Observed:

- `channels.py`: `Passed 64 channel cases across seven executions and explicit Wasm refusal.`
- `channels_audit.py --self-test`: `Verified 448 channel observations and parked Wasm refusal` / `Channel evidence tamper controls passed`.
- `semantics/run.mjs`: `PASS 33 sources 109 checks af5236e035673cd0934ee4b76ab505ccc6ccaf52e132e3c661d9b5f0bf747630`.
- `formal/semantics/tests/test_library.py`: `Ran 6 tests in 0.001s` — `OK`
  (VM `library.op.408`/`409` now `"works"`, freestanding `wasm` stays
  `"refused:E0426"`).

### 8. Docs, plan integrity, and whitespace

```sh
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed:

- `check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify`: `Nothing was dropped or reworded since origin/v0.1.0/integration.` / `Valid plan with 177 work orders, 45 gates and 28 inherited tickets.` / `427 source items traced, none left over.`
- `git diff --check`: clean.

### 9. Round 2 review fixes (`be702b78`, addressing board #195)

All 6 defects and 4 minor cleanups from independent review (`#195`) were fixed:

1. `save_frames_between` (`scheduler.rs`): only splits/saves when
   `self.frames.len() > base` (and `suspend_current` / quantum-yield check
   `self.frames.len() > base`), preventing empty-slice overwrites of already
   parked nested task frames.
2. `complete_scope_joiners` (`scheduler.rs`): runs scope `@on_cancel` cleanups
   when `(trap_rc != 0 || scope.cancelled) && !scope.cleanups_run`, so outer
   traps execute nested scope cleanups even when inner `traps` is empty.
3. `Net.wait` race loser re-registration (`scheduler.rs`): re-inserts `tid`
   into `chan_net_waiters[nw.chan]` when `poll_net_wait_once` returns
   `Ok(None)` with `nw.chan_open && nw.chan != 0`, and calls
   `notify_chan_activity(chan_id)` in `promote_chan_sender`.
4. `Net.wait` on rendezvous channel (`scheduler.rs`): calls
   `notify_chan_activity(chan)` when `ChanSendWait` parks in `send_waiters`
   (matching `ChanSend`/`ChanTrySendOwned`, which never park on `cap == 0`
   and already notify on buffered push).
5. Fairness after quantum yield (`scheduler.rs`): `VmScheduler::quantum_yielded`
   rotates across all depths after a 256-step quantum yield so spinning nested
   children cannot starve shallower senders, while preserving deepest-scope
   priority and `TaskSchedule` histories when no task yields.
6. `SocketArgs` nested buffer accounting (`parked.rs`): `WaitState::approx_heap_bytes`
   recurses `approx_value_heap_bytes` over `args.call_args`.
7. Minor cleanups: checked `u16::try_from` conversions in
   `CompactFrameBuf::encode`, removed unused `WaitPayload::Timer` and its dead
   match arm, looped past stale front waiters in `try_handoff_chan_recv`, and
   checked buffered/rendezvous channel items before `cancelled` in `Net.wait`
   (matching `docs/v0.0.10-runtime.md:221-223, 239-245` and `reference.rs:1404-1429`
   per `#199`).

Added 5 regression tests in `crates/slime-vm/tests/s02_parked_waits.rs`
(`outer_trap_preserves_nested_parked_frame_and_runs_nested_on_cancel`,
`net_wait_race_loser_stays_registered_for_second_send`,
`net_wait_on_rendezvous_channel_pairs_with_send_wait`,
`nested_spinning_child_does_not_starve_outer_sender`,
`socket_wait_bytes_count_nested_write_buffer_vec`) and re-ran:

```sh
cargo test --locked -p slime-vm
cargo test --locked -p slime-lower --test s02_vm_parity --test task_orders --test task_borrow_failure --test r09_capture_lifetime -- --nocapture
cargo test --locked -p slime-cli --test s02_loopback_and_cli --test r09_task_admission -- --nocapture
cargo clippy --locked -p slime-vm -p slime-lower -p slime-cli --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

Observed (prior to merging PR #66 `250534eb`, which touches zero S02 files):

- `slime-vm`: `--lib` `6/6`, `gpu_oracle` `5/5`, `preflight` `1/1`,
  `ref_table_model` `2/2`, `s02_parked_waits` `16/16` (`0.00s`,
  `socket_wait_bytes_with_128_u32_buf = 44002 B (floor=21504 B)`),
  `task_identity` `1/1`, `vm_tests` `5/5`.
- `slime-lower`: `r09_capture_lifetime` `4/4`, `s02_vm_parity` `4/4`
  (`ChanRecv=426 B`, `Lock=252 B`, `Join=239 B`), `task_borrow_failure` `8/8`,
  `task_orders` `3/3`.
- `slime-cli`: `r09_task_admission` `16/16`, `s02_loopback_and_cli` `2/2`.
- `clippy -p slime-vm -p slime-lower -p slime-cli --all-targets -- -D warnings`:
  exit `0`, zero warnings.
- `check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`.
- `swarm.py verify --against origin/v0.1.0/integration`: clean.
- `git diff --check`: clean.

## Applicable scorecard rows

| Row | Status for S02 | Notes |
| --- | --- | --- |
| A01 | Partial (VM scope green) | Zero known wrong results, hangs, leaks, or `E0426` on supported VM/`slime-wasm` parked waits; `refill.slime`, `forever.slime`, and corrected loopback HTTP programs match VM/JIT/native; full corpus belongs to Q01/A03. |
| A05 | Partial (VM scope green) | Single-thread cooperative VM progresses parked siblings across channels, locks, timers, sockets, slots, and nested joins; `r09_task_admission` (16/16), `r09_task_graphs`, `task_orders` (3/3), and `channels.py` (64/64) pass. Multi-worker 200k-item / 40k-reset endurance remains under S03/S06. |
| A06 | Partial (layout + model green) | Compact `40 B` header and `178–644 B` per parked wait on VM (`<= 1,024 B` budget), `96 B/task` on `slime-tasks` 100k model (`9.16 MiB < 200 MiB`). Native 100k/500k real task RSS and 1M-task proof belong to S04/S06. |
| A09 | Partial (VM replay green) | `TaskSchedule::seeded(seed)` and `from_history(...)` reproduce exact histories across runs; `task_orders.mjs` and `clock_replay.mjs` pass in `slime_wasm.wasm`. Throughput/verdict p95 belongs to T02/T03. |
| A02, A03, A07, A08, A19, A22 | Out of scope for S02 | Ownership checker/100k edits (L02/A02), 100k conformance (T08/A03), durable W5 service/Shop/peers/7,200 s soak (S05/S06/A07/A08/A19/A22). |

## Costs and remaining risks

- Non-tasking VM executions pay one `Option<Box<VmScheduler>>` field (`8 B`,
  zero allocation) and no new `Cargo.toml` dependencies.
- `crates/slime-vm/src/conc/scheduler.rs` runs single-threaded cooperative
  execution on `slime-vm` and `slime-wasm`. Multi-threaded OS reactor work
  belongs to S03.
- Freestanding `wasm32` executables emitted by `slime-llvm` still refuse
  `Chan.recv_wait` / `Chan.send_wait` with `E0426` until S04 adds growable
  frames.
- `slime-wasm` `run_json` leaves ungranted `Clock` calls refused under
  `NullCapabilities` (so `refill.slime` uses `Clock` via `ClockTape` replay in
  the browser host rather than silently granting a host clock).
- `approx_parked_bytes()` measures the logical continuation/wait state and
  cold buffers, excluding `VmTask` struct and `HashMap` bucket overhead; S04
  owns the measured 1M-task 1 GB RSS campaign.
- Verified on macOS ARM64 only; Linux x86-64 / Windows / browser-DOM checks
  remain for independent review and later qualification.
- `bench/v010/failure-corpus/` was not modified (frozen corpus).
