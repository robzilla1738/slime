# 08 · Task runtime

- Contract: `slime.tasks`
- Version: **1**
- Encoding: canonical JSON envelope
- Sides: **A** `sides/a.py` (trace emitter) → **B** `sides/b.mjs` (reference bounded state machine)
- Unblocks: S01, H11; admission, channels, cancellation, traps and deterministic failure selection

## Types

A `TaskTrace` payload is `{ scope: u64, max_children: u32, events: TraceEvent[] }`.

- Task ids, scope ids, channel ids and tickets are positive integers. Task ids are unique in a trace.
- `TraceEvent` has a dense `seq` starting at 1 and one of these kinds (exact keys):

| kind | keys | meaning |
| --- | --- | --- |
| `spawn` | `seq, task, parent: id\|null` | create a child in state `ready`; parent must exist and be live |
| `admit` | `seq, task` | `ready -> running`; occupies one of `max_children` active slots |
| `park` | `seq, task, reason: chan_recv\|chan_send\|lock\|timer` | `running -> parked` (keeps its slot) |
| `wake` | `seq, task, reason: chan_ready\|lock_ready\|timer` | `parked -> running` |
| `chan_send` | `seq, task, chan, value, ticket` | running task pushes a delivery; ticket is 1,2,... per channel |
| `chan_recv` | `seq, task, chan, ticket, value` | running task consumes the FIFO head with matching value and ticket |
| `chan_close` | `seq, task, chan` | close a channel with no pending sends |
| `complete` | `seq, task, result` | `running -> done`; releases its slot |
| `trap` | `seq, task, message` | `running|parked -> trapped`; cancels live siblings and records failure |
| `cancel` | `seq, scope` | cancel all live tasks in the scope (`cancelled`) |
| `scope_exit` | `seq, scope` | last event; every task must be terminal |

State machine rules checked by Side B:

1. **Admission:** `admit` requires state `ready` and fewer than `max_children` active slots (a task in `running` or `parked` holds a slot). A finished sibling releases its slot, so the next `admit` succeeds even if a sibling sleeps. Over-limit fails `E_TASK_CAPACITY`.
2. **Channels:** sends carry a per-channel monotonic ticket starting at 1; receives consume the matching FIFO head; delivery count increments once per receive. Wrong ticket/value/pending state fails `E_TASK_CHANNEL`.
3. **Cancellation and traps:** a trap marks the task `trapped`, cancels every other live task (`cancelled`), and sets scope outcome `trapped`; if several tasks trap, `failure_selector` is the lowest trapped task id. Otherwise outcome is `cancelled` if a cancel event occurred, else `ok`. Illegal transitions fail `E_TASK_STATE`; unknown tasks `E_TASK_UNKNOWN`; wrong scope `E_TASK_SCOPE`.
4. **Structured exit:** `scope_exit` must be the final event, match `scope`, and all tasks must be terminal; `live_tasks` is 0. Channels serialize per contract so no data race is possible on the wire.

## Example

Scope 1 with `max_children = 2`: tasks 1 and 2 admitted; task 3 spawned while full; task 1 parks on `chan_recv(chan 9)`; task 2 sends `7` on chan 9 (ticket 1); task 1 wakes and receives `7`; task 2 completes, freeing a slot; task 3 is admitted; task 3 traps (`"child failed"`), cancelling task 1 and selecting failure 3; scope exits.

Side A stamps sequences and channel tickets; Side B returns:

```json
{
  "outcome": "trapped",
  "live_tasks": 0,
  "deliveries": 1,
  "task_states": {"1": "cancelled", "2": "done", "3": "trapped"},
  "cancelled": [1],
  "failure_selector": 3
}
```

## Tiny stub

- `sides/a.py` validates event shapes, adds dense `seq` and per-channel send/recv tickets, and emits the trace envelope. Malformed input fails with `E_TASK_STRUCTURE`.
- `sides/b.mjs` runs the bounded reference state machine above, checking every transition, capacity, channel handoff, trap/cancel rule and scope exit. It handles `cancel`, `trap`, `chan_close` and all listed kinds.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Receive value mutated to `8` → `E_TASK_CHANNEL`; send ticket mutated to `2` → `E_TASK_CHANNEL`; wake on a non-parked task → `E_TASK_STATE`; `max_children = 1` with two admitted tasks → `E_TASK_CAPACITY`.
- Unknown event kind / `max_children = 0` / channel 0 from input → `E_TASK_STRUCTURE`.
