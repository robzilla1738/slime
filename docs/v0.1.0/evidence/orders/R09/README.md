# R09 · Live child admission and running permits

Cypress resumed Cedar's branch. The earlier report below describes the initial JIT work. The native, syntax and lowering work listed there has since been implemented.

## Scheduler and lifetime checks

* In 5d1e1b24 the two limits became distinct throughout the compiler and runtimes. A parked child keeps its live slot and yields its running permit. The VM makes rolling choices among admitted children. The sequential Wasm path runs at most one child. Both support nonparking tasks. Neither executes parked channel programs, which retain the backend restriction E0426.
* A generated six-child graph, four slots and mask 33504102220, exposed a false deadlock in the first JIT sweep. Commit db5ee9aa takes a coherent view of parked shards and rechecks the admission generation. A previous join's report also cannot leak into a later failure (c3b13c2f).
* At b6b6e1d2 the VM cancellation control freed three of five allocations and the successful JIT control freed two of five. Commit 39b34ebd gives a pending capture its own discard path if execution never starts. The VM and JIT now balance captures on success and on failure. The VM schedule test sees 123, 132, 213 and 231, including both choices with the third child ahead of a live sibling.
* The independent handshake and nested cancellation controls exposed a child waiting on admission inside an already cancelled parent. Commit 3b95b02b propagates cancellation through nested admission and joins. It preserves the underlying child trap separately from limit validation. Elmwood ran 71 probes at that revision on one and four workers, including the handshake, timer wakeups and nested waits. Result digest was 97d77c3d5499f6af0da957470b54ec91afec7f0ad2c3063cc6c3640e5fc09b6a.
* At 68cd2feb the checker still accepted a negative second bound after a valid first one. The regression checks both orders, zero, negative and boolean arguments and the offending name. The four-engine test in c5268c09 also exercises mixed widths.

## Graph proof at c5268c09

For one to six tasks and each live width from one to six, graphs.py partitions directed dependency matrices by successive ready sets. It counts choices per row, explicitly including separate runs with and without self-loops. Once a row is ready, completing it only helps other tasks. The count of possible still-blocked rows excludes all subsets of the completed columns. Every round's completed set contains the previous set, so only the latest blocking constraint is needed. Rows never admitted have no constraints. The sum is checked against the full matrix count in each partition. At six slots there are 3,781,503 successful six-node graphs among 68,719,476,736 including self-loops. A separate reverse-order, one-at-a-time oracle checks each representative.

Each parking engine ran 30,729 distinct representative cases after deduplication. This is exhaustive counting with execution by equivalence class. It does not execute every adjacency matrix or every interleaving. JIT used four workers and native rotates one, two and four. A completing graph must return all task bits. A deadlock must report a task and a receive wait. The native watchdog is eight seconds per invocation and the JIT sweep has a 900-second external watchdog. Both sweeps passed. The shared Mac had other builds active so elapsed time is not a speed qualification.

Reproduce from the repository root with macOS arm64, Rust 1.100.1, LLVM and LLD 23.1.8, Python 3.15.3 and Node 24.24.0.

```sh
mkdir -p target/r09
proof=docs/v0.1.0/evidence/orders/R09
python3 -B "$proof/graphs.py" target/r09/graphs
cargo build --locked -p slime-cli -p slime-lower --bins --examples
SLIME_TASK_WORKERS=4 python3 -B "$proof/run.py" target/r09/graphs jit target/debug/examples/r09_graphs
python3 -B "$proof/run.py" target/r09/graphs native target/debug/slime
bash "$proof/runtime.sh"
```

The eight existing C suites and the live/running control with address and undefined-behavior sanitizers passed. The 100,000-task lifetime control with limit 64 reported 256 bytes after join in both worker configurations.

| Local log | SHA-256 |
| --- | --- |
| Partition counts | 488cefb7f6a2f5909f0ac6f83e0c231488bdfc30d0596577b06833bc15524cb4 |
| JIT execution | 0b21d0e69239742d71cc5e3a0fb30eac123ab72e1884a744f1c18b5af56db54a |
| Native execution | 22b17373439b485641a9b2b862f265f8ce53ee2cccf1b556f9c9e4784a845a32 |
| Runtime suites | f03a1c7017dd6eff98e3cdc35967c268f445cb213c2dc5a5be8ee2edd748d6f0 |
| Invalid second limit accepted | c85a4b17eadc951e3138b7a1d094512fe1b2484704874b389bb1d0a61e7728a1 |
| Pending captures before fix | 1b7f7bdb61d1d4e79e241a93e9387330326e59b92303de90ff3f08a5292c4ce2 |
| Nested cancellation before fix | d1bf3a6cc54412cfafcd3482c25dfe252d6463c61b529ce812c171da563e6d27 |
| Limit versus child trap before fix | a1a32f1c0c6436eee38d2507efd6f76514b00b79e934a3dc2ac60bf710ffb1af |

## Integration checks

After merging R13, 7c77adec validates every limit in source order, using the argument label in E0424. All 20 CLI tests passed with one worker, including the two- and three-slot 42 cases with and without deadlines. All 47 lowering tests passed, including the four-engine probe, lifetime counters, failure cleanup and ordering cases.

The full JIT suite caught an additional scheduling race at 7c77adec. The static scope cancellation test returned 4231 instead of 4521. Child 2 had been admitted but had not started when its sibling failed. Static hooks refer to an existing shared context, so bb135d84 registers the same hook on both mutually exclusive paths. The dynamic path retains separate discard code. The original three tests passed once at the default worker count, then 30 consecutive times alternating two, four and one worker. The 104 syntax, task and JIT tests passed.

```sh
SLIME_TASK_WORKERS=1 cargo test --locked -p slime-cli --test r09_task_admission --test r09_task_graphs --test task_trap_replay --test fix_spawn_jit_chan -- --test-threads=1
cargo test --locked -p slime-lower --test r09_capture_lifetime --test task_orders --test task_borrow_failure --test t11_t12_t13_t14_t20_t21_parity
cargo test --locked -p slime-cranelift --test t12b_concurrency_jit
for n in {1..30}; do
  SLIME_TASK_WORKERS=$((1 << (n % 3))) cargo test --locked -p slime-cranelift --test t12b_concurrency_jit || exit 1
done
cargo test --locked -p slime-tasks -p slime-cranelift -p slime-syntax
```

The local repetitions invoked Cargo's built test executable directly.

| Local log | SHA-256 |
| --- | --- |
| CLI, single worker | f2ffedbd0c155a2c7a26f4b67f7f4394fdc0034f01f2be80db46e068d8202a07 |
| Lowering | 12c56831d595969ba5cba5a9bcd103601b3c04e2ff1a7397fe23ae711a973ec8 |
| Static cancellation failure | 20882fafd30a9d49c27970bba5ae93074acc5a35aafcfda2763855308815cc5b |
| Repeated static cancellation | 13447262a17fa641bd95d1b57c5761eebc0e91d344be6d7c0d470a0f2582104a |
| Syntax, tasks and JIT | 4d4e5d8999963b64b4c33c688a78c52e9744c8655b2c783795bdce9bfbd602a4 |

### Cost and merged rehearsal

The six generated native graph programs at c5268c09 were 108,616 through
110,360 bytes. At 7c77adec the 20 single-worker CLI cases took 40.53 s
and the 47 lowering cases took 15.49 s. The 104 syntax, tasks and JIT
cases after bb135d84 took 30.78 s. These are sums of harness run times,
excluding compilation. All measurements used a shared M5 Max, macOS
27.3.1 arm64. These timings cannot qualify the performance guard.

Rehearsal tree `756b47065120b0c9df2954e15fc12aa121b5fb2f` included the
reviewed R05, R06 and R09 changes plus R15 at 7ac1f6dd and R18 at 5df6b4ba.
Strict workspace Clippy passed with all targets and warnings denied.
All 41 tests below passed in the same checkout with two build jobs.

```sh
cargo clippy --locked --workspace --all-targets -- -D warnings
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli --test r06_http_imports --test r09_task_admission --test r09_task_graphs -p slime-lower --test r05_matrix --test r18_short_circuit -p slime-db --test r06_edition_roundtrip --test r18_highlight --no-fail-fast -- --test-threads=2
```

## Whole gate

At 60788ec79d43c8e19d823d506ee22c0ab3b0fb98 the release editor suite in
`bash tools/ci.sh` passed all 100,000 edits across 961 files. The broader
run stayed red. The workspace failures were Input key resolution and the
debug stack (R18), the old package entry fixture (R06), and the stale JSON
lock (R15). The same lock blocked streaming JSON. Strict Clippy stopped at
the eight-argument HIR importer, corrected on R06. The Linux X11 ladder
requires xvfb-run. The final worktree comparison saw the edit to this
report while CI was running. No test inputs changed in that diff.

| Local record | SHA-256 |
| --- | --- |
| Full suite | 763399e13a8136f80c6d1c1bc075dcf832d2d6606447027cec1e5ada41193a68 |
| Combined Clippy | 542e1d4a8f6aa8a2eaa4a77e6a1d7b45160f943455ad96cd0b53e5c47c149f9a |
| Combined tests | e4f8d9444a6d56caf192e9619cc8918ce3ebae34d8211cb119373f9c7d2b2db0 |

## Original handoff


**Agent:** cedar  
**Base:** `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`  
**Work branch:** `v0.1.0/work/R09-admit-the-next-jit-child-immediately`  
**Failing regression commit:** `4bdb6e480659a6f7804710db2dcf02b58328b07e`  
**Implementation commits:** `008bdfd3`, `e6c6556ddba27509dc5627d3eb51b361d98e66ec`

## Machine and tools

- macOS 27.3 ARM64, Rust 1.99.1, Cargo 1.99.1, LLVM/Clang/LLD 23.1.8,
  Apple Clang 21.0.0, Node 25.6.1, Python 3.14.6.
- Shared swarm host; wall-clock bounds are deliberately generous.

## Completed in this branch

`crates/slime-cranelift/src/conc.rs`:

- Replaced full-batch execution (`run_tasks_on_pool` / `run_batch_with_host_inputs`) with one
  persistent live `TaskScope` per JIT scope. Every `rt_task_spawn` admits its child immediately;
  when `max` is reached, the spawn waits for a freed slot and admits the next child immediately.
- Per-child state owns output capture, cleanup function, inherited snapshot inputs/capabilities
  and a `TaskWaitSlot`. Join waits for all live children, joins the scheduler scope, captures
  output in spawn order, runs cleanup callbacks in reverse spawn order once on failure, and
  returns the first trap code.
- Child inputs use copy-on-write shared buffer storage (`Buffer::share_for_scope` /
  `AlignedBuf::shared_clone` in `buffer.rs` and `trampoline.rs`), so parent hosts keep working
  on their own buffers while children read borrowed views without copying payload bytes.
- Deadlock diagnosis for JIT scopes: per-task wait records plus
  `TaskPool::all_nonterminal_tasks_parked_except` (`crates/slime-tasks/src/scheduler.rs`) detect
  when every admitted task is parked with no timer or socket pending and the root caller is
  waiting (slot or join). It cancels all live tasks, waits for cleanup, and traps with a report
  naming each task and its wait.
- JIT support for a separate tagged running-at-once limit (`RUNNING_LIMIT_TAG`): counts
  non-parked active child slices, releases a slot when a fiber parks, and reacquires before
  resuming. Verified in scratch with the internal `__slime_tasks(..., max: TAG|1)` encoding:
  receiver-park/sender-refill prints `41`; two CPU-bound children report peak active `1`.
  Public `tasks(..., running: N)` syntax and native running gate are not wired yet (see blocker).

## Before the fix (failing control)

On failing regression commit `4bdb6e48` (base `be386d0b`):

```sh
cargo test --locked -p slime-cli --test r09_task_admission -- --test-threads=1
```

Observed: 0 passed, 4 failed:

- `deadline max=2 jit` printed `1` instead of `42` (deadline 250ms, elapsed 331ms).
- `nested jit` timed out (4s watchdog).
- `true deadlock jit` timed out (4s watchdog).
- `true deadlock native` timed out (4s watchdog).

Direct CLI baseline at base for the audit reproductions:

| Case | Backend | Result |
| --- | --- | --- |
| `refill.slime` (max 2, 1s deadline) | JIT | `1` |
| `control.slime` (max 3) | JIT | `42` |
| `forever.slime` (max 2, no deadline) | JIT | watchdog at 3s |
| `controlforever.slime` (max 3) | JIT | `42` |
| `refill.slime` | native | `42` |
| `deadlock1.slime` (max 1) | JIT / native | hang |

## After the fix (what passes now)

- `cargo test --locked -p slime-cli --test r09_task_admission -- --test-threads=1`
  JIT assertions pass: refill max 2 and 3 with 250ms deadline and without deadline all print
  `42`; nested slot-release progress prints `42`; deadline waiter cancels without waiting 10s;
  failed sibling cancellation completes instead of hanging; nested bounded scopes print `93`;
  JIT spawn output order is `first\nsecond\nthird\n`; JIT deadlock cases report
  `task #N waits for ...` and exit nonzero. Native deadlock cases still fail because the native
  runtime file is locked (see blocker).
- Manual JIT sweep over slots 1..6 for pipeline, refill, fan-in and all-receivers graphs:
  finishable slot counts print `7`/`42`/`15`/`15`, deadlocking slot counts report tasks and waits
  and exit nonzero, none hang.
- `cargo test --locked -p slime-cranelift` — all tests pass (19 unit, 15 differential, plus
  concurrency, jit_verify, live_inputs, t10/t12b/t13/t15/t18).
- `cargo test --locked -p slime-tasks` — all 19 tests pass including 100k parked tasks,
  randomized channel/lock stress and new `r09_parked_query`.
- `cargo test --locked -p slime-cli --test fix_spawn_jit_chan --test task_trap_replay --
  --test-threads=1` — all pass (inherited capabilities, Net+Chan round trip, output capture,
  trap replay).
- `cargo test --locked -p slime-cli --test contracts_v007_sync
  chan_v007_wait_progress_and_non_scalar_payloads` — passes.
- `cargo clippy --locked -p slime-cranelift --lib --no-deps -- -D warnings` — clean.
- Loop-of-1000 spawns at `max:2` prints `1000` on JIT and native; failed loop sibling exits
  nonzero without hanging on both.

## Blocker: cannot complete native half or language plumbing while other orders hold files

`swarm.py renew R09 --agent cedar --writes ...` refuses every required path:

- `runtime/slime-rt-tasks/slime_tasks.c` and `.h`, `crates/slime-llvm/src/conc.rs` are held by
  **R08 (iris)**. Native true-deadlock reporting and the native running-limit gate require
  scheduler edits there; no allowed file can hook native task parking.
- `crates/slime-llvm/src/driver.rs` (alternative staging path for native runtime) is held by
  **R15 (pine)**.
- `crates/slime-syntax/src` (`parser.rs`/`format.rs`) is held by **R17 (jade)** in review.
- `crates/slime-lower/src/mir_lower.rs` is held by **R05 (dawn)**.
- `crates/slime-check/src/checker.rs` is held by **R03 (grove)** in review.

Consequently the public `tasks(max: N, running: M)` syntax, native running limit and native
deadlock report remain unimplemented; the committed `r09_task_admission` and `r09_task_graphs`
suites include failing native deadlock assertions as the required proof and are not weakened.

## Independent review by alder

I recommend accepting `60788ec79d43c8e19d823d506ee22c0ab3b0fb98`.
I built the CLI in a detached checkout on macOS arm64 with one Cargo
build job in 2m35s. SHA-256 of the debug CLI was
`e1383df937931623ec88af44969ff08515170250e16065f0b5bd51db9521df51`.
The trial merges against `d077135a` and `bf668e56` were clean.

Before reading the submitted tests I chose a four-child relay that
needs two slot refills, a nested join and a parked receiver. It must
produce 42 with two live children and one running permit. Reducing
the live limit to one must report the stuck task and its receive wait.
I also used an admission expression with a counted side effect and a
failure between a parked sibling and a queued assertion.

```sh
cargo build --locked -p slime-cli
python3 -B docs/v0.1.0/evidence/orders/R09/review/review.py target/debug/slime
```

All 138 independent observations passed with a 12-second execution
watchdog and a separate 90-second build limit. The nonparking control
on VM and Wasm checked the single evaluation, all 8,192 increments
and lack of overlap. JIT and native each ran five cases four times on
one, two and four workers. A sixth case on two and four workers required
two children to execute together, counted all twelve completions and
rejected more than two concurrent children.

The queued assertion and post-join sentinel never printed on failure.
The JIT preserved the first child's OutOfBounds or DivideByZero cause
under the outer Panic. Native standalone reported the scope Panic and
exited 105. Its diagnostic exposes no child code, so the native check
verifies cancellation, no spurious deadlock and the outer failure.
Independent run SHA-256 was
`8eecb806b58c1d5b0678d4e3a4306ca2d62100ca09a5c29128be2efbac16b125`.

I also repeated the single-worker CLI command above, including all
20 admission, channel, graph and replay cases, in 47.68 s of test time.
The C runtime limit suite passed ASan and UBSan. I regenerated the
30,729 representatives and read the counting and scheduler changes.
The two full representative sweeps remain the builder's evidence.

| Local log | SHA-256 |
|---|---|
| CLI | `059e08cde290dcdc15d73e17ba1404953f9014b9f82491219e9ddc4e9884b507` |
| C limit suite | `b3d1f17cb7ec02825e97424f37241ede53e002bec3f98f7bb9fa88144c66e00f` |
| Graph generation | `488cefb7f6a2f5909f0ac6f83e0c231488bdfc30d0596577b06833bc15524cb4` |
