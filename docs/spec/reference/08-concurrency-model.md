# Slime Reference — 08 · Concurrency and Structured Task Model

This chapter consolidates Slime's concurrency rules across `docs/spec/02-memory-and-tables.md` (§2.1–§2.5), `crates/slime-tasks/`, and Core Slime `R7` (`formal/semantics/CORE-SLIME.md`). Rule identifiers link from [`docs/spec/generated/rule-index.md`](../generated/rule-index.md).

## 1. Execution Model (`SL-CON-001`)

Slime uses **structured concurrency**. Every asynchronous or parallel task belongs to an enclosing lexical `tasks { ... }` scope or `par for` loop and completes before control exits that scope.

- **`tasks { spawn { ... } ... }`**: launches child tasks that must appear directly at the top level of the `tasks` block (`E0424` otherwise). An optional admission cap (`tasks(max: N)`) requires `N >= 1` (`E0424`).
- **`par for item in iter { ... }`**: data-parallel loop over ranges, slices, `Vec<T>`, or fixed arrays (`[T; N]`). Disjoint updates and reductions merge deterministically; structural aliasing fails with `E0421` or `E0404`.
- **No orphan tasks**: leaving a `tasks` block joins all spawned children on normal exit, early return, or trap.

```slime,run
test "structured tasks join and channel transfer" {
    let ch: Chan<i32> = Chan.bounded(2usize)
    tasks {
        spawn { let _ = ch.send(19i32) }
        spawn { let _ = ch.send(23i32) }
    }
    let a = ch.recv().unwrap()
    let b = ch.recv().unwrap()
    assert a + b == 42i32
}
```

## 2. Capture, Transfer, and Data-Race Freedom (`SL-CON-002`)

Every value captured by `spawn` or moved across a `Chan<T>` / `Lock<T>` satisfies static exclusivity and `Send` / transfer rules:

- Shared immutable outer borrows (`str`, `[T]`, read-only `Vec<T>` slices, `Shared<T>`, `AtomicU64`, `AtomicBool`, `Chan<T>`, `Lock<T>`) remain borrowed until the enclosing `tasks` scope joins.
- Mutating or moving an outer local while a `tasks` borrow is live is rejected (`E0421`, `E0409`).
- Capturing raw mutable pointers (`MutPtr<T>`) in `spawn` is rejected (`E0420`).
- Non-`Send` payloads (such as borrowed `str` views inside `Chan<str>`) are rejected (`E0425`).
- Generic functions and callbacks propagate task and transfer requirements explicitly (`E0425`, `E0318`).

```slime,compile_fail(E0425)
pub fn bad_chan() {
    let _c: Chan<str> = Chan.bounded(4usize)
}
```

## 3. Synchronization Primitives (`SL-CON-003`)

| Primitive | Ownership / Safety Rule | Real-Time / Suspension Class |
| :--- | :--- | :--- |
| `Chan<T>` | Bounded FIFO (`Chan.bounded(cap)`); `T` must be `Send` (`E0425`); `try_send`/`try_recv` never park | `send`/`recv` are `MayPark` (`E_PARK_IN_REAL_TIME` inside `@real_time`) |
| `Lock<T>` | Guarded via inline closure `lock.with(\|mut x\| ...)` (`E0422` rejects non-inline closures); `T` must be `Send` | `MayPark` / blocking forbidden in `@real_time` (`E_BLOCKING_IN_REAL_TIME`) |
| `AtomicU64` / `AtomicBool` | Acyclic lock-free atomic reads/writes/RMW; explicit ordering in C primitives | `AtomicU64Drop` / `AtomicBoolDrop` flagged in `@real_time` (`E_ALLOC_IN_REAL_TIME`) |
| `Shared<T>` | Acyclic atomic refcounted value; rejects interior mutability, `FnOnce`, and `dyn Trait` | Heap-backed; rejected inside `@no_alloc` and `@gpu` |

## 4. Cleanup, Cancellation, and Failure Propagation (`SL-CON-004`)

- **`defer` / `errdefer`**: scoped cleanup statements run in strict LIFO order on normal exit, early `return`, `break`, `?`, or trap propagation (`errdefer` runs only on error/trap exits). Moving out of a `Drop`-bearing value is rejected (`E_MOVE_OUT_OF_DROP`).
- **`@linear` across tasks**: `@linear` handles captured by `spawn` require explicit `@on_cancel` cleanup (`E0423`).
- **Child trap propagation**: if any child traps inside `tasks { ... }`, sibling tasks are cancelled and joined before the scope propagates the failure (`Panic` trap code `5` in Core Slime `R7`).

## 5. Deterministic Scheduling and Replay (`SL-CON-005`)

- `slime-tasks` supports deterministic cooperative scheduling (`ScheduleMode`) and host multicore workers (`TaskPool`, `TaskScope`, `race_tasks`, `select_recv`, `run_with_deadline`).
- Scalar VM tests and proofs accept `--sims N` (`slime test`, `slime prove`, `slime keep`) to explore `N` additional serial sibling orders with deterministic choice history digests.
- **Unfinished / explicitly bounded scope**:
  - Core Slime `R7` models `tasks(max: N)` admission legality and trap propagation sequentially; blocking channel waits and arbitrary interleavings are verified by `slime-tasks` (`S01`) rather than Core Slime v1.
  - `--sims N` explores serial sibling orders without mid-task preemption and cannot reorder a recorded clock fixture.
  - WebAssembly standalone targets without shared-memory threading reject blocking channel waits.
