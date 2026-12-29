# 08 · Task runtime

- Contract: `slime.tasks`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (trace emitter) → **B** `sides/b.mjs` (reference bounded state machine)
- Unblocks: S01, H11; admission, channels, cancellation, traps and deterministic failure selection

## Types

A `TaskTrace` wire payload is `{ scope: u64, max_children: u32, events: TraceEvent[] }`.

- Task ids, scope ids, channel ids, tickets and `max_children` are positive integers. Task ids are unique in a trace. `seq` is dense starting at 1 in event order.
- `TraceEvent` kinds and exact keys:

| kind | keys | transition |
| --- | --- | --- |
| `spawn` | `seq, task, parent: id\|null` | create task in state `ready`; parent (if not null) must exist and be non-terminal; duplicate task id fails `E_TASK_STATE` |
| `admit` | `seq, task` | `ready -> running`; active slots are tasks in `running` or `parked`; if active >= `max_children` fail `E_TASK_CAPACITY`; other state fails `E_TASK_STATE` |
| `park` | `seq, task, reason: chan_recv\|chan_send\|lock\|timer` | `running -> parked` (parked keeps its slot) |
| `wake` | `seq, task, reason: chan_ready\|lock_ready\|timer` | `parked -> running` |
| `chan_send` | `seq, task, chan, value, ticket` | task `running`, channel open, `ticket == next send ticket` (per channel starting at 1, incremented per send), enqueue delivery; failures `E_TASK_STATE` / `E_TASK_CHANNEL` |
| `chan_recv` | `seq, task, chan, ticket, value` | task `running`, channel exists, FIFO head matches both `value` and `ticket`, pop and increment deliveries; failures `E_TASK_CHANNEL` |
| `chan_close` | `seq, task, chan` | task `running`, channel exists, not closed, FIFO queue empty; then mark closed |
| `complete` | `seq, task, result` | `running -> done` (releases its slot) |
| `trap` | `seq, task, message` | `running\|parked -> trapped`; immediately cancels every other non-terminal task (`cancelled`) and sets outcome `trapped`; sets `failure_selector` to this task's id |
| `cancel` | `seq, scope` | `scope` must equal payload scope (`E_TASK_SCOPE`); marks every non-terminal task `cancelled`; outcome becomes `cancelled` unless already `trapped` |
| `scope_exit` | `seq, scope` | must be the final event; `scope` must match; every task must be terminal (`E_TASK_STATE` otherwise) |

Resolution of failure selection: cancellation is **immediate** in v1, so after the first `trap` every sibling is already `cancelled`; a later event on a cancelled task (including another `trap`) fails `E_TASK_STATE`. Therefore a valid v1 trace contains at most one `trap`, and `failure_selector` is that trapped task's id (or `null` when no task trapped). Events after `scope_exit` fail `E_TASK_STATE`; a trace without `scope_exit` fails `E_TASK_STATE`. Unknown tasks fail `E_TASK_UNKNOWN`; malformed shapes/unknown kinds fail `E_TASK_STRUCTURE`; wrong `seq` fails `E_TASK_SEQUENCE`.

Side B result (`schema.json` `$defs.result`):

```json
{
  "outcome": "ok|trapped|cancelled",
  "live_tasks": 0,
  "deliveries": 0,
  "task_states": {"<task id>": "done|trapped|cancelled"},
  "cancelled": [1],
  "failure_selector": 3
}
```

- `outcome`: `trapped` if any trap occurred, else `cancelled` if a cancel occurred, else `ok`.
- `live_tasks` is 0 at exit; `deliveries` counts successful `chan_recv` events.
- `task_states` maps every spawned task id (string key) to its final terminal state; `cancelled` lists cancelled task ids sorted ascending; `failure_selector` is the trapped task id or `null`.

### Side A input

Input is `{scope, max_children, events: [ ... ]}` where each input event has the kind's fields from the table **except** `seq` and `ticket`. Side A validates shapes/types, stamps `seq = index + 1`, and stamps per-channel `ticket`: the k-th `chan_send` on a channel gets ticket `k`, and independently the k-th `chan_recv` on a channel gets ticket `k` (both starting at 1). It does not run the state machine; bad shape fails `E_TASK_STRUCTURE`.

## Example

Scope 1 with `max_children = 2`: tasks 1 and 2 admitted; task 3 `ready` while full; task 1 parks on `chan_recv(chan 9)`; task 2 sends `7` on chan 9 (ticket 1); task 1 wakes and receives `7`; task 2 completes, freeing a slot; task 3 is admitted; task 3 traps (`"child failed"`), cancelling task 1; scope exits. Side B returns:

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

- `sides/a.py` validates event shapes, adds dense `seq` and per-channel send/recv tickets, and emits the trace envelope (`E_TASK_STRUCTURE` on malformed input).
- `sides/b.mjs` runs the bounded reference state machine above, checking every transition, capacity, channel handoff, trap/cancel rule and scope exit. It handles `cancel`, `trap`, `chan_close` and all listed kinds.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Receive value mutated to `8` → `E_TASK_CHANNEL`; send ticket mutated to `2` → `E_TASK_CHANNEL`; wake on a non-parked task → `E_TASK_STATE`; `max_children = 1` with two admitted tasks → `E_TASK_CAPACITY`.
- Unknown event kind / `max_children = 0` / channel 0 from input → `E_TASK_STRUCTURE`.
