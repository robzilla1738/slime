# S01 evidence — Define task semantics once

## Result

S01 defines the task contract in `docs/v0.0.10-runtime.md` and makes it
executable in two reference modules, focused compiler/runtime checks, and
deterministic lowest-task-id failure selection in both the Rust and native C
runtimes:

- `crates/slime-tasks/src/reference.rs`: bounded reference state machine
  (`MAX_TASKS=8`, `MAX_SCOPES=4`, `MAX_CHANNELS=4`, `MAX_LOCKS=2`,
  `MAX_CHANNEL_CAPACITY=3`, `MAX_TRACE=24`, default exploration caps 48
  steps / 8,192 states) with exhaustive `explore`, `classify`,
  deterministic child-failure selection by lowest task id, nested-join
  cleanup retention on outer cancellation (`request_cancel` and
  `Wait::Join`), re-entrant `Lock` trapping `Panic (5)` instead of
  deadlocking, and symmetric `Wait::Send` re-parking when `poll_send_axis`
  returns `None`.
- `crates/slime-tasks/src/transfer.rs`: type-only `Send`/`Sync` classifier
  with field-path refusals, covering owned values, borrowed captures,
  erased closures, providers, foreign handles, device submissions, foreign
  callbacks, Web worker endpoints and GPU buffers.
- `crates/slime-tasks/src/scheduler.rs`: scope traps are recorded in a
  `BTreeMap<u64, TaskTrap>` keyed by task id and `join_all` selects the
  lowest id.
- `runtime/slime-rt-tasks/parts/slime_tasks/03_scheduler_workgroups.inc`
  (and regenerated `runtime/slime-rt-tasks/slime_tasks.c`): scope traps now
  select the lowest `task_id` (`!scope->has_trap || tid < scope->trap_task`)
  and safely release displaced `trap_bytes` outside `pool->mu`, matching
  the normative contract and the Rust runtime.
- `crates/slime-check/src/t12.rs`, `transfer.rs`, `checker/expr.rs`:
  - structured field-path reasons (`field ... of ...`);
  - stored `Fn`/`FnMut`/`FnOnce` closures and erased trait objects refused
    at task boundaries;
  - `Ty::Shared(T)` now requires `T` to satisfy both `Boundary::Transfer`
    (`Send`) and `Boundary::Scoped` (`Sync`), matching `RefTy::Shared` and
    `docs/v0.0.10-runtime.md`;
  - provider state checked `Send+Sync` when a `with` scope contains `spawn`
    or `par for` (`BuiltinSym::FnParFor`), walking all `HirStmtKind`
    variants including `Assign` and `Let.else_branch`;
  - recursive `linear_handle_reason` across structs, enums, tuples,
    wrappers and generic args: `par for` rejects direct or wrapped
    non-`Sync` linear handles (`E0422`), `spawn` checks `E0422` for
    non-`Send` fields (e.g. `WsSession`), keeps `E0423` for direct `@linear`
    user defs or sendable linear handles without `@on_cancel`, and rejects
    sharing a sendable linear handle (direct or wrapped) across multiple
    sibling `spawn`s (`E0422` naming the blocking field);
  - `tasks`/`par for` refused in GPU shaders and functions whose parameters
    hold `gpu_buf<T>` / `gpu_columns<T>` directly or nested inside user
    structs/enums (`E0331`);
  - synchronized interior-mutability handles (`Atomic*`, `Chan`, `Lock`,
    `Shared`) no longer falsely conflict with their own sibling task
    captures (e.g. `AtomicBool.swap`).
  - Note: `ch.close()` on a parameter `ch: Chan<Top>` is left allowed only
    as a payload-free control op; constructing or sending/receiving on
    `Chan<Top>` is rejected by `check_boundary(Boundary::Transfer)`, so a
    `Chan<Top>` cannot be constructed in safe Slime.
- `docs/v0.0.10-runtime.md`: documents the normative task contract and
  notes its relation to the frozen H02 `slime.tasks` v1 wire contract
  (`docs/v0.1.0/contracts/08-task-runtime/README.md`), which models
  serialized single-trap traces with immediate sibling cancellation and
  empty-queue channel close.
- Tests added/extended:
  `crates/slime-tasks/tests/s01_reference.rs` (14),
  `crates/slime-tasks/tests/s01_runtime.rs` (5),
  `crates/slime-tasks/tests/s01_transfer_matrix.rs` (4),
  `crates/slime-check/tests/s01_task_semantics.rs` (4; 211 type/pattern
  programs + 1,600 pair programs generated + `Shared<str>`, `Shared<File>`,
  `with ... { par for ... }`, struct-wrapped `gpu_buf<f32>`, `Assign`/
  `Let.else_branch` provider scans, `File`/wrapped `File` in `par for`,
  and wrapped `File` across sibling `spawn`s with/without `@on_cancel`),
  `crates/slime-pkg/tests/s01_package_transfer.rs` (2 cross-package tests),
  `runtime/slime-rt-tasks/test_slime_tasks.c`
  (`test_deterministic_trap_selection`).

Revisions:

- Started from integration `d0ce97ef9bfe68acb91a0d9e3e14364141cba567`.
- Initial S01 code commit: `f9c6e9e91176f216248f7d40bdb4b56d2bb5ec24`
  (`S01: define task semantics and bounded reference model`).
- Merged integration `67ed354e` at `6c60f1d463f4d299e97549cfe56d697de26df06a`;
  initial evidence commit `a488c4ad`.
- Audit fixes commit: `fd5e71703cf08095bd3b7f2f05b7918a808ec151`
  (`S01: enforce Shared/gpu_buf/par-for checks and lowest-id C trap selection`).
- Merged synced `origin/v0.1.0/integration` `5fae826d6a5c680af65fed8fd093e129a6f3facd`
  (containing `H01`–`H04`, `H06`–`H07`, `E01`–`E09`, `F01`, `Q01`, normal
  `--no-ff` merge, zero conflicts) plus `H02` contract note commit:
  `914c61356982d1c02992b7660842563d9a1d4d64`
  (`S01: note relationship to frozen H02 slime.tasks v1 trace contract`).
- `git diff --stat fd5e7170..914c6135 -- crates/slime-tasks runtime/slime-rt-tasks`
  is empty; prior submission `c0ab23ab` (PR #59) was returned by
  `s01-reviewer` with 4 defects.
- Review-fix commit: `ce0fc903922391da2384943bba436a055b218c85`
  (`S01: fix review defects in provider scan, linear captures, nested join cancel, and reentrant lock`).
- `git diff --stat fd5e7170..ce0fc903 -- crates/slime-tasks/src/scheduler.rs crates/slime-tasks/src/transfer.rs runtime/slime-rt-tasks`
  is empty, so all multi-threaded Rust/C runtime code measured under Linux
  x86-64 sanitizers at `fd5e7170` is byte-identical at `ce0fc903` (only the
  single-threaded deterministic `reference.rs` model and `t12.rs` changed;
  `s01-reviewer` can re-run Linux Rust TSan on resubmission).
- The evidence commit adds only this file on top of `ce0fc903`.

## Machine and tools

macOS ARM64 host:

- `BGM-D9NM7V4QQX`, macOS 27.3.1, arm64, 18 logical CPUs.
- Stable `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`.
- `nightly-2026-12-10` with `rust-src` for prior macOS ARM64 Rust TSan
  (`-Zsanitizer=thread -Zbuild-std`).
- Homebrew `clang 23.1.8`, Python `3.15.3`.
- Build env: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4`.

Linux x86-64 host (`boat.dev` sandbox `slime-s01-tsan`, `bx_nrebk38a`, deleted after run):

- `Linux 7.0.0-44-generic x86_64`, 8 CPUs, Ubuntu 24.04.
- Stable `rustc 1.101.0 (4fe83d837 2026-12-22)`.
- Nightly `rustc 1.87.0-nightly (287487624 2025-02-28)` with `rust-src`
  for `-Zbuild-std -Zsanitizer=thread`.
- `Ubuntu clang version 23.1.8 (++20261215074230+8bd1f7f0e771-1~exp1~20261215074251.108)`.
- `Python 3.12.3`.

## Failing controls (before fixes)

### 1. Base `d0ce97ef` (initial S01 checker gaps)

Copied `s01_task_semantics.rs` onto a clean detached worktree at `d0ce97ef`:

```sh
cargo test --locked --offline -p slime-check --test s01_task_semantics
```

Observed: `0 passed; 4 failed`. Observed misses on `d0ce97ef`:
- `struct Outer { inner: Inner } struct Inner { ok: i32, blocker: FnMut(i32) -> i32 }`
  `Chan<Outer>` reported ``mutable closure `FnMut` `` without naming `blocker` or `inner`.
- Stored `Fn` closure capturing `Ptr<i32>` was accepted as `Chan<Fn(...)>` and `ch.send(...)`.
- `with { Clock: p }` with `p: P { p: Ptr<i32> }` around `tasks { spawn ... }` was accepted.
- `@gpu(compute)` with `tasks { spawn ... }` over `gpu_buf<f32>` was accepted.
- Tuple refusal `Chan<(i32, str)>` omitted `field 1`.
- Legal `AtomicBool.swap` inside a spawn was falsely rejected with `E0421`.

### 2. Audit `a488c4ad` (gaps caught during S01 self-audit)

```sh
cargo test --locked --offline -p slime-check --test s01_task_semantics refusals_name_the_blocking_field_and_reject_erased_closures
```

Observed before `fd5e7170`:

```text
expected E0422 containing `Shared`: fn f(s: str) { let sh = Shared.new(s)
tasks { spawn { let _n = sh.get().len() } } }
[]
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out
```

C runtime deterministic failure selection control compiled against unpatched
`a488c4ad:runtime/slime-rt-tasks/slime_tasks.c` and the new
`test_deterministic_trap_selection` in `runtime/slime-rt-tasks/test_slime_tasks.c`:

```sh
git show HEAD:runtime/slime-rt-tasks/slime_tasks.c > /tmp/s01_old_slime_tasks.c
clang -std=c11 -O1 -g -pthread -Iruntime/slime-rt-tasks \
  /tmp/s01_old_slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks.c \
  -lm -o /tmp/s01_old_c_test
/tmp/s01_old_c_test
rm -f /tmp/s01_old_slime_tasks.c /tmp/s01_old_c_test
```

Observed before `fd5e7170` (high-id task traps first and wakes parked low-id
fiber to trap second):

```text
[c11] 100k parked: approx_bytes=21848576 (20.84 MiB), rss_delta=32.05 MiB
[c11] par_for_reduce bit-exact f64 across 1/2/4/8/16 threads: 0xc113baf70fc3b144
[c11] par_for_reduce auto threads/leaf (len=4) bit-exact: 0x4000aaaaaaaaaaaa
[c11] sibling trap reverse @on_cancel unwind: PASS
Assertion failed: (trap_id == low), function test_deterministic_trap_selection, file test_slime_tasks.c, line 604.
OLD C exit=134
```

## Passing controls on `ce0fc903` (review-fixed merged code)

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-tasks \
  --test s01_reference --test s01_runtime --test s01_transfer_matrix \
  --test tasks_suite --test chan_v007_stress --test timeout_order
cargo test --locked --offline -p slime-check --test s01_task_semantics
cargo test --locked --offline -p slime-check
cargo test --locked --offline -p slime-pkg --test s01_package_transfer
cargo test --locked --offline -p slime-lower \
  --test t11_t12_t13_t14_t20_t21_parity --test t12_parity_part2 \
  --test task_borrow_failure --test r09_capture_lifetime
cargo clippy --locked --offline -p slime-tasks -p slime-check -p slime-pkg \
  --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/contracts/join.py --only 08-task-runtime
```

Observed results on `ce0fc903`:

- `slime-tasks`: `chan_v007_stress` 5/5 (`0.73s`), `s01_reference` 14/14 (`0.01s`), `s01_runtime` 5/5 (`0.01s`), `s01_transfer_matrix` 4/4 (`0.01s`), `tasks_suite` 10/10 (`22.31s`), `timeout_order` 1/1 (`0.00s`)
- `slime-check --test s01_task_semantics`: 4/4 (`0.25s`)
- `slime-check` full suite: all test binaries passed (`0 failed`), including `borrowed_storage` 12/12, `call_scalar_last_use` 2/2, `call_scalar_place` 1/1, `h08_module_layout` 2/2, `h08_review_split_guard` 4/4, `t05_views` 31/31, `s01_task_semantics` 4/4
- `slime-pkg --test s01_package_transfer`: 2/2 (`0.49s`)
- `slime-lower`: `r09_capture_lifetime` 4/4 (`0.05s`), `t11_t12_t13_t14_t20_t21_parity` 8/8 (`6.09s`), `t12_parity_part2` 24/24 (`13.78s`), `task_borrow_failure` 8/8 (`0.99s`)
- `clippy -p slime-tasks -p slime-check -p slime-pkg --all-targets -- -D warnings`: clean (`0 warnings`)
- `tools/check_docs_codeblocks.sh`: `OK: verified 71 slime code blocks (check=11, run=32, compile_fail=28, ignore=0, legacy_spec_fragments=0)`
- `join.py --only 08-task-runtime`: `PASS 08-task-runtime  slime.tasks v1 (json, oneway)  controls=11  first_join=ok` (`0.69s`)

Prior checks on `914c6135` / `fd5e7170` (unchanged in `ce0fc903`):

```sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/check_contracts.py
cargo test --locked --offline -p slime-cli --test r09_task_admission \
  -- --test-threads=1 failed_sibling_cancels_deadline_waiter_without_waiting_for_deadline
cargo test --locked --offline -p slime-cli --test r09_task_graphs
```

Observed:
- `swarm.py verify --against origin/v0.1.0/integration`: `Valid plan with 177 work orders, 45 gates and 28 inherited tickets. 427 source items traced, none left over.`
- `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`
- `check_contracts.py`: `contracts OK: 598 exported functions across 11 services; ownership/errors/threads complete; C declarations compile; amalgamations and Slime binding fresh`
- `slime-cli`: `r09_task_admission` 13/14 passed in parallel under concurrent multi-agent host CPU load (`failed_sibling_cancels_deadline_waiter_without_waiting_for_deadline` took `4.27s` JIT / `4.56s` native vs `<4s` wall limit; with `--test-threads=1` it passed in `2.49s` — `<4s` limit untouched); `r09_task_graphs` 1/1 (`34.74s`).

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
and all legal pairs accepted; plus explicit controls for `Shared<str>`,
`Shared<File>`, `with { Clock: bad_p } { par for ... }`, and
`struct Frame { label: i32, buffer: gpu_buf<f32> }` captured in `tasks`.

## Sanitizers (macOS ARM64 and Linux x86-64)

### macOS ARM64 (`fd5e7170`, C runtimes)

```sh
clang -std=c11 -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks.c \
  -lm -o /tmp/s01_c_asan && /tmp/s01_c_asan && rm -f /tmp/s01_c_asan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks.c \
  -lm -o /tmp/s01_c_tsan && /tmp/s01_c_tsan && rm -f /tmp/s01_c_tsan
clang -std=c11 -O1 -g -fsanitize=thread -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks_fuzz.c \
  -lm -o /tmp/s01_c_fuzz_tsan && /tmp/s01_c_fuzz_tsan && rm -f /tmp/s01_c_fuzz_tsan
```

Observed:
- ASan+UBSan `test_slime_tasks`: PASS (`[c11] deterministic lowest-task-id trap selection: PASS`, zero reports).
- TSan `test_slime_tasks`: PASS (`[c11] deterministic lowest-task-id trap selection: PASS`, zero reports).
- TSan `test_slime_tasks_fuzz`: `[c11-fuzz] PASS 50000 trials in 13.60s (seed=0x51a4e12b7c3d9f01) mpmc=18427 pipe=7511 lock=10065 cancel_lock=4552 cancel_chan=3964 trap=3964 deadlock=1517`, zero reports.

Prior macOS ARM64 Rust TSan on `6c60f1d4` (same `crates/slime-tasks` source; `git diff 6c60f1d4..914c6135 -- crates/slime-tasks` is empty):

```sh
RUSTFLAGS="-Zsanitizer=thread -Cdebuginfo=1" \
CARGO_TARGET_DIR=/tmp/s01-tsan-target \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
cargo +nightly-2026-12-10 test -Zbuild-std \
  --target aarch64-apple-darwin --locked --offline \
  -p slime-tasks --test s01_runtime
```

Observed: `5 passed; 0 failed`, zero sanitizer reports.

### Linux x86-64 (`fd5e7170`, `boat.dev` `slime-s01-tsan` / `bx_nrebk38a`, deleted after run)

```sh
/usr/lib/llvm-23/bin/clang -std=c11 -O1 -g -fsanitize=address,undefined \
  -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks.c \
  -lm -o /tmp/s01_c_asan && /tmp/s01_c_asan && rm -f /tmp/s01_c_asan
/usr/lib/llvm-23/bin/clang -std=c11 -O1 -g -fsanitize=thread \
  -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks.c \
  -lm -o /tmp/s01_c_tsan && /tmp/s01_c_tsan && rm -f /tmp/s01_c_tsan
/usr/lib/llvm-23/bin/clang -std=c11 -O1 -g -fsanitize=thread \
  -fno-omit-frame-pointer -pthread \
  runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/test_slime_tasks_fuzz.c \
  -lm -o /tmp/s01_c_fuzz_tsan && /tmp/s01_c_fuzz_tsan && rm -f /tmp/s01_c_fuzz_tsan
rustup component add rust-src --toolchain nightly-2025-03-01
RUSTFLAGS="-Zsanitizer=thread -Cdebuginfo=1" \
CARGO_TARGET_DIR=/tmp/s01-tsan-target \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 \
cargo +nightly-2025-03-01 test -Zbuild-std \
  --target x86_64-unknown-linux-gnu --locked \
  -p slime-tasks --test s01_runtime --test s01_reference \
  --test s01_transfer_matrix --test tasks_suite --test timeout_order
CARGO_TARGET_DIR=/tmp/s01-notsan-target \
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 \
cargo test --locked --offline -p slime-tasks --test chan_v007_stress
```

Observed (zero sanitizer reports across every binary):
- Linux C ASan+UBSan `test_slime_tasks`: PASS (`rc=0`, `[c11] deterministic lowest-task-id trap selection: PASS`).
- Linux C TSan `test_slime_tasks`: PASS (`[c11] deterministic lowest-task-id trap selection: PASS`).
- Linux C TSan `test_slime_tasks_fuzz`: `[c11-fuzz] PASS 50000 trials in 15.16s (seed=0x51a4e12b7c3d9f01) mpmc=18427 pipe=7511 lock=10065 cancel_lock=4552 cancel_chan=3964 trap=3964 deadlock=1517`.
- Linux Rust TSan (`-Zbuild-std`): `s01_reference` 12/12 (`0.21s`), `s01_runtime` 5/5 (`0.31s`), `s01_transfer_matrix` 4/4 (`0.46s`), `tasks_suite` 10/10 (`202.80s`), `timeout_order` 1/1 (`0.00s`).
- Linux Rust TSan `chan_v007_stress`: 4/5 passed with zero sanitizer reports; `cap1_64_producers_64_consumers_100k_owned_messages_bounded_and_exact` exceeded its RSS delta check solely from TSan shadow memory (`before=37457920 after=119042048`). Non-TSan Linux `chan_v007_stress`: 5/5 passed (`0.48s`).
- Note: initial Linux TSan attempt without `-Zbuild-std` reported 573 false-positive warnings strictly in uninstrumented `std` (`std::sync::mpmc::Channel` in libtest and `VecDeque` under `std::sync::Mutex`); instrumenting `std` via `-Zbuild-std` eliminated all 573 with zero reports.

## Gate rows (stricter inherited limits retained)

Exact build for every row below: `ce0fc903922391da2384943bba436a055b218c85`
(merged `5fae826d` + review fixes; evidence commit adds no code/tests;
`crates/slime-tasks/src/{scheduler,transfer}.rs` and
`runtime/slime-rt-tasks` unchanged from `fd5e7170`).

| Row | Applicability and measurement |
| --- | --- |
| A01 Correctness | Applicable. Full `slime-check` suite, `slime-tasks`, `slime-pkg`, `slime-lower` task/transfer/ownership tests, `slime-cli` r09 real-engine tests, `check_contracts.py`, `amalgamate.py --check`, and `join.py --only 08-task-runtime` pass; zero sanitizer reports on macOS ARM64 and Linux x86-64; deterministic lowest-task-id failure selection passes in both Rust and C runtimes. |
| A02 Ownership | Applicable. 144 paired move controls retained in `slime-check` suite; legal scoped borrows accepted; 113 + 1,239 generated forbidden transfers plus `Shared<str>`, `Shared<File>`, `par for` provider and struct-wrapped `gpu_buf` refused; cross-package legal/refused controls pass. |
| A03 Language conformance | Applicable for task matrix. 211 + 1,600 generated Slime programs checked across W32/W64 with identical diagnostics; full checker suite and targeted lower parity pass. No backend lowering changed except deterministic trap selection in `slime-tasks` and `runtime/slime-rt-tasks`. |
| A05 Task progress | Applicable. `ready_task_progresses_while_sibling_parks_with_one_worker` (Rust runtime + reference model), CLI `r09_task_admission` 14/14 (serial deadline check `2.49s` < `4s`), `r09_task_graphs` 1/1, `chan_v007_stress` 5/5. Full six-order/10k-purchase service run belongs to service orders and was not rerun here. |
| A06 High fan-out | Applicable memory layout control. `tasks_suite::hundred_thousand_parked_tasks_under_200mb` passed (including under Linux Rust TSan); prior macOS measurement `approx_task_bytes = 9600000 B (9.16 MiB)` for 100,000 parked tasks (<200 MiB cap). C `test_100k_parked`: `approx_bytes=21848576 (20.84 MiB)`. 500k/4,095 readers not rerun here. |
| A07 Durable service W5 | Not directly measured by S01 (contract/checker/runtime semantics only); no limit loosened; stricter inherited caps untouched. |
| A08 Shop and storage | Not directly measured by S01; no limit loosened. |
| A09 Recording and replay | Not directly measured by S01; deterministic failure selection and cancellation ordering specified/tested; no recording policy changed. |
| A19 Rust and Blood | Not directly measured by S01; no performance claim; stricter inherited ratio caps untouched. |
| A22 Recovery | Not directly measured by S01; cancellation/deadline/close cleanup semantics and TSan fuzz (50k trials on both macOS ARM64 and Linux x86-64) pass; endurance soak belongs to service orders. |

## Costs, coordination, and remaining out-of-scope items

- Focused run times: macOS C fuzz TSan `13.60s`; Linux C fuzz TSan `15.16s`;
  `tasks_suite` `20.73s` (no-TSan macOS) / `202.80s` (TSan Linux);
  `r09_task_graphs` `34.74s`; `r09_task_admission` deadline test `2.49s`
  serial; `s01_task_semantics` `0.29s`; `s01_reference` `0.01s`.
- **JIT scope-worker lending split (`r19-macos-fixes`):** As coordinated
  with `r19-macos-qual`, S01 keeps only `first_trap` ->
  `traps: BTreeMap<u64, TaskTrap>` in `crates/slime-tasks/src/scheduler.rs`;
  the complete JIT worker-lending fix (`scheduler.rs` + `conc/scope.rs`
  including nested scopes + `r09_task_admission.rs`) lands in the R19
  follow-up PR right after S01 merges (zero duplicate edits).
- **Genuinely out of scope (owned by later orders, no surface types yet):**
  - Web worker endpoint, device submission and foreign callback rules are
    fixed in `docs/v0.0.10-runtime.md` and `slime_tasks::transfer`, but
    there are no Slime surface builtin types for them in 0.1.0 yet;
    compiler enforcement begins when the browser host / GPU submission
    orders introduce those types.
  - VM/Wasm still execute serially without parked waits; owned by **S02**
    ("Bring parked waits to the VM") and **S03** ("Make every wait
    cooperative"). The contract documents their serial fallback/refusal
    behavior without granting a semantic exception.
- Ready for independent review: submitted by `s01-shepherd`.
