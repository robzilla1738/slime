# S01 evidence — Define task semantics once

## Result

S01 defines the task contract in `docs/v0.0.10-runtime.md` and makes it
executable in two new reference modules plus focused controls:

- `crates/slime-tasks/src/reference.rs`: bounded reference state machine
  (`MAX_TASKS=8`, `MAX_SCOPES=4`, `MAX_CHANNELS=4`, `MAX_LOCKS=2`,
  `MAX_CHANNEL_CAPACITY=3`, `MAX_TRACE=24`, default exploration caps 48
  steps / 8,192 states) with exhaustive `explore`, `classify`, and
  deterministic child-failure selection by lowest task id.
- `crates/slime-tasks/src/transfer.rs`: type-only `Send`/`Sync` classifier
  with field-path refusals, covering owned values, borrowed captures,
  erased closures, providers, foreign handles, device submissions, foreign
  callbacks, Web worker endpoints and GPU buffers.
- `crates/slime-tasks/src/scheduler.rs`: scope traps are recorded by task id
  and `join_all` selects the lowest id, matching the documented
  deterministic failure rule.
- `crates/slime-check/src/t12.rs`, `transfer.rs`, `checker/expr.rs`:
  structured field-path reasons (`field ... of ...`); stored `Fn`/`FnMut`/
  `FnOnce` closures and erased trait objects refused at task boundaries;
  provider state checked `Send+Sync` when a `with` scope spawns tasks;
  `tasks`/`par for` refused in GPU shaders and functions holding `gpu_buf`
  (`E0331`); synchronized interior-mutability handles (`Atomic*`, `Chan`,
  `Lock`, `Shared`) no longer falsely conflict with their own sibling task
  captures (e.g. `AtomicBool.swap`).
- Tests added:
  `crates/slime-tasks/tests/s01_reference.rs` (12),
  `s01_runtime.rs` (5),
  `s01_transfer_matrix.rs` (4),
  `crates/slime-check/tests/s01_task_semantics.rs` (4; 211 type/pattern
  programs + 1,600 pair programs generated),
  `crates/slime-pkg/tests/s01_package_transfer.rs` (2 cross-package tests).

Revisions:

- Started from integration `d0ce97ef9bfe68acb91a0d9e3e14364141cba567`.
- Code commit: `f9c6e9e91176f216248f7d40bdb4b56d2bb5ec24`
  (`S01: define task semantics and bounded reference model`).
- Merged current `origin/v0.1.0/integration` normally (no rebase/squash):
  merge code commit `6c60f1d463f4d299e97549cfe56d697de26df06a`
  (merged `67ed354e37738a9079a5cce5373cb782e722d88f`). The evidence commit
  adds only this file on top of `6c60f1d4`.

## Machine and tools

- Host `BGM-D9NM7V4QQX`, macOS 27.3.1, arm64, 18 logical CPUs.
- Stable `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`.
- `nightly-2026-12-10` with `rust-src` for Rust thread sanitizer
  (`-Zsanitizer=thread -Zbuild-std`).
- Homebrew `clang 23.1.8`, Python `3.15.3`.

All cargo runs used
`CARGO_TARGET_DIR=/private/var/folders/98/j36zgdnd0h507whjl16gxl780000gp/T/opencode/s01-target`
except TSan target dir `.../s01-tsan-target`; `CARGO_PROFILE_DEV_DEBUG=0
CARGO_INCREMENTAL=0`.

## Failing control (base `d0ce97ef`)

The S01 compiler test was copied onto a clean detached worktree at
`d0ce97ef` and run there (`cargo test --locked --offline -p slime-check
--test s01_task_semantics`). Result: `0 passed; 4 failed`.

Observed failures on the base:

- `struct Outer { inner: Inner } struct Inner { ok: i32, blocker: FnMut(i32) -> i32 }`
  `Chan<Outer>` reported ``mutable closure `FnMut` `` without naming
  `blocker` or `inner`.
- A stored `Fn` closure capturing `Ptr<i32>` was accepted as `Chan<Fn(...)>`
  and `ch.send(...)` (no diagnostic).
- `with { Clock: p }` with `p: P { p: Ptr<i32> }` around `tasks { spawn ... }`
  was accepted (no diagnostic).
- `@gpu(compute)` with `tasks { spawn ... }` over `gpu_buf<f32>` was accepted
  (no diagnostic).
- Tuple refusal `Chan<(i32, str)>` omitted `field 1`.
- Legal `AtomicBool.swap` inside a spawn was falsely rejected with `E0421`.

## Passing controls on `6c60f1d4` (merged code)

Commands and observed results (all re-run after merging integration):

```sh
cargo test --locked --offline -p slime-tasks \
  --test s01_reference --test s01_runtime --test s01_transfer_matrix \
  --test tasks_suite --test chan_v007_stress --test timeout_order
# chan_v007_stress 5/5; s01_reference 12/12; s01_runtime 5/5;
# s01_transfer_matrix 4/4; tasks_suite 10/10; timeout_order 1/1

cargo test --locked --offline -p slime-check --test s01_task_semantics
# 4/4 passed; generated=211 accepted=98 rejected=113;
# pair generated=1600 rejected=1239; zero racy programs accepted

cargo test --locked --offline -p slime-check
# all test binaries passed (0 failed)

cargo test --locked --offline -p slime-pkg --test s01_package_transfer
# 2/2 passed (legal scoped borrow/owned transfer; cross-package refusals name `payload`)

cargo test --locked --offline -p slime-lower \
  --test t11_t12_t13_t14_t20_t21_parity --test t12_parity_part2 \
  --test task_borrow_failure --test r09_capture_lifetime
# 4/4, 8/8, 24/24, 8/8 passed

cargo test --locked --offline -p slime-cli \
  --test r09_task_admission --test r09_task_graphs
# 14/14 and 1/1 passed (real JIT/native deadlock report, rolling refill,
# one-worker running permit release, nested groups)

cargo clippy --locked --offline -p slime-tasks -p slime-check -p slime-pkg \
  --all-targets -- -D warnings
# clean
```

Cross-package and refusal tests: `s01_package_transfer` compiles a temp
two-package workspace with `dep` exporting `pub view struct BorrowedPacket
{ pub tag: i32, pub payload: str }`, `OwnedPacket`, generic `relay<T>`, and
`observe_text`. Legal borrowed call inside `spawn` and owned transfers
compile; `Chan<BorrowedPacket>`, generic borrowed text and relayed view
payload are rejected with `E0425` naming `payload`.

## Raised bar: data races impossible everywhere tasks run

Reference classifier matrix (`s01_transfer_matrix`):

- 70+ standard type rows (asserted >= 70; inventory includes scalars,
  owned containers, views, pointers, `Shared`, `Chan`, `Lock`, atomics,
  all 15 foreign handles, providers, Web worker endpoint, GPU
  buffer/resource, device submission, foreign callback, enum/struct forms).
- Every pair of standard types wrapped in `Holder { first, second }`:
  `accepted=2125 rejected=10043`; every refusal names the blocking field
  and owning struct.
- Sharing pattern matrix: `generated=858 accepted=339 rejected=519`;
  includes move/share, channel/lock payload, provider state, device
  submission, foreign callback context, `Shared`, GPU transfer payload,
  Web worker endpoint and erased closure.

Compiler generator (`s01_task_semantics`): 40 Slime type forms x 5 sharing
patterns (channel constructor, channel send, generic relay, lock payload,
spawn capture) = 211 programs including wrapper checks; 98 accepted legal
controls, 113 refused racy controls, zero racy programs accepted; 1,600
pair programs (`Chan<(A, B)>`) with 1,239 refusals naming `field 0`/`field 1`
and all legal pairs accepted.

Thread sanitizer on native:

```sh
RUSTFLAGS="-Zsanitizer=thread -Cdebuginfo=1" \
CARGO_TARGET_DIR=.../s01-tsan-target \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
cargo +nightly-2026-12-10 test -Zbuild-std \
  --target aarch64-apple-darwin --locked --offline \
  -p slime-tasks --test s01_runtime
# 5/5 passed, zero sanitizer reports

clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c \
  runtime/slime-rt-tasks/test_slime_tasks_fuzz.c -lm -o .../s01-c-tsan-merged
.../s01-c-tsan-merged
# [c11-fuzz] PASS 50000 trials in 11.87s (seed=0x51a4e12b7c3d9f01)
# mpmc=18427 pipe=7511 lock=10065 cancel_lock=4552 cancel_chan=3964
# trap=3964 deadlock=1517; zero TSan reports
```

The Rust TSan run covers `thread_sanitizer_channel_lock_pipeline_has_no_races`
(64 rounds x 1/2/4 workers, bounded channel, lock-protected sums, atomics,
deterministic failure selection, cancel/deadline/close paths).

## Gate rows (stricter inherited limits retained)

Exact build for every row below: `6c60f1d463f4d299e97549cfe56d697de26df06a`
(merged integration; evidence commit adds no code/tests).

| Row | Applicability and measurement |
| --- | --- |
| A01 Correctness | Applicable. All focused and full `slime-check` suites, `slime-lower` task/transfer/ownership tests, `slime-cli` r09 real-engine tests pass; zero TSan reports; deterministic failure selection test passes in both step orders. |
| A02 Ownership | Applicable. 144 paired move controls retained in `slime-check` suite; legal scoped borrows accepted; 113 + 1,239 generated forbidden transfers refused; cross-package legal/refused controls pass. |
| A03 Language conformance | Applicable for task matrix. 211 + 1,600 generated Slime programs checked across W32/W64 with identical diagnostics; full checker suite and targeted lower parity pass. No backend lowering changed except deterministic trap selection in `slime-tasks`. |
| A05 Task progress | Applicable. `ready_task_progresses_while_sibling_parks_with_one_worker` (Rust runtime + reference model), CLI `r09_task_admission` 14/14 (refill, nested groups, true deadlock report, one running permit released by parked children), `r09_task_graphs` 1/1, `chan_v007_stress` 5/5. Full six-order/10k-purchase service run belongs to service orders and was not rerun here. |
| A06 High fan-out | Applicable memory layout control. `tasks_suite::hundred_thousand_parked_tasks_under_200mb` passed; measured `approx_task_bytes = 9600000 B (9.16 MiB)` for 100,000 parked tasks (<200 MiB cap). 500k/4,095 readers not rerun here. |
| A07 Durable service W5 | Not directly measured by S01 (contract/checker/runtime semantics only); no limit loosened; stricter inherited caps untouched. Exact build above is the base for later service runs. |
| A08 Shop and storage | Not directly measured by S01; no limit loosened. |
| A09 Recording and replay | Not directly measured by S01; deterministic failure selection and cancellation ordering specified/tested; no recording policy changed. |
| A19 Rust and Blood | Not directly measured by S01; no performance claim; stricter inherited ratio caps untouched. |
| A22 Recovery | Not directly measured by S01; cancellation/deadline/close cleanup semantics and TSan fuzz (50k trials) pass; endurance soak belongs to service orders. |

## Costs and remaining risks

- Focused run times on this host: TSan C fuzz 11.87 s; `tasks_suite`
  19.40 s; `r09_task_graphs` 16.40 s; `r09_task_admission` 3.88 s;
  `s01_task_semantics` 0.28 s; `s01_reference` 0.01 s.
- Web worker endpoint, device submission and foreign callback rules are
  fixed in the contract and reference classifier but there are no surface
  Slime builtin types for them in 0.1.0 yet; compiler enforcement begins
  when those types land (browser host / GPU submission work).
- Native C embedding runtime (`runtime/slime-rt-tasks`) is owned by H14
  and was not edited; C TSan fuzz remains clean (0 reports), but
  deterministic lowest-task-id failure selection is implemented in the
  Rust `slime-tasks` runtime and reference model only and must be mirrored
  in the C runtime when H14 ownership allows.
- VM/Wasm still lack parked waits (S02/S03); the contract documents their
  serial fallback and refusal behavior rather than granting a semantic
  exception.
- Rust TSan ran on macOS arm64 only; Linux x86-64 Rust TSan and remote
  hosts remain for CI/reviewer.
- Not submitted for review yet: handoff pause released the S01 claim. The
  branch is pushed; next steps are coordinator review assignment and
  `swarm.py submit S01 --agent heron --commit HEAD --evidence
  docs/v0.1.0/evidence/orders/S01/README.md` (or re-claim by the next
  builder).
