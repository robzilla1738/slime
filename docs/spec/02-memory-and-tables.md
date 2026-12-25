# Slime specification — 02 · Memory, exclusivity and SoA tables

**v0.3 range loans** — A shared window such as `v[..]` borrows its backing
storage. A call can lend an exclusive window such as `mut a[1usize..3usize]`
from writable storage. Sibling loans must be provably disjoint when either
is exclusive. Evaluate the bounds at the argument and preserve the backing
loan through the call. A closure capturing an existing view has the same
alias restrictions as a direct argument. Loop-carried dynamic bounds
(`BoundVal::Local(k)`) are invalidated whenever `k` is reassigned or defined
inside a CFG cycle (`E_ALIAS_CONFLICT` at compile time). The vector-growth
and closure-capture defects in [examples 4 and 5](../v0.3-open-call-order.md)
were fixed at `9986c29`.

Slime achieves compile-time memory safety with **zero garbage collection**, **zero reference-counting cycles**, and **zero `'a` lifetime annotations**. Data lives in flat owned values and contiguous Structure-of-Arrays (SoA) `table<T>` collections addressed by generational handles (`Id<T>`).

---

## 1. Value Semantics & Ownership

### 1.1 Single Ownership & `@copy`
- Every value has a **single owning binding** or container slot.
- **Move by default:** Assigning or moving a non-`Copy` value (`String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>`, or structs/enums containing them) transfers ownership and invalidates the source binding. Using a moved-out binding is a compile-time error.
- **`@copy` (opt-in POD):** Structs and enums whose fields are all `Copy` may declare `@copy`. Assigning or passing a `@copy` value duplicates its bytes instead of moving it. Scalar primitives, math types (`vec2`–`vec4`, `mat2`–`mat4`), `bool`, `char`, `()`, and `Id<T>` are implicitly `Copy`.

### 1.2 Parameter Passing Modes
Functions have three explicit, lifetime-free parameter modes:

| Signature | Call Site (free `fn`) | Semantics |
| :--- | :--- | :--- |
| `x: T` | `f(x)` | Scoped, **non-escaping read view** (caller retains ownership; zero copy for large structs) |
| `mut x: T` | `f(mut x)` | Scoped, **exclusive mutable inout view** (caller must write `mut` at the call site) |
| `take x: T` | `f(take x)` or rvalue `f(make())` | **Transfers ownership** into callee (copies if `T: Copy`) |

Method receiver rules:
- `self` borrows the receiver read-only; `mut self` borrows exclusively (receiver place must be mutable, no `mut` prefix before the dot: `world.particles.retain_mut(...)`); `take self` consumes the receiver.
- **No escaping borrowed closures or references in v0.1:** Functions and structs cannot return borrowed views that outlive the call frame or store references inside structs or `@world` state. Use owned values or `Id<T>` handles instead.

### 1.3 Deterministic RAII Drops
- At scope exit, early `return`, loop `break`/`continue`, or variable overwrite, MIR drop insertion emits deterministic destructors in reverse declaration order.
- Moving a value suppresses its drop at the source location; partial moves track exact initialized fields and drop only the remaining live fields.
- Explicit field initializers in records and named enum variants evaluate in written order. The completed value uses declaration order for storage. A failing `?` skips later initializers and drops only initialized owners.
- Returning a cancellation error follows the ordinary return path. Fatal traps do not guarantee unwinding. Resources with fallible cleanup must expose an explicit operation to report failure.

---

## 2. The Law of Exclusivity

At every program point, an **exclusive mutable access** (`mut`) to a memory place must not overlap with **any other live read or write** to the same place or any aliasing prefix/descendant:

1. **Same root conflict:** `swap(mut a, mut a)` and `update(mut world, mut world.score)` are compile-time errors.
2. **Disjoint struct fields are allowed:** `step(mut world.players, mut world.particles)` is **valid** because `.players` and `.particles` are provably disjoint projections. Distinct fields such as `rows[i].x` and `rows[j].y` remain disjoint even when the indices coincide. Distinct literal array indices such as `a[0]` and `a[2]` also prove disjointness. Bounds checks still apply.
3. **Dynamic indices and tables:** The compiler treats `xs[i]` and `xs[j]` (or `table.get_mut(a)` and `table.get_mut(b)`) as potentially aliasing unless separated sequentially or accessed through checked pair APIs (`pair_mut`, `for_each_pair_mut`).
4. **No structural mutation during iteration:** Calling `table.remove(id)`, `table.insert(...)`, or `vec.push(...)` while iterating mutably over that same collection is a **compile-time error**:

```text
scene.slime:18  Cannot remove a row during mutable iteration.
  16  for id, mut p in scene.particles {
  18      scene.particles.remove(id)
          ^ table is exclusively borrowed by loop iterator `p`
help: use `scene.particles.retain_mut(|mut p| ...)` to filter in place,
      or collect IDs into a buffer and remove them after the loop.
```

---

## 3. First-Class SoA `table<T>` & Generational `Id<T>`

`table<T>` is a typed collection whose rows behave like `T` in source code while storing every field of `T` in **parallel contiguous Structure-of-Arrays (SoA) columns** automatically.

### 3.1 Internal Layout
For a `@copy struct Particle { pos: vec2, vel: vec2, life: f32, color: vec4 }`, `table<Particle>` stores:
- **Dense columns:** `pos: [vec2]`, `vel: [vec2]`, `life: [f32]`, `color: [vec4]` (packed with zero per-field wasted padding, cache-line contiguous, SIMD-vectorizable, and directly bindable to GPU buffers).
- **Slot map:** Maps `slot: u32 -> (dense_index: u32, gen: u32, alive: bool)`.
- **Reverse index:** Maps `dense_index: u32 -> slot: u32` (for O(1) swap-remove and compaction updates).
- **Deterministic free list:** LIFO/FIFO free-slot queue stored canonically inside the table so snapshot + restore preserves exact future allocation order.
- **Logical table tag:** Prevents accidentally looking up an `Id<Particle>` from `table_a` in `table_b`.

### 3.2 Generational Handles (`Id<T>`)
`Id<T>` is a `@copy` triple: `(table_tag: u32, slot: u32, gen: u32)`.
- Lookup checks **all three**: matching logical table tag, in-bounds slot, and live matching generation.
- Wrong-table or stale handles return `None` via `.get(id)` / `.get_mut(id, ...)` or trap with `GENERATION` (`4`) on unchecked indexing.
- **Generation exhaustion safety:** Each slot uses a `u32` generation counter (or `u64` opt-in). If a slot's generation reaches its maximum value, that slot is **permanently retired** and never reused—eliminating ABA aliasing bugs.
- **Branch isolation:** Across forked `Run` branches, the same slot allocated independently after the fork is not guaranteed to identify the same logical entity. Cross-branch comparisons should use explicit domain keys or recorded lineage IDs.

### 3.3 Core `table<T>` Operations

| Method | Complexity | Behavior |
| :--- | :--- | :--- |
| `table.<T>.new()` / `.with_capacity(n)` | O(1) / O(n) | Creates empty SoA table (pre-reserve before `@no_alloc` loops) |
| `len(self) -> usize` | O(1) | Number of live rows |
| `is_empty(self) -> bool` | O(1) | `len == 0` |
| `capacity(self) -> usize` | O(1) | Allocated row capacity across columns |
| `reserve(mut self, additional: usize)` | O(n) | Grows columns (may allocate — disallowed in `@no_alloc`) |
| `insert(mut self, take value: T) -> Id<T>` | Amort. O(1) | Inserts row (allocates only if `len == capacity`; use `try_insert` in `@no_alloc`) |
| `try_insert(mut self, take value: T) -> Result<Id<T>, CapacityError>` | O(1) | **`@no_alloc`**: inserts only if spare capacity exists |
| `get(self, id: Id<T>) -> Option<T>` | O(1) | Reads row if tag, slot, and generation match (returns copy for `T: Copy` or scoped view) |
| `with_mut<R>(mut self, id: Id<T>, f: fn(mut T) -> R) -> Option<R>` | O(1) | Scoped mutable access to one valid row |
| `remove(mut self, id: Id<T>) -> Option<T>` | O(n) | **Stable ordered removal** (default); preserves dense row order |
| `swap_remove(mut self, id: Id<T>) -> Option<T>` | O(1) | Explicit unordered removal (moves last row into vacated slot) |
| `retain_mut(mut self, f: fn(mut T) -> bool)` | O(n) | **`@no_alloc`**: visits each original row once; keeps rows returning `true` with stable compaction |
| `retain_id_mut(mut self, f: fn(Id<T>, mut T) -> bool)` | O(n) | Same as `retain_mut`, passing each row's `Id<T>` |
| `pair_mut<R>(mut self, a: Id<T>, b: Id<T>, f: fn(mut T, mut T) -> R) -> Option<R>` | O(1) | **`@no_alloc`**: runtime-checks both IDs valid **and `a != b`**, then grants disjoint mutable access |
| `for_each_pair_mut(mut self, f: fn(mut T, mut T))` | O(n²) | **`@no_alloc`**: visits every unordered pair `(i, j)` with `i < j` once with guaranteed disjoint mutation |
| `for_each_pair_id_mut(mut self, f: fn(Id<T>, mut T, Id<T>, mut T))` | O(n²) | Same as `for_each_pair_mut`, also passing both IDs |
| `column<C>(self, field) -> [C]` | O(1) | Zero-copy read slice of a single dense SoA column (`field` is a compile-time field selector intrinsic, not a runtime value) |
| `clear(mut self)` | O(n) | Drops all live rows and bumps generations (retains capacity) |
| `stats(self) -> TableStats` | O(1) | Exposes `len`, `capacity`, `holes`, `retired_slots`, `growth_count`, `bytes_used` |

Example: safe collision resolution + stable expiry with zero aliasing violations and zero heap allocation:

```slime
@no_alloc
fn step_arena(mut enemies: table<Enemy>, mut bullets: table<Bullet>, dt: f32) {
    enemies.for_each_pair_mut(|mut a, mut b| {
        let delta = b.pos - a.pos
        let dist_sq = delta.len_sq()
        let min_dist = a.radius + b.radius
        if dist_sq > 0.0 && dist_sq < min_dist * min_dist {
            let push = delta.normalize() * ((min_dist - dist_sq.sqrt()) * 0.5)
            a.pos -= push
            b.pos += push
        }
    })

    bullets.retain_mut(|mut b| {
        b.pos += b.vel * dt
        b.life -= dt
        b.life > 0.0
    })
}
```

### 3.4 Cross-Table Joins & Disjoint Views
Because `enemies` and `bullets` are disjoint fields/parameters, nested iteration works directly without aliasing conflicts:

```slime
for _, mut b in bullets {
    for _, mut e in enemies {
        if (b.pos - e.pos).len_sq() <= (b.radius + e.radius) * (b.radius + e.radius) {
            e.hp = e.hp.saturating_sub(b.damage)
            b.life = 0.0
        }
    }
}
```

Note: `for id, mut row in table` gives exclusive access to `table`'s row values for the duration of the loop while forbidding structural changes (`insert`/`remove`/`clear`).

---

## 4. Deterministic `Map<K, V>` and `Set<T>`

Standard hash maps with randomized seeds break deterministic replay, snapshots, and cross-target equivalence. In Slime v0.1:

- **`Map<K, V>` and `Set<T>` preserve insertion order deterministically.**
- Hashing uses a fixed, deterministic, platform-independent hash function (no OS CSPRNG seed in simulation or `Portable` profiles; keys requiring DoS-resistant hashing at untrusted network boundaries opt into explicit `Map.with_random_seed` behind `needs { Random }`).
- Iteration order and canonical snapshot serialization are identical across runs, machines, native builds, and `wasm32`.
- `remove(key)` preserves insertion order (shift-compact); `swap_remove(key)` explicitly trades order for O(1) deletion when order does not matter.

---

## 5. Transitive `@no_alloc` Enforcement

Annotating a function with `@no_alloc` guarantees it performs **zero heap allocations** on every execution path:

```slime
@no_alloc
fn mix_block(mut out: [f32], mut state: SynthState) { ... }
```

The MIR `@no_alloc` pass computes the **transitive call-graph closure** of every `@no_alloc` function and rejects:
1. Direct allocator calls (`Vec.push` that can grow, `String` growth, `Map.insert`, `table.insert` without bounded capacity—use `table.try_insert` or fixed arrays `[T; N]`).
2. Calls to any function not provably `@no_alloc`.
3. Indirect/closure calls whose target is not annotated/verified `@no_alloc`.
4. `extern "c"` calls unless explicitly audited and annotated `@no_alloc extern "c" fn ...`.
5. Returning heap-allocated values.

`@no_alloc` is also **mandatory** on all `@gpu` entry points and helpers, and recommended on all audio/DSP callbacks and inner simulation loops.

> **Note:** `@no_alloc` verifies language-level allocation paths. GPU buffer uploads, OS/driver allocations, and recorder trace buffers are tracked separately by `slime inspect` and runtime profilers.

---

## 6. Standardized Runtime Trap Codes

When a checked invariant fails at runtime (overflow, bounds, generation check, assertion, exclusivity bug, or OOM), Slime traps with a deterministic numeric code shared identically across `slime-vm`, native (`slime-rt-c`), and `wasm32` (`slime-rt-web`):

| Code | Name | Meaning |
| :--- | :--- | :--- |
| `0` | `OK` | Normal exit (no trap) |
| `1` | `OVERFLOW` | Checked integer overflow or invalid shift count |
| `2` | `DIV_ZERO` | Integer division or remainder by zero |
| `3` | `BOUNDS` | Array, slice, or vector index out of bounds |
| `4` | `GENERATION` | Stale or wrong-table `Id<T>` handle lookup |
| `5` | `PANIC` | Explicit unrecoverable panic / `unwrap` on `None` or `Err` |
| `6` | `ASSERT` | Failed `assert` statement |
| `7` | `OOM` | Allocator exhaustion |
| `8` | `UNREACHABLE` | Reached supposedly unreachable branch |
| `9` | `EXCLUSIVITY` | Runtime exclusivity / `pair_mut` same-ID trap (where unchecked) |
| `10` | `ALIGNMENT` | Misaligned memory or GPU buffer access |
| `11` | `WRONG_TABLE` | `Id<T>` handle belongs to a different `table<T>` instance |
| `12` | `GENERATION_EXHAUSTED` | Table slot generation counter exhausted (slot retired) |
| `13` | `INVALID_ENUM_TAG` | Invalid enum or `Result`/`Option` discriminant at ABI boundary |
| `14` | `MISSING_CAPABILITY` | Required host capability absent at runtime |
| `15` | `INVALID_REFINEMENT` | Failed `where` refinement predicate or invalid range step |
| `16` | `ALLOCATION_IN_NO_ALLOC` | Allocation attempted inside a `@no_alloc` boundary |
| `17` | `WORLD_CONSTRAINT` | Failed `@world` state invariant or constraint check |

In `slime dev` and `slime-vm`, traps include full source spans, expressions, and active tick context. In size-optimized release WASM/native builds, string formatting panic tables are stripped and only compact numeric trap codes are emitted.
