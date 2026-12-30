# Core Slime v1 — written meaning

Core Slime is the small reference language used by H03.  It keeps the
ownership, view, loan, effect, trap and task rules that Slime's backends must
agree on, while leaving out syntax sugar, traits, generics, GPU shaders and
the standard library.  There is one plain interpreter written for this
document ([core_interp.py](core_interp.py)), a rule-formalization in Lean 4
([lean/CoreSlime.lean](lean/CoreSlime.lean), [lean/Eval.lean](lean/Eval.lean))
and a direct Slime translator ([slime_translate.py](slime_translate.py)).
The interpreter and translator share no code with the Slime compiler.

The formal statements in this directory are versioned with this document.
Rule identifiers below (`R1`…`R11`) are referenced by
[features.json](features.json), which is the bridge to H04's feature table.

## 1. Syntax

A Core Slime source file is a single S-expression `(program fn*)`; `;` starts
a line comment.  Function forms are:

```text
(fn  name ((param type) ...) -> type [clauses] body)
(pub fn ...)                           ; public boundary
param  := x:Type | (mut x Type) | (take x Type)
clauses := (from param)? (uses Effect*)?
type   := Int | Bool | Unit | Buf | View | MView
```

`probe` is the entry function (no parameters, returns `Int`, exported to
every backend).  `Buf` is an owned `Vec<i32>`; `View` is a shared slice
view; `MView` is an exclusive mutable slice view.  Expression forms:

```text
int literal | true | false | variable
(do e*) (let [mut] x init body) (if c t e) (assert c)
(add|sub|mul|div|eq|lt|le a b)
(buf) (len e) (get e i) (set! e i v) (push! e v) (clear! e)
(view e) (mview e) (move e)
(call f a*) (clock)
(tasks [(max N)] (spawn e)*)
```

Integer literals and all checked arithmetic are 32-bit signed (`i32`).
Strings and generic collections are outside Core Slime v1.

## 2. Values, heap and rules

### R1 — Values and types

- `Int`, `Bool` and `Unit` are copyable scalar values.
- `Buf`, `View` and `MView` are non-copy ownership/borrow values.
- Each `Buf` is a heap object with an element list, `alive` flag and
  monotonically increasing `epoch`.  A local binding owns a `Buf`; scopes drop
  owned buffers in reverse creation order and mark them dead.
- A `View` or `MView` records `(object id, epoch at creation, kind)`.
  It is readable only while its owner is alive and its epoch still equals the
  owner's epoch.

### R2 — Moves

- `(move x)` transfers ownership from an owned `Buf` binding `x` (a local or a
  `take` parameter).  The source binding becomes moved.  `take` arguments to
  functions receive ownership; all other value bindings own fresh `Buf`s.
- Reading or moving a moved binding is rejected statically (`C0201`, Slime
  `E0407`).  In the interpreter, executing it without static checking traps
  `UseAfterMove`; no stale value is read.
- Moving bumps the buffer epoch, so any view created before the transfer is
  stale.  A static move while a view loan is live is `C0202` (Slime `E0404` or
  `E0409`).

### R3 — Views and loans

- `(view x)` requires `x: Buf` and creates a shared `View`.
  `(mview x)` requires a mutable writable `Buf` binding and creates an
  exclusive `MView`; the binding of an `MView` must be `let mut`.
- A view's loan starts at its binding and lasts through the last (source-order)
  use of that view, including a use inside a `spawn` body (the loan lasts
  until the enclosing `tasks` scope joins).  A view that is never used has no
  live loan interval.
- Shared loans may overlap each other.  Any overlap between an exclusive loan
  (`MView`) and any other loan, or between two exclusive loans, is rejected
  (`C0202`, Slime `E0404`/`E0409`/`E_ALIAS_CONFLICT`).  Two different views
  of the same owner with disjoint last-use intervals are legal.
- `(call f x)` where `f` returns `View` with `(from p)` creates a shared loan
  on the owner passed at parameter `p`; the result must be bound with `let`.
  A returned view must be the `from` parameter itself or `(view p)` for a
  `Buf` parameter; otherwise the view escapes (`C0203`, `E0409`).

### R4 — Mutation and exclusivity

- Direct `push!`, `clear!`, `set!` on a `Buf` require a mutable writable
  binding: a `let mut` local, or a `mut` parameter.  `let mut` on an `MView`
  is required to write through it with `set!`.
- Any direct mutation, `mut` call argument, or move at a source position
  inside a live loan's `[start, last-use]` interval is rejected (`C0202`;
  Slime `E0404`/`E0409`).  Mutation through an `MView` is permitted for its
  own loan and conflicts with any other live loan on the same owner.
- A direct read of the owner (`len v`, `get v i`, or passing `v` to a read
  helper) while an exclusive `MView` loan is live is also rejected (`C0202`;
  Slime `E0404`).  The holder's own `len/get/set` through the `MView` remain
  valid, as do direct owner reads after the last use of the `MView` and
  direct reads while only shared views are live.  A use of an `MView` extends
  its loan through the full enclosing `set!`/`get`/`len` expression, including
  index and value subexpressions.
- Every write increments the owner epoch and invalidates older views;
  writing through an `MView` updates that view's epoch to the new value so the
  same view remains usable until its last use.  In unchecked interpreter
  execution a stale view traps `StaleView` and a shared-view write traps
  `Exclusivity`.
- Calling a `mut` parameter requires a mutable writable binding; otherwise
  `C0103` (Slime `E0405`/`E0406`).

### R5 — Effects

- `Clock` is the only supported Core Slime effect; `(clock)` is its single
  operation, producing `Int 7` under the deterministic fixed provider
  (`Clock.Fixed(dt: 0.25f32)`).  No `Fs`, network, store or other capability
  operation or provider exists in Core Slime v1.  The parser recognises the
  name `Fs` only so the checker can report `C0303` for an explicit
  unsupported declaration (never an accepted or executable program).
- A function's transitive effects include its direct `clock` uses, declared
  effects and the transitive effects of called functions, including calls
  inside `tasks`. Callers rely on a declared interface even if the current
  body happens to return a constant.
- A private function without `(uses ...)` has its effects inferred (legal in
  Slime and Core Slime).  If a function gives `(uses ...)`—including the
  explicit empty `(uses)`—all transitive effects must be listed (`C0302`).
  A **public** function (other than the provider-wrapped `probe` entry) must
  list all transitive effects (`C0301`, Slime `E0315`).
- Translation keeps an explicit `uses` clause verbatim, including
  `uses { }`, and emits functions that carry any explicit `uses` clause as
  `pub fn`.  Slime enforces explicit declarations at public boundaries, so
  both `C0301` and `C0302` surface as `E0315` instead of being silently
  inferred.  `probe` receives the deterministic
  `with { Clock.Fixed(0.25f32) } { ... }` wrapper whenever any function uses
  `Clock` literally or declares `(uses Clock)`, so declared-only effects
  still have a provider. If `probe` explicitly declares its effects, the
  translator emits its original body and declaration as a separate public
  function. The exported entry calls it under the provider. This preserves
  the explicit boundary, including an empty declaration. Core rejects
  unsupported effects with `C0303`. A call requiring `Fs` produces Slime
  `E0315` because the exported entry has no such provider.

### R6 — Checked arithmetic and traps

- `add/sub/mul/div` trap `Overflow` when the signed 32-bit result leaves
  `[-2^31, 2^31-1]`; division by zero traps `DivByZero`; `INT_MIN / -1` traps
  `Overflow`.  Integer division truncates toward zero.
- `(get v i)` traps `Bounds` when `i < 0` or `i >= len(v)`.
- `(assert false)` traps `AssertFailed`.
- Slime trap labels observed on VM/JIT/native: `IntegerOverflow`,
  `DivideByZero`, `OutOfBounds`, `AssertFailed`, `Panic` for a task panic.
  Wasm reports every host trap as the generic `unreachable` exception; the
  runner therefore compares "trap occurred" on Wasm and requires the exact
  label on VM/JIT/native.

### R7 — Scoped tasks

- `(tasks [(max N)] (spawn e)*)` evaluates each child expression (which must
  produce `Int`), joins all children, and returns the checked-32-bit sum of
  child results.  `max N` must be at least 1 (`C0402`, Slime `E0424`).
- Children may read outer scalars, views and outer `Buf` owners (immutable or
  read-only during the tasks scope), including child `len`/`get`, a `view`
  created inside the child, and passing an outer `Buf` to a read-only helper.
  They may not move or mutate an outer binding, `mview` an outer owner, pass
  an outer owner as `mut`/`take`, or capture an outer `MView` (`C0401`;
  Slime `E0421`/`E0409`).  A parent mutation after the join sees all child
  uses as finished, so a view whose last use is inside a child may be
  followed by parent mutation.
- In translated Slime, every outer `Buf` binding that children only read is
  bound to a shared slice alias before the `tasks` statement
  (`let __core_cap_N_bid: [i32] = v.as_slice()`), and child references use
  that alias.  Slime therefore never captures an owned `Vec` directly across
  the task scope.  Read-only `Buf` parameters translate as `[i32]` slices so
  captured aliases can be passed to read helpers without type mismatch.
- A trap in any child stops remaining children, joins the scope, and is
  reported as `TaskPanic` (`Panic` on Slime).  The deterministic reference
  model evaluates children in spawn order; accepted generated programs use
  order-independent sums, so all legal schedules have the same result.
- The reference model covers `tasks(max: N)` admission legality but does not
  model blocking channel waits or interleaving races; those belong to the S01
  task contract.

### R8 — Static diagnostics

The Core checker (`core_check.py`) emits stable categories:

| Core code | Meaning | Slime diagnostic family |
| --- | --- | --- |
| `C0100` | type mismatch / unsupported type | `E0301` |
| `C0101` | unknown name or function | `E0211`/`E0301` |
| `C0102` | wrong argument count | `E0301` |
| `C0103` | mutation through immutable or non-`mut` place | `E0405`, `E0406` |
| `C0104` | ownership form error (missing move, moved borrowed value, temporary view) | `E0401`/`E0407`/`E_MOVE_OUT_OF_BORROW`; moving a read `Buf` parameter slice is `E0301` |
| `C0105` | bad signature | `E0301` |
| `C0201` | use of moved value | `E0407` |
| `C0202` | overlapping loan / mutation, move or direct read while conflicting loan live | `E0404`, `E0409`, `E_ALIAS_CONFLICT` |
| `C0203` | invalid returned view / view escape | `E0409` |
| `C0301` | public boundary missing effect declaration | `E0315` |
| `C0302` | declared `uses` misses a transitive effect | `E0315` |
| `C0303` | unsupported effect declaration (e.g. `Fs`) | `E0315` if the effect reaches the exported entry |
| `C0401` | invalid task capture/mutation of outer binding | `E0421`, `E0409` |
| `C0402` | `tasks(max: 0)` or negative limit | `E0424` |

The checker uses source-order, path-insensitive loan intervals.  It is
conservative: a legal Slime program that branches around a mutation and a
later view use can be rejected if the source-order intervals overlap.  The
generated accepted corpus and hand fixtures are valid under both rules.

### R9 — Plain reference interpreter

`core_interp.py` is a direct tree-walking evaluator with no compiler imports.
It keeps an explicit heap, per-binding cells (`value`/`moved`), view epochs,
live-task sequential evaluation and an effect trace.  It checks static rules
first by default; `--no-check` skips them and demonstrates that ownership
misuse still traps rather than reading freed or stale data.  Its step limit
is a resource guard, not a language feature.

### R10 — Translation to concrete Slime

| Core Slime | Concrete Slime |
| --- | --- |
| `Int`/`Bool`/`Unit` | `i32`/`bool`/`()` |
| `Buf` | `Vec<i32>` |
| `View`/`MView` | `[i32]` |
| `fn f(take x: Buf)` | `fn f(take x: Vec<i32>)` |
| `fn f(mut x: Buf)` | `fn f(mut x: Vec<i32>)` |
| `fn f(x: Buf)` read | `fn f(x: [i32])` (slice view; callers may pass `Vec<i32>`) |
| `movable local` | `let [mut] x: Vec<i32> = ...` |
| `(view x)` | `x.as_slice()` |
| `(mview x)` | `x.as_mut_slice()` (no type annotation: the compiler's mutable-slice annotation quirk is avoided) |
| `(move x)` | `x` in a `let`/return; `take x` at a `take` call |
| `(get v i)` | `v[__core_idx(v.len(), i)]` |
| `(push! v x)` | evaluate `x` once into a local before `v.push(local)` starts its exclusive loan. Integer literals can be passed directly. |
| `(set! v i x)` | `v[__core_idx(v.len(), i)] = x` |
| `(len v)` | `v.len().to_i32()` |
| `(clock)` | `__core_clock_tick()` (`uses { Clock }`, returns 7 under `Clock.Fixed(0.25f32)`) |
| `(tasks ...)` | `Chan<i32>` bounded by child count; `tasks { spawn { send } }`; join; `recv` each; checked sum |
| `probe` | `@export("probe") pub fn probe() -> i32`, Clock provider wrapped when any Clock use or declared `uses Clock` exists |
| function with explicit `(uses ...)`, including `(uses)` | `pub fn ... uses { ... }` or `uses { }` (enforces `C0302` as E0315) |
| unsupported `(uses Fs)` (invalid Core) | preserve the declaration and the original call graph. An unprovided call from the entry triggers E0315. |
| outer `Buf` read in a task child | `let __core_cap_N_bid: [i32] = v.as_slice()` before `tasks`; child references use the alias |
| read helper call on an outer `Buf` in a child | pass the `[i32]` capture alias to `fn f(x: [i32])` |
| `(move b)` on a read `Buf` parameter (invalid) | conversion to `Vec<i32>`, rejected as E0301 (`C0104`) |
| Generated value batch | one module with `__core_case_N` functions. OR the bitwise XOR of each i32 result and its expected value. Only all-equal batches yield zero. |

`__core_idx` triggers a real Slime `OutOfBounds` trap for negative or too-large
indices before the array access.  The generated tasks pattern is valid on VM,
JIT, native and Wasm without parked waits.

### R11 — Supported effect rows

Core Slime v1 supports only `Clock` (R5).  `Fs` and every other capability
name are outside the supported row set: the parser accepts `Fs` only to let
the checker report `C0303` for an explicit declaration, and no accepted Core
Slime program can contain an `Fs` operation. Concrete Slime supports `Fs`.
It accepts an uncalled function declaring the effect, while Core rejects
even that declaration. The translator never inserts extra calls to force
matching diagnostics. When the entry calls the function, both checkers
reject the program under the fixed provider.

## 3. Lean 4 statement

`lean/CoreSlime.lean` states the types, cells, buffers, views, loans, effect
rows, traps and task-scope result function, and proves (without `sorry`):

- `checkedAdd_spec`, `checkedAdd_max_one`, `checkedDiv_zero`,
  `checkedDiv_min_neg_one`, `sub_overflow_example`, `mul_overflow_example`;
- `moved_cannot_be_read`, `no_read_after_move` (a moved cell cannot be read);
- `dropped_view_unreadable`, `moved_view_unreadable`,
  `write_invalidates_old_views`, `write_keeps_live`, `live_buffer_bounds`;
- `shared_shared_not_conflicting`, `exclusive_conflicts_with_any`,
  `read_during_exclusive_loan_conflicts`, `wellFormed_no_conflict` (a
  well-formed loan table forbids conflicting exclusive/shared overlaps);
- `effectSubset_mem` (declared effect rows contain all used effects);
- `declared_effect_reaches_callers` (a declared effect contributes even
  when the current body has no direct operation);
- `wrapping_add_commutes` (finite modular addition for the H04 projection);
- `spawn_empty`, `spawn_trap_propagates`, `spawn_cancels_siblings`,
  `spawn_single_value` (task join sums and trap cancellation).

`lean/Eval.lean` gives the executable operational semantics mirroring
`core_interp.py`; `lean_bridge.py` runs hand-written and generated programs
through it and compares exact value/trap tokens.  Full progress/preservation
for all ownership and task interleavings, checker extraction and the
ten-million comparison belong to C02 and are deliberately not claimed here.
