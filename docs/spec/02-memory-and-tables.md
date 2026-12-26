# Slime Specification — 02 · Memory, Views, Exclusivity, SoA Containers, and `@linear` (v0.5)

Slime achieves compile-time memory safety with **zero garbage collection**, **zero reference-counting cycles**, and **zero `'a` lifetime annotations**. Data lives in flat owned values, lifetime-free returned/aggregate views (`view T`, `view struct`, `StrSpan`, `Owned<V>`), handle-free dense SoA `columns<T>`, and generational `table<T>` collections (`Id<T>`).

---

## 1. Value Semantics, Ownership & Recursive Drops

### 1.1 Single Ownership & `@copy`
- Every value has a single owning binding or slot.
- **Move by default:** Assigning or moving `String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>`, `columns<T>`, or structs/enums containing them transfers ownership and invalidates the source (`E0407` on reuse).
- **`@copy` (opt-in POD):** Valid only when every field is `Copy` (`E0401` otherwise). Scalars, math vectors/matrices, `bool`, `char`, `()`, and `Id<T>` are implicitly `Copy`.

### 1.2 Parameter Passing Modes
| Signature | Call Site (free `fn`) | Semantics |
| :--- | :--- | :--- |
| `x: T` | `f(x)` | Scoped, non-escaping read view (caller retains ownership) |
| `mut x: T` | `f(mut x)` | Scoped, exclusive mutable inout view (`mut` required at call site, `E0406`) |
| `take x: T` | `f(take x)` or rvalue | Transfers ownership into callee (copies if `T: Copy`) |

Method receivers follow `self`, `mut self` (no `mut` before the dot), and `take self`. Built-in `print`/`println` borrow `String` without consuming it.

### 1.2.1 Lifetime-Free Returned Views (`view` / `mut` / `from`)
- Functions may return **`view T`**, **`mut T`**, `str`, `[T]`, `Option<view T>`, `Result<str, E>`, or tuples tied automatically to `self` or a single borrowable parameter via bitmask return-loan tracking (`slime-check/src/views.rs`).
- Multi-source functions, `let` bindings, and view-carrying parameters declare contextual **`from a, b`** (`E0409` on undeclared/unknown sources, `E0404` on conflicting mutation of a source while the view is live).
- Direct place mutation works through returned mutable views (`shop.item_mut().stock += 2u32`).

### 1.2.2 Zero-Copy `view struct`, Spans & `Owned<V>`
- Plain `struct` rejects borrowed views (`E0401`). Annotate call-scoped aggregates **`view struct Name { ... }`** (rejects `mut` views with `E0405`); `Vec<Token> from src` tracks union loans across pushed views.
- **`StrSpan`** (8 B `@copy`), **`ByteSpan`** (8 B `@copy`), and **`StrSpan64`** (16 B `@copy`) store checked offsets into a backing buffer via **`buf.span_of(sub)`**, **`buf.span64_of(sub)`**, and **`buf.slice(span)`** (O(1) provenance check trapping `OutOfBounds` on foreign buffers).
- **`Owned<V>`** (`Owned.parse(take raw, |src| ...)`) freezes an immutable backing buffer alongside `V` (`[value: V, buf: Buffer<u8>]`, dropping `value` before `buf`) so zero-copy ASTs/DOMs move across functions and live in `Vec`/`Map` with zero `'a` bounds and zero field-read bounds checks. `Owned.parse` accepts `V` or `Result<V, E>` (rejecting borrowed views in `E` and unverified/non-inline closures with `E0409`).

```slime,run
view struct Token { text: str, span: StrSpan }

fn make_tok(src: str) -> Token from src {
    Token { text: src, span: src.span_of(src) }
}

test "view struct, StrSpan, and Owned.parse" {
    let raw = String.from("hello")
    let owned = Owned.parse(take raw, |src| make_tok(src))
    assert owned.view().text == "hello" && owned.view().span.len == 5u32
}
```

### 1.3 Non-`Copy` `Vec<T>` Place Indexing
- Non-`Copy` `Vec<T>` elements may be indexed in place to read `Copy` fields (`v[i].age`, `v[i].meta.score`), borrow fields or elements (`v[i].name.len()`, `v[i].name.as_str()`, `v[i].name == "alice"`, `println(v[i].name)`, `greet(v[i])`), and mutate in place (`v[i].age = 31`, `v[i].name = String.from("bob")`, `v[i].children.push(...)`), with deterministic `BOUNDS` traps on out-of-range indices.
- Moving out a whole non-`Copy` element (`let p = v[i]`, `take v[i]`), moving a non-`Copy` field (`let s = v[i].name`), or calling `v.get(i)` still fails with `E0401`. Escaping views (`let s = v[i].name.as_str()`) fail with `E0409`.

### 1.4 Deterministic RAII & Recursive Heap Containers
- MIR inserts destructors in reverse declaration order at scope exit, early `return`/`?`, `break`/`continue`, or overwrite. Field initializers evaluate in written order; a failing `?` drops only initialized owners.
- **Recursive heap-backed types (`Vec<Node<T>>`, `table<Node<T>>`, `columns<Node<T>>`, `Map<K, Node<T>>`):** Cycles routed through heap indirection have finite element stride and emit exact multi-level recursive drop glue across all backends. Direct unboxed value cycles fail with `E0408`.

---

## 2. The Law of Exclusivity & Scoped `mut` Captures

At every program point, an exclusive mutable access (`mut`) cannot overlap any other live read or write to the same place or aliasing prefix/descendant:
1. **Same root conflict (`E0404`):** `swap(mut a, mut a)` and `update(mut w, mut w.score)` are rejected.
2. **Disjoint projections allowed:** Distinct struct fields (`step(mut w.players, mut w.bullets)`), disjoint `columns<T>.project(...)` subsets, distinct literal indices (`a[0]`, `a[2]`), and distinct fields of indexed rows (`rows[i].x`, `rows[j].y`) are valid.
3. **Range loans (`E_ALIAS_CONFLICT`):** Shared (`v[..]`) and exclusive (`mut a[1usize..3usize]`) windows borrow backing storage; sibling loans must be provably disjoint when either is exclusive. Loop-carried dynamic bounds (`BoundVal::Local(k)`) invalidate when reassigned or defined inside a CFG cycle.
4. **No structural mutation during iteration (`E0403`):** Calling `remove`, `insert`, `push`, or `clear` inside `for ... in` is rejected; use `retain_mut`.
5. **Scoped mutable local captures:** Non-escaping callbacks (`retain_mut`, `for_each_pair_mut`, `sort_by`, and higher-order `fn(...)` parameters) exclusively borrow outer `let mut` scalars and aggregates under the Law of Exclusivity (`E0404` on conflicting concurrent access; `E0409` if a split/view escapes). `sort_by` requires `Copy` elements (`E0401` otherwise).
6. **First-class closure variables:** Closures may be bound to locals (`let f = |x| ...; f(5)`), aliased, nested, and passed to HOFs. Non-capturing closure variables satisfy `fn(...)` parameter and return types directly. Capturing closure variables lower to zero-allocation concrete env locals: `Copy` immutable captures snapshot at creation, non-`Copy` immutable captures borrow, and `mut` captures take an exclusive borrow with NLL lifetimes (`E0404` while live; outer local usable again after the closure's last use; two overlapping live `mut`-capturing closures fail with `E_ALIAS_CONFLICT`; escaping captures fail with `E0409`).

---

## 3. Handle-Free `columns<T>` & Disjoint Projections

**`columns<T>`** stores `@copy` or owned struct elements as parallel dense `[Field]` arrays plus `len` and `capacity`—with **zero slot map, zero generation array, zero reverse index, and zero free list**.

| Method | Behavior |
| :--- | :--- |
| `columns.<T>.new()` / `.with_capacity(n)` | Creates empty dense SoA container (may allocate) |
| `len(self)` / `capacity(self)` / `is_empty(self)` | O(1) metadata access |
| `reserve(mut self, add)` / `push(mut self, take v)` | Grows columns if needed (disallowed in `@no_alloc`) |
| `try_push(mut self, take v) -> Result<(), CapacityError>` | **`@no_alloc`**: appends only within spare capacity |
| `get(self, i)` / `remove(mut self, i)` / `swap_remove(mut self, i)` | Indexed access, stable delete, or O(1) unordered delete |
| `retain_mut(mut self, f)` | **`@no_alloc`**: SIMD-friendly two-cursor bitmask compactor (no handle repair) |
| `project(self \| mut self, f1, f2, ...)` | Returns disjoint SoA view `columns<T, f1, f2, ...>` |
| `into_table(take self) -> table<T>` | Explicit move conversion assigning fresh `Id<T>` handles |

Rules:
- Overlapping mutable projections fail with **`E0404`**; reading/writing an unprojected field fails with **`E0306`**.
- `columns<T>` binds directly to `Gpu.draw_instanced` and `@gpu(compute)` identically to `table<T>`.

```slime,run
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
    life: f32,
}

fn advect(mut pv: columns<Particle, pos>, vv: columns<Particle, vel>, dt: f32) {
    let n = pv.len()
    for i in 0usize..n {
        pv.pos[i] = pv.pos[i] + vv.vel[i] * dt
    }
}

test "columns disjoint projections, mut capture, and into_table" {
    let mut cols = columns.<Particle>.with_capacity(4u32)
    cols.push(Particle { pos: vec2(0.0, 1.0), vel: vec2(2.0, 4.0), life: 1.0 })
    cols.push(Particle { pos: vec2(0.0, 0.0), vel: vec2(1.0, 1.0), life: 0.0 })
    advect(mut cols.project(pos), cols.project(vel), 0.5)
    let mut dropped = 0u32
    cols.retain_mut(|mut p| {
        if p.life > 0.0 {
            true
        } else {
            dropped += 1u32
            false
        }
    })
    assert dropped == 1u32 && cols.len() == 1usize
    let tbl = cols.into_table()
    assert tbl.len() == 1usize
}
```

---

## 4. Generational `table<T>` & `Id<T>`

Use **`table<T>`** when entities need stable identity across deletions and compaction. Internally it adds a slot map (`slot -> (dense_idx, gen, alive)`), reverse index, deterministic free list, and table tag.

- `Id<T>` is a `@copy` triple `(table_tag: u32, slot: u32, gen: u32)`. Exhausted slots are permanently retired (preventing ABA aliasing).
- Core methods: `new`, `with_capacity`, `len`, `is_empty`, `capacity`, `reserve`, `insert`, `try_insert` (`@no_alloc`), `get`, `with_mut`, `remove` (stable), `swap_remove` (O(1)), `retain_mut`, `retain_id_mut`, `pair_mut` (checks `a != b`), `for_each_pair_mut`, `for_each_pair_id_mut`, `clear`, `stats`, and `into_columns(take self) -> columns<T>`.

```slime,run
@copy
struct Enemy { pos: vec2, radius: f32, hp: i32 }

@copy
struct Bullet { pos: vec2, vel: vec2, radius: f32, damage: i32, life: f32 }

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

test "table pair_mut and retain_mut under @no_alloc" {
    let mut enemies = table.<Enemy>.with_capacity(4u32)
    let mut bullets = table.<Bullet>.with_capacity(4u32)
    let _ = enemies.try_insert(Enemy { pos: vec2(0.0, 0.0), radius: 1.0, hp: 10 })
    let _ = enemies.try_insert(Enemy { pos: vec2(1.0, 0.0), radius: 1.0, hp: 10 })
    let _ = bullets.try_insert(Bullet { pos: vec2(0.0, 0.0), vel: vec2(1.0, 0.0), radius: 0.5, damage: 2, life: 0.05 })
    step_arena(mut enemies, mut bullets, 0.1)
    assert bullets.len() == 0usize && enemies.len() == 2usize
}
```

Nested iteration over disjoint collections (`enemies` and `bullets`) is legal directly:

```slime,run
@copy
struct Enemy { pos: vec2, radius: f32, hp: i32 }

@copy
struct Bullet { pos: vec2, radius: f32, damage: i32, life: f32 }

fn apply_hits(mut enemies: table<Enemy>, mut bullets: table<Bullet>) {
    for _, mut b in bullets {
        for _, mut e in enemies {
            let r = b.radius + e.radius
            if (b.pos - e.pos).len_sq() <= r * r {
                e.hp = e.hp.saturating_sub(b.damage)
                b.life = 0.0
            }
        }
    }
}

test "disjoint cross-table join" {
    let mut e = table.<Enemy>.with_capacity(2u32)
    let mut b = table.<Bullet>.with_capacity(2u32)
    let eid = match e.try_insert(Enemy { pos: vec2(0.0, 0.0), radius: 1.0, hp: 5 }) {
        Ok(id) => id,
        Err(_) => { assert false; return },
    }
    let _ = b.try_insert(Bullet { pos: vec2(0.5, 0.0), radius: 1.0, damage: 3, life: 1.0 })
    apply_hits(mut e, mut b)
    match e.get(eid) {
        Some(en) => { assert en.hp == 2 },
        None => { assert false },
    }
}
```

---

## 5. Opt-In `@linear` Must-Consume Resource Types

Memory containers keep deterministic RAII drops as the default. Annotate structs or enums **`@linear`** when silent scope-exit drop is a correctness bug (transactions, file commits, GPU command encoders, ring reservations):

- A `@linear` value **cannot** be implicitly dropped at scope exit, overwritten while live, discarded across `?`/`return`/`break`/`continue`, or overwritten inside containers (`retain_id_mut`, `set`, `Map`/`Set` `insert`). Violations fail with **`E_LINEAR_UNCONSUMED`**.
- `@linear` types **cannot** be marked `@copy` or copied implicitly (**`E_LINEAR_COPY`**).
- Consume via `take self` methods or explicit struct/enum destructuring. Linearity is verified at both HIR checking and MIR verification using monotonic fixed-point loop convergence.

```slime,compile_fail(E_LINEAR_UNCONSUMED)
@linear
struct Tx { id: i64 }

pub fn bad(early: bool) -> Result<i64, i32> {
    let tx = Tx { id: 1i64 }
    if early { return Err(-1) }
    let Tx { id } = tx
    Ok(id)
}
```

---

## 6. Deterministic `Map`/`Set`, `@no_alloc` & Trap Codes

- **`Map<K, V>` and `Set<T>`** preserve insertion order with a fixed platform-independent hash (power-of-2 deterministic maps; identical iteration and snapshots across native and `wasm32`). Full-record collection views add `Option<view V>`, `get_mut`, `.entry(...)` (`or_insert`/`or_insert_with`, single-use `E0407`), `map[k]` indexing (`BOUNDS` trap if missing), and UTF-8 slicing (`E0404`/boundary traps). Text keys (`Map<String, V>` for both `Copy` and non-`Copy` `V`, `Map<str, V>`, `Set<String>`, `Set<str>`) accept zero-alloc `str` lookups (`m.get("alice")`), with RAII drops on overwrite, `remove`, `clear`, rehash, and scope exit.
- **Dynamic dispatch, `Shared<T>`, and concurrency (`T10` / `T12`):** Acyclic `Shared<T>` (`Shared.new(take v)`, `.clone()`, `.get()`, rejecting interior mutability/`FnOnce`/`dyn Trait` with `E0330`), borrowed `dyn Trait` (non-`Copy` view, `E0401` in containers, `E0409` on escape), owned `Box<dyn Trait>`, and stored `Fn`/`FnMut`/`FnOnce` closures (`E0331`/`E0510` in `@no_alloc`/`@gpu`, `E0405` on `mut self` through immutable receiver) are live end-to-end across VM, Cranelift, native LLVM, and `wasm32` (`6f4a1ca`). Contextual `tasks { spawn { ... } }` (borrowing outer `str`, `[T]`, `Shared<T>`, `Atomic*`, and `Chan<T>` across threads without `'static` bounds), `par for` over `Range`, `[T]`, `Vec<T>`, and `[T; N]` (binary chunk-tree `ParForReduce`), `AtomicU64`/`AtomicBool`, non-enqueueing `Chan.try_send`/`try_recv`, and `Lock` (`.with(...)`, LIFO `@on_cancel`) are live end-to-end across `.slime` syntax, checker, lowering, and all 4 backends (`5e42de0`, `b2f23fd`, `b531639`; `0 B` when unused).

```slime,run
trait Price {
    fn cents(self) -> i32
}

@copy
struct Item { unit: i32, qty: i32 }

impl Price for Item {
    fn cents(self) -> i32 { self.unit * self.qty }
}

fn quote(p: dyn Price) -> i32 { p.cents() }

test "T10 dyn Trait, Box<dyn>, Shared<T>, and struct update" {
    let base = Item { unit: 100, qty: 2 }
    let more = Item { qty: 3, ..base }
    let shared = Shared.new(take more)
    let owned: Box<dyn Price> = Box.new(base)
    let mul = |x: i32| x * 2
    assert quote(base) == 200 && owned.cents() == 200
    assert shared.get().cents() == 300 && mul(5) == 10
}
```
- **Transitive `@no_alloc`:** verifies the full call graph for zero heap allocation (`E_ALLOC_IN_NO_ALLOC`, including `print`/`println`) and no unverified indirect calls (`E_INDIRECT_IN_NO_ALLOC`). Mandatory on all `@gpu` functions and `web-worklet`/`clap` real-time entry points. Trace failures with `slime query <file> explain-allocation --fn <NAME>`.

```slime,compile_fail(E_ALLOC_IN_NO_ALLOC)
@no_alloc
fn mix_block(mut out: [f32]) {
    let mut tmp: Vec<f32> = Vec.new()
    tmp.push(out[0usize])
}
```

### Standardized Runtime Trap Codes
Shared identically across `slime-vm`, native (`slime-rt-c`), and `wasm32` (`slime-rt-web`):

| Code | Name | Meaning |
| :--- | :--- | :--- |
| `0` | `OK` | Normal exit |
| `1` | `OVERFLOW` | Checked integer overflow or shift `>= width` |
| `2` | `DIV_ZERO` | Integer division or remainder by zero |
| `3` | `BOUNDS` | Array, slice, vector, or column index out of bounds |
| `4` | `GENERATION` | Stale `Id<T>` handle lookup |
| `5` | `PANIC` | Unrecoverable panic / unwrap on `None` or `Err` |
| `6` | `ASSERT` | Failed `assert` |
| `7` | `OOM` | Allocator exhaustion |
| `8` | `UNREACHABLE` | Reached unreachable branch |
| `9` | `EXCLUSIVITY` | Runtime exclusivity / `pair_mut` alias trap |
| `10` | `ALIGNMENT` | Misaligned memory or buffer access |
| `11` | `WRONG_TABLE` | `Id<T>` used with wrong `table<T>` instance |
| `12` | `GENERATION_EXHAUSTED` | Retired slot generation counter exhausted |
| `13` | `INVALID_ENUM_TAG` | Invalid discriminant at ABI boundary |
| `14` | `MISSING_CAPABILITY` | Required capability absent at runtime |
| `15` | `INVALID_REFINEMENT` | Failed `where` predicate or invalid range step |
| `16` | `ALLOCATION_IN_NO_ALLOC` | Allocation attempted inside `@no_alloc` |
| `17` | `WORLD_CONSTRAINT` | Failed `@world` state invariant |
