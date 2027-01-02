# Slime Specification — 02 · Memory, Views, Exclusivity, SoA Containers, and `@linear` (compiler 0.0.10)

Slime achieves compile-time memory safety with **zero garbage collection**, **zero reference-counting cycles**, and **zero `'a` lifetime annotations**. Data lives in flat owned values, lifetime-free returned/aggregate views (`view T`, `view struct`, `StrSpan`, `Owned<V>`), handle-free dense SoA `columns<T>`, and generational `table<T>` collections (`Id<T>`).

---

## 1. Value Semantics, Ownership & Recursive Drops

### 1.1 Single Ownership & `@copy`
- Every value has a single owning binding or slot.
- **Move by default:** Assigning or moving `String`, `Vec<T>`, `Map<K, V>`, `Set<T>`, `table<T>`, `columns<T>`, or structs/enums containing them transfers ownership and invalidates the source (`E0407` on reuse).
- **`@copy` (opt-in POD):** Valid only when every field is `Copy` (`E0401` otherwise). Scalars, math vectors/matrices, `bool`, `char`, `()`, and `Id<T>` are implicitly `Copy`.

A view into a string, vector or map keeps its owner borrowed through the last use of the view. This also applies to a field inside a row, a value selected by `get`, and a non-copy payload matched by indexing. Moving the owner while the view is live gives `E0404` at the transfer. Binding another name, assigning to an existing variable, passing a `take` argument, or storing the owner in a record, collection or return value all require exclusive access. A [scoped task](#21-borrowing-until-tasks-join) can hold the borrow until join.

In edition 0.5 a local owner can back a view of a non-copy vector row. Edition 0.4 requires using that temporary row view in the same expression.

```slime
struct Row { name: String }

pub fn main() {
    let mut rows: Vec<Row> = Vec.new()
    rows.push(Row { name: "alpha" })
    let label = rows[0].name.as_str()
    println(label)
    let mut moved = rows
    moved.clear()
}
```

Moving `rows` above `println(label)` would leave a live borrow of the old owner.

#### Explicit cloning and comparison

`@derive(Clone)` gives a struct or enum a borrowing `.clone()` method. The new value owns fresh storage for its strings and vectors, including nested payloads. A vector can also be cloned directly when its elements support cloning. `@derive(PartialEq)` compares fields and active variant payloads by value through `==` and `!=`. Both operands remain usable.

```slime
@derive(Clone, PartialEq)
struct Label { bytes: Vec<u8> }

fn duplicate(label: Label) -> Label {
    label.clone()
}
```

A derive supports copyable fields, `String`, `Vec`, tuples, `Option`, `Result`, and nested declarations with the same derive. The checker rejects recursive definitions, linear resources, and opaque owners such as atomics. Cloning owned buffers allocates storage and is subject to the usual allocation checks.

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
- **Proposed for v0.1.0** — `v.copied()` reads a `T` from `view T` or `mut T` when `T` is Copy. The read leaves the owner in place. It does not clone a collection or duplicate a mutable loan. Generic callers must prove Copy. In a bound such as `P: Lookup<u64>`, the declared argument determines the type of the borrowed result.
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

### 1.2.3 Borrowing a field while updating its siblings

A loan of a named field protects that field and its ancestors. In this example `stock` owns the string. The returned `str` borrows `stock.product.name` through the argument to `read`. Updating `stock.product.qty` is safe while the name is live. The first assertion is the last use of the view, so replacing the name afterward is safe too.

```slime,run
struct Product { name: String, qty: i32 }
struct Stock { product: Product }
fn read(s: String) -> str from s { s.as_str() }

test "adjust quantity while reading a label" {
    let mut stock = Stock { product: Product { name: String.from("tea"), qty: 2 } }
    let label = read(stock.product.name)
    stock.product.qty += 1
    assert label == "tea"
    stock.product.name = String.from("coffee")
    assert stock.product.qty == 3
    assert stock.product.name == "coffee"
}
```

Replacing the parent would also replace the borrowed string. The checker marks the borrow, conflicting write and later use. Finish reading the label before replacing the product.

```slime,compile_fail(E0404,E0409)
struct Product { name: String, qty: i32 }
struct Stock { product: Product }

test "cannot replace the parent of a live label" {
    let mut stock = Stock { product: Product { name: String.from("tea"), qty: 2 } }
    let label = stock.product.name.as_str()
    stock.product = Product { name: String.from("coffee"), qty: 3 }
    assert label == "tea"
}
```

If a branch can return either of two fields, both remain protected until the last use. Passing the whole product to a function that borrows from its argument protects the whole product. Pass the specific field to express a narrower loan. A view borrowed from a local owner cannot escape the function.

### 1.2.4 Reassigning a borrowed string

A mutable `str` binding can switch which string it reads. Reassignment reads its right-hand side before retiring the previous loan. If both branches replace a view, a later use protects only the new sources. An alias saved before reassignment keeps its own loan until its last use.

Here `first` and `second` own the text. Both paths replace the loan of `first`, so the caller can clear it immediately. The helper borrows only from `second` on return.

```slime,run
fn label(first: String, second: String, trim: bool) -> str from second {
    let mut current = first.as_str()
    if trim { current = second.as_str().trim() }
    else { current = second.as_str() }
    current
}

test "retire the previous label" {
    let mut first = String.from("tea")
    let second = String.from(" coffee ")
    let selected = label(first, second, true)
    first.clear()
    assert selected == "coffee"
    assert first.as_str() == ""
}
```

With only one replacing branch, the other path still needs the original owner. Read the selected label before clearing either string, or reassign it on both paths. Loop bodies can run zero or multiple times, so the checker retains possible sources across iterations.

```slime,compile_fail(E0404,E0409)
fn inspect(mut first: String, second: String, switch_label: bool) -> bool {
    let mut selected = first.as_str()
    if switch_label { selected = second.as_str() }
    first.clear()
    selected == "coffee"
}
```

An inner block cannot extend the lifetime of its local string by assigning a view to an outer binding. Move the owner declaration into the outer scope or finish reading the view inside the block.

```slime,compile_fail(E0409)
fn inspect(first: String, switch_label: bool) -> bool {
    let mut selected = first.as_str()
    if switch_label {
        let second = String.from("coffee")
        selected = second.as_str()
    }
    selected == "coffee"
}
```

### 1.2.5 Reassigning a shared slice

`let mut` lets you replace a shared slice. Its elements remain read-only. After a replacement, the new slice keeps the selected buffer alive. A saved copy continues to borrow its own buffer until its last use.

```slime,run
test "switch buffers without copying their elements" {
    let mut first = [10, 20]
    let second = [30, 40, 50]
    let mut window = first.as_slice()
    let saved = window
    window = second[1..3]
    assert saved[1] == 20
    first[1] = 99
    assert window[0] == 40
    assert window[1] == 50
}
```

Use `as_mut_slice()` on mutable storage for exclusive access. A shared reborrow allows reads. Once its last read finishes, the exclusive slice can write again.

```slime,run
test "edit an array through an exclusive slice" {
    let mut data = [1, 2, 3]
    let mut window = data.as_mut_slice()
    window[1] = 8
    let shared = window.as_slice()
    assert shared[1] == 8
    window[2] = 9
    assert data[2] == 9
}
```

```slime,compile_fail(E0405)
fn overwrite(a: [i32], b: [i32]) {
    let mut window = a.as_slice()
    window = b.as_slice()
    window[0] = 42
}
```

A function that promises a slice from its input cannot return a slice of temporary array storage on another path.

```slime,compile_fail(E0409)
fn choose(input: [i32], flag: bool) -> [i32] from input {
    let mut window = input.as_slice()
    if flag { window = [7, 8] }
    window
}
```

### 1.2.6 Replacing one field in a view struct

A borrowed field follows the value most recently stored in that field on each reachable path. Replacing it can release the former owner while the other fields are still in use. Other live aliases, including a copy saved before the assignment, keep their own loans.

```slime,run
view struct Labels { first: str, second: str }

test "reuse a buffer after replacing its label" {
    let mut old = String.from("old")
    let peer = String.from("peer")
    let next = String.from("tea")
    let mut labels = Labels { first: old.as_str(), second: peer.as_str() }
    labels.first = next.as_str()
    old.clear()
    old.push_str("new")
    assert labels.first == "tea"
    assert labels.second == "peer"
    assert old.as_str() == "new"
}
```

The replacement owner must remain valid through the last read of its field. At a branch join each possible source is protected. A loop can carry a source from one field into another on a later iteration.

```slime,compile_fail(E0404)
view struct Labels { first: str, second: str }

fn inspect(a: String, b: String, mut c: String) -> bool {
    let mut labels = Labels { first: a.as_str(), second: b.as_str() }
    for i in 0usize..2usize {
        labels.first = labels.second
        labels.second = c.as_str()
    }
    c.clear()
    labels.first == "tea"
}
```

### 1.3 Non-`Copy` `Vec<T>` Place Indexing

`Vec.remove(i)` returns `Some(element)` and shifts later rows left in order. `Vec.swap_remove(i)` returns the same owned element and fills its slot from the last row in constant time. Both take a `usize` index, require exclusive mutable access, and return `None` without changing the vector when the index is out of range. A match on an indexed element borrows its non-copy payloads. To keep one independently, remove the element or clone it.

- Non-`Copy` `Vec<T>` elements may be indexed in place to read `Copy` fields (`v[i].age`, `v[i].meta.score`), borrow fields or elements (`v[i].name.len()`, `v[i].name.as_str()`, `v[i].name == "alice"`, `println(v[i].name)`, `greet(v[i])`), and mutate in place (`v[i].age = 31`, `v[i].name = String.from("bob")`, `v[i].children.push(...)`), with deterministic `BOUNDS` traps on out-of-range indices.
- Moving out a whole non-`Copy` element (`let p = v[i]`, `take v[i]`) or a non-`Copy` field (`let s = v[i].name`) fails with `E0401`. An escaping borrow that outlives its owner fails with `E0409`.
- For a non-`Copy` element, `get` returns an optional shared view. `get_mut` provides an optional exclusive view. The vector owns the elements throughout iteration. Reading a scalar field copies that field. Structural mutation must wait until the last use of an outstanding element view.

Here `items` owns both strings. Matching `first` copies the quantity, ending the loan before the second push. The exclusive loan of the second item ends before iteration.

```slime,run
struct Item { name: String, qty: i32 }

test "borrow then resize after the last use" {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { name: String.from("tea"), qty: 2 })
    let first = items.get(0usize)
    let qty = match first { Some(item) => item.qty, None => 0 }
    items.push(Item { name: String.from("coffee"), qty: 3 })
    match items.get_mut(1usize) {
        Some(mut item) => { item.qty += qty }
        None => {}
    }
    let mut sum = 0
    for item in items { sum += item.qty }
    assert sum == 7
    assert items[1usize].qty == 5
    assert items[0usize].name == "tea"
}
```

Moving the push ahead of the match invalidates the live loan. The compiler points at the later use of `first`.

```slime,compile_fail(E0409)
struct Item { name: String, qty: i32 }

test "cannot use a view after growing its owner" {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { name: String.from("tea"), qty: 2 })
    let first = items.get(0usize)
    items.push(Item { name: String.from("coffee"), qty: 3 })
    let qty = match first { Some(item) => item.qty, None => 0 }
    assert qty == 2
}
```

Moving the first item out would leave an uninitialized slot in the vector.

```slime,compile_fail(E0401)
struct Item { name: String, qty: i32 }

test "cannot move an indexed owner" {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { name: String.from("tea"), qty: 2 })
    let owner = items[0usize]
}
```

### 1.4 Deterministic RAII & Recursive Heap Containers
- MIR inserts destructors in reverse declaration order at scope exit, early `return`/`?`, `break`/`continue`, or overwrite. Field initializers evaluate in written order; a failing `?` drops only initialized owners.
- For a vector of records, automatic cleanup visits live rows in increasing index order and owned fields in declaration order. A nested vector releases its children before its own storage. Stable filtering releases rejected rows in encounter order and transfers the survivors to the live prefix.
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

### 2.1 Borrowing until tasks join

A `spawn` can read a shared slice or string that belongs to its parent. The borrow lasts until the enclosing `tasks` block joins its children. Binding the unit result of `spawn` still schedules that child exactly once. A nested join ends only the inner tasks’ borrows. A bare `return` ends the current child successfully. Other children still run, and the parent waits for them.

```slime,run
test "read a buffer before the parent reuses it" {
    let mut data = [20i32, 22i32]
    let window = data.as_slice()
    let sum = AtomicU64.new(0u64)
    tasks {
        let _ = spawn { let _ = sum.fetch_add(window[0].to_u64()) }
        spawn { let _ = sum.fetch_add(window[1].to_u64()) }
    }
    data.fill(0)
    assert sum.load() == 42u64
    assert data[0] == 0
}
```

`tasks(max: n)` bounds the number of unfinished direct children in that scope. A child waiting for a channel, lock, socket or its own children still occupies a slot. Each nested scope has its own bound. The runtime chooses the worker count separately. Keep the work needed to release a slot within reach of the admitted children. A receiver can wait forever if the only sender needs a slot in the same full scope.

See [nested scopes and network waits](../v0.0.10-runtime.md) for an example and backend details.

Replacing or mutating a possible owner during the borrow conflicts with the task. Finish the write before taking the view, or wait until the join.

```slime,compile_fail(E0421)
fn clear_early(mut data: [i32; 2]) {
    let window = data.as_slice()
    tasks {
        spawn { let n = window[0] }
        data.fill(0)
    }
}
```

A child cannot use the parent’s return contract to pass a borrowed result out of the task.

```slime,compile_fail(E0409)
fn forward(label: str) -> str from label {
    tasks { spawn { return label } }
    label
}
```

A channel or lock may keep its payload beyond the join. Wrapping a borrowed value in an option, tuple, struct or enum preserves this restriction. Send an owned value or a computed scalar instead.

```slime,compile_fail(E0425)
fn enqueue(ch: Chan<Option<str>>, label: str) {
    let _ = ch.send(Some(label))
}
```

### 2.2 Generic task and transfer requirements

A generic helper inherits the requirements of the operations it performs. A scoped task that reads a captured value requires `Sync`. Sending a value through a channel or storing it in a lock requires `Send`. The checker follows these requirements through statically resolved generic calls, including recursive helpers. A separate type parameter used only for a local label can still borrow.

Here the child forwards a number through two helpers. The parent receives the same value after the join.

```slime,run
fn publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn relay<U>(ch: Chan<U>, x: U) -> bool { publish(ch, x) }
test "round trip" {
    let ch: Chan<u64> = Chan.bounded(2usize)
    tasks { spawn { let _ = relay(ch, 42u64) } }
    let value = match ch.recv() { Some(v) => v, None => 0u64 }
    assert value == 42u64
}
```

Changing the payload to a borrowed string fails even if only the innermost helper calls `send`. The diagnostic highlights `relay(ch, label)` and points back to `ch.send(value)`. To send text, give the channel an owned `String` and pass ownership to the sender.

```slime,compile_fail(E0425)
fn publish<T>(ch: Chan<T>, value: T) -> bool {
    ch.send(value)
}
fn relay<U>(ch: Chan<U>, item: U) -> bool {
    publish(ch, item)
}
fn escape(ch: Chan<str>, label: str) -> bool {
    relay(ch, label)
}
```

### 2.3 Generic functions as callbacks

A named generic function used as a value specializes at that expression. The type can come from an annotation, a callback parameter, or a later use of the binding. Each binding has a single function type. The checker enforces the function's trait bounds and transfer requirements on the inferred arguments. An alias cannot bypass those requirements.

```slime,run
fn send<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn apply<T>(f: fn(Chan<T>, T) -> bool, ch: Chan<T>, x: T) -> bool { f(ch, x) }
test "specialize a sender inside a task" {
    let ch: Chan<u64> = Chan.bounded(1usize)
    tasks {
        spawn {
            let publish = send
            let _ = apply(publish, ch, 1099511627776u64)
        }
    }
    ch.close()
    let n = match ch.recv() { Some(value) => value, None => 0u64 }
    assert n == 1099511627776u64
}
```

The task above creates the function value inside its body. The rule against capturing a function value from the outer scope still applies. The following call specializes the sender for borrowed text, so the checker rejects the function value at `publish`.

```slime,compile_fail(E0425)
fn publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn apply<T>(f: fn(Chan<T>, T) -> bool, ch: Chan<T>, x: T) -> bool { f(ch, x) }
fn escape(ch: Chan<str>, text: str) -> bool { apply(publish, ch, text) }
```

```slime,compile_fail(E0318)
fn ordered<T: Ord>(value: T) -> bool { true }
fn invalid(x: f32) -> bool {
    let check = ordered
    check(x)
}
```

The function accepting a callback can also have an immutable alias. Each call chooses the callback to specialize. Its parameter modes still apply, so a `mut` callback writes the caller’s record and a `take` callback receives ownership. A runtime-reassigned higher-order template cannot be used this way.

```slime,run
struct Counter { n: i32 }
fn bump(mut counter: Counter) { counter.n += 1i32 }
fn change<T>(f: fn(mut T), mut value: T) { f(mut value) }
test "change the original counter" {
    let apply = change
    let mut c = Counter { n: 41i32 }
    apply(bump, mut c)
    assert c.n == 42i32
}
```

### 2.4 Bounded channel operations

`Chan.bounded(capacity)` creates a channel with a bounded FIFO queue. The
language's send and receive methods make one attempt. They return without
waiting for space or for a message.

| Method | Result |
| --- | --- |
| `send(value) -> bool` | `true` if the value was queued. `false` if the queue was full or the channel was closed. A non-`Copy` argument is moved at the call. |
| `recv() -> Option<T>` | `Some(value)` removes and returns the oldest queued value. `None` means the queue was empty, whether the channel was open or closed. |
| `try_recv() -> i32` | `1` removes the oldest queued value and returns only the status. `0` means empty and open. `-1` means empty and closed. |
| `close()` | Closes the channel to future sends. Already queued values stay available to receive. |

Treat `None` as end of stream only after establishing that no further send
can succeed. This example joins the producer before closing and draining.
The two successful sends fit in the buffer before the join.

```slime,run
pub fn main() -> i32 {
    let ch: Chan<i32> = Chan.bounded(2usize)
    assert ch.try_recv() == 0i32
    assert match ch.recv() { None => true, Some(_) => false }

    tasks {
        spawn {
            assert ch.send(11i32)
            assert ch.send(42i32)
            assert !ch.send(73i32)
        }
    }
    ch.close()
    assert ch.try_recv() == 1i32
    let value = match ch.recv() { Some(v) => v, None => 0i32 }
    assert value == 42i32
    assert ch.try_recv() == -1i32
    assert match ch.recv() { None => true, Some(_) => false }
    assert !ch.send(73i32)
    value
}
```

### 2.5 Parallel loops with side effects

A `par for` body that returns a number contributes to a sum. A body that
returns unit still runs once per element. The loop joins its workers before
the next statement. Iteration order is unspecified, so use an atomic counter
when many iterations update the same count.

In `par for index, value in 3u64..6u64`, the `usize` index starts at zero
and the value starts at three. A read-only `columns` projection provides
only the selected, copyable fields. Passing the entire row to a function
requires selecting all of its fields.

```slime,run
pub fn main() {
    let a = AtomicU64.new(0u64)
    par for i in 0usize..8usize { let _ = a.fetch_add(1u64) }
    assert a.load() == 8u64
}
```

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

- **`Map<K, V>` and `Set<T>`** preserve insertion order with a fixed platform-independent hash (power-of-2 deterministic maps; identical iteration and snapshots across native and `wasm32`). Keys may be integers, `bool`, `char`, `String`, `str`, `Id<T>`, or nested tuples, fixed arrays, `Option`, `Result`, structs, and enums whose fields are hashable (rejecting floats, views, interior mutability, `Box`, `Shared`, `Weak`, collections, and `@linear` types with `E0301`). Length-prefixing `String` fields prevents boundary collisions across composite keys. Full-record collection views add `Option<view V>`, `get_mut`, `.entry(...)` (`or_insert`/`or_insert_with`, single-use `E0407`), `map[k]` indexing (`BOUNDS` trap if missing), and UTF-8 slicing (`E0404`/boundary traps). Text keys (`Map<String, V>` for both `Copy` and non-`Copy` `V`, `Map<str, V>`, `Set<String>`, `Set<str>`) accept zero-alloc `str` lookups (`m.get("alice")`), with RAII drops on overwrite, `remove`, `clear`, rehash, and scope exit.
- **Sharing, weak links, and cycles:**
  - Direct unboxed value cycles are rejected at compile time with `E0408`.
  - Owned recursive trees use `Box<T>`, `Vec<T>`, or `Option<Box<T>>`. Exclusive projection through `Box<T>` (`node.left.right.val = x`), `b.get_mut()`, `b.replace(take v)`, `b.set(take v)`, and `b.into_inner()` mutate in place without allocation or cloning, while overlapping loans fail with `E0409`. In native LLVM, freestanding `wasm32`, and the VM, recursive strongly connected components (direct or mutually recursive `Box`, `Vec`, `table`, and `columns` types) are destroyed iteratively with a heap worklist so deep chains never overflow the call stack, including on early `return` or `break`. Cranelift's `release_collections` likewise destroys nested buffers iteratively.
  - Strong shared cycles through `Shared<T>` remain impossible because `E0330` forbids interior mutability inside `Shared<T>`.
  - `Weak<T>` (`s.downgrade()`, `w.clone()`, `w.upgrade() -> Option<Shared<T>>`, `w.strong_count()`, `w.weak_count()`) breaks reference links explicitly without keeping payloads alive; once the last strong `Shared<T>` drops, the payload drops and `upgrade()` returns `None` (live across VM, Cranelift JIT, native LLVM, and single-threaded `wasm32`).
  - General mutable cyclic graphs use generational `table<T>` arenas (and `std/graph.slime`) with checked `@copy` `Id<T>` handles (safe, 12-byte compact `(table_id, slot, gen)`, usable as `Map`/`Set` keys, copyable to GPU buffers, deterministic under replay). Returning an `Id<T>` derived from a local `table<T>` without returning its owning table is rejected with `E0409`.
- **Dynamic dispatch, `Shared<T>`, and concurrency (`T10` / `T12`):** Acyclic `Shared<T>` (`Shared.new(take v)`, `.clone()`, `.get()`, rejecting interior mutability/`FnOnce`/`dyn Trait` with `E0330`), borrowed `dyn Trait` (non-`Copy` view, `E0401` in containers, `E0409` on escape), owned `Box<dyn Trait>`, and stored `Fn`/`FnMut`/`FnOnce` closures (`E0331`/`E0510` in `@no_alloc`/`@gpu`, `E0405` on `mut self` through immutable receiver) are live end-to-end across VM, Cranelift, native LLVM, and `wasm32` (`6f4a1ca`). Contextual `tasks { spawn { ... } }` (borrowing outer `str`, `[T]`, `Shared<T>`, `Atomic*`, and `Chan<T>` across threads without `'static` bounds), `par for` over `Range`, `[T]`, `Vec<T>`, and `[T; N]` (binary chunk-tree `ParForReduce`), `AtomicU64`/`AtomicBool`, [bounded channel operations](#24-bounded-channel-operations), and `Lock` (`.with(...)`, LIFO `@on_cancel`) are live end-to-end across `.slime` syntax, checker, lowering, and all 4 backends (`5e42de0`, `b2f23fd`, `b531639`; `0 B` when unused).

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

---

## 7. Explicit Allocation, Memory Resources, ZST Layouts & Cost Visibility (`L11`)

Allocation is always an explicit, inspectable, and replaceable choice with zero hidden process-global dependency in resource-parameterized APIs.

### 7.1 Freestanding C11 Memory Resource API (`runtime/slime-rt-c/slime_rt.h`)

All resource APIs compile cleanly under `-std=c11 -Wall -Wextra -Werror -pedantic` and `-DSLIME_FREESTANDING -ffreestanding` with zero libc or allocator symbol imports (`nm -u` empty):

- **`SlimeAllocStatus`**: `SLIME_ALLOC_OK`, `SLIME_ALLOC_OOM`, `SLIME_ALLOC_INVALID_ARG`, `SLIME_ALLOC_INVALID_ALIGN`, `SLIME_ALLOC_OVERFLOW`, `SLIME_ALLOC_PINNED`, `SLIME_ALLOC_DOUBLE_FREE`.
- **Host-supplied `SlimeMemResource`:** `{ ctx, vtable: { alloc, realloc?, dealloc } }`. Every helper (`slime_res_alloc`, `slime_res_realloc`, `slime_res_free`) validates power-of-2 alignment and returns `NULL` with `SLIME_ALLOC_*` on failure while preserving prior pointers and bytes on failed `realloc`.
- **Default, fixed-buffer, and counting allocators:** `slime_default_allocator()` (hosted only, stateless `malloc`/`free`), `SlimeFixedBuffer` (caller backing storage, zero heap; bump allocator that reclaims and decrements `live_allocs` only for the top allocation `last_ptr`, with non-top `dealloc` as a no-op until `slime_fixed_reset`), and `SlimeCountingAlloc` (wraps any resource with exact call/live/peak counters and 1-based `fail_on_call` fault injection).
- **Fallible heap shims:** `slime_try_alloc` and `slime_try_realloc` return `NULL` on bad alignment, overflow, OOM, or freestanding non-zero allocation without trapping or discarding prior values.
- **Scoped arenas (`SlimeArena` / `SlimeArenaScope`):** chained over a `SlimeMemResource` or backed by a fixed buffer; `slime_arena_defer` runs scope-local destructors LIFO **exactly once** on `slime_arena_scope_leave`, `reset`, or `destroy`, and frees chained blocks allocated within the scope. `slime_arena_alloc` after `slime_arena_destroy` returns `SLIME_ALLOC_INVALID_ARG`, and `SlimeArena.high_water` tracks maximum single-block `used` bytes.
- **Fixed-size pools (`SlimePool`):** O(1) alloc/free with arbitrary power-of-2 alignment, double-free detection, per-slot pin protection (`live_count <= pin_count` for ZST pools), partial-init rollback on metadata OOM, and zero backing allocation for `slot_size == 0`.
- **Pinning (`SlimePin`):** `slime_pin_buf`, `slime_pin_arena`, and `slime_pin_pool_slot` hold explicit pin counts that reject moving buffer growth, arena scope unwind/reset/destroy, freeing pinned pool slots, and pool destroy with `SLIME_ALLOC_PINNED` until a single matching `slime_unpin`. Double-unpin returns `SLIME_ALLOC_INVALID_ARG`.
- **Fallible growable buffers (`SlimeGrowBuf`):** parameterized by `SlimeMemResource`; `slime_buf_try_reserve` and `slime_buf_try_push` preserve `data`, `len`, `cap`, and every existing element bit-for-bit on overflow, OOM, or pin conflict.

### 7.2 Zero-Sized Layouts (ZSTs)

- A zero-sized value (`()`, empty struct/tuple, `[ZST; N]`) occupies `0` bytes with its natural power-of-2 alignment.
- Requesting a zero-sized allocation via `slime_try_alloc`, `slime_res_alloc`, `slime_bump_alloc`, `slime_arena_alloc`, or `slime_pool_alloc` returns a non-null aligned dangling sentinel `(void *)(uintptr_t)eff_align` (never dereferenced, never passed to `memcpy`/`free`/`vtable->dealloc`) with **zero** backing allocations and **zero** wasted bump/arena padding. Legacy `slime_alloc(0, align)` returns `NULL`.
- In `slime-llvm`, `Rvalue::Alloc`, contiguous buffers, `columns<T>`, and `table<T>` data columns skip heap allocation, loads, stores, and copies for zero-byte elements (`table<ZST>` allocates only its generational handle metadata).
- In `slime-vm`, `ColumnsInstance` over zero-sized columns reports `did_alloc = false` on growth, and `ColumnData::try_reserve` returns `Ok(())` without allocating.

### 7.3 Atomic Two-Phase Container Growth & Freestanding No-Heap Guarantee

- In `slime-llvm`, `columns<T>` and `table<T>` growth (`reserve`, `grow`, `grow_slots`) allocates all replacement buffers before copying, freeing, or updating header pointers/capacity, and provides fallible `__slime_tbl{id}_try_reserve` / `__slime_col{id}_try_reserve` helpers that roll back partial allocations on OOM and return `false` with prior contents intact.
- In `slime-vm`, `TableInstance::reserve` delegates to `TableInstance::try_reserve` (growing dense columns and `dense_to_slot`, not `slots_cap`) using `checked_add` (`TrapCode::IntegerOverflow`) instead of saturating, and `TableInstance::insert` / `ColumnsInstance::push` validate row shapes and use `try_reserve` before mutating capacity or `alloc_events`.
- Modules that perform no heap allocation emit zero allocator definitions or references (`@__slime_alloc`, `@__slime_try_alloc`, `@__slime_free`, `@malloc`, `@free`).

### 7.4 Copying, Aliasing & Shared-Ownership Cost Visibility

- `slime query <file|pkg> explain-allocation` and `slime/explainAllocation` emit `ownership_costs` alongside shortest-path allocation `chains`, classifying:
  - `large_copy` (`> 64 B` by-value copies),
  - `borrow_view` (zero-copy static borrows, slices, `ColumnsProject`, `FreezeBuffer`),
  - `runtime_alias_check` (`TablePairMut`, `TableForEachPairMut`, `TableGetMut`),
  - `shared_atomic` (`SharedNew`, `SharedClone`, `SharedDrop`, `Weak*` atomic refcount operations),
  - `box_dyn` (`Box<dyn Trait>` heap allocation and dynamic dispatch).
- `slime inspect layout` reports `is_zst` (`true` when `cpu_size_bytes == 0`).
- **Proposed surface syntax (not yet accepted in parser/checker):** passing an explicit `alloc: Alloc` memory-resource parameter directly in `.slime` function signatures and `arena`/`pool` block syntax remains **proposed**; today explicit allocation choices use the C runtime APIs above, `with_capacity`, `try_push`, `try_insert`, `fmt_into`, and `@no_alloc`.

---

## 8. Trusted Systems Primitives, Obligations & Workspace Bans (`L13`)

Low-level systems code lives behind declared trust boundaries (`trusted = true` in `slime.toml` and explicit `allow_trusted = true` on parent dependency edges). Ordinary packages cannot introduce `extern "c"`, `Ptr<T>`, `MutPtr<T>`, `@!trusted`, `links`, or native inputs (`E0221`).

### 8.1 Freestanding C11 Primitive Interface (`runtime/slime-rt-c/slime_primitives.h`)

Compiles standalone under `-std=c11 -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding` with zero libc imports (`nm -u` empty), zero process-global mutable state, and C++17 header compatibility:

- **Allocator identity (`SlimeAllocId`):** non-zero resource token matched before free/realloc/DMA (`SLIME_PRIM_ERR_ALLOC_MISMATCH`).
- **Alignment:** power-of-2 checks and overflow-safe `slime_prim_align_up` (`SLIME_PRIM_ERR_INVALID_ALIGN`, `SLIME_PRIM_ERR_OVERFLOW`).
- **Disjoint byte ranges (`SlimeByteRange`):** overflow-safe interval checks, `slime_prim_split_range`, and non-overlapping `slime_prim_copy_disjoint` (`SLIME_PRIM_ERR_OVERLAP`).
- **Provenance & pinning (`SlimeProvTable`, `SlimeProvToken`):** zero-heap generational slot table with permanent retirement on `UINT32_MAX`, hierarchical ancestor-chain `pin`/`unpin` validation, and multi-pass revocation reclaiming all descendant slots while rejecting live pinned ancestors (`SLIME_PRIM_ERR_STALE_PROV`, `SLIME_PRIM_ERR_PINNED`).
- **Typed initialization (`SlimeInitSlot`):** `UNINIT -> VALID -> DROPPED` / `FAILED` state machine (zero-initialized before use) with `type_tag` matching, range-overflow validation, single-drop execution, rejection of re-initializing `VALID` slots (`SLIME_PRIM_ERR_ALREADY_INIT`), and `UNINIT -> FAILED` rollback (`SLIME_PRIM_ERR_UNINIT`, `SLIME_PRIM_ERR_DOUBLE_DROP`).
- **Atomic ordering (`SlimeMemOrder`):** C11 memory-order validation for load, store, RMW, CAS (`failure` order validity and strength), and fences over aligned pointers (`SLIME_PRIM_ERR_BAD_ORDER`).
- **DMA handoff (`SlimeDmaDesc`):** `CPU_OWNED -> DEVICE_SUBMITTED -> DEVICE_COMPLETE|DEVICE_CANCELLED -> RECLAIMED` with atomic acquire/release/CAS `state` transitions, provenance/`SlimePin` pinning, `RELEASE`/`ACQUIRE` fences, exclusive CPU lockout while submitted (`SLIME_PRIM_ERR_DMA_BUSY`), exact sequence matching (`SLIME_PRIM_ERR_DMA_STALE_SEQ`), and exact submitted-pin-address matching on reclaim.
- **Volatile MMIO, checked bit fields, tagged union slots, exact layout, and compiler barrier:** value-passed `SlimeMmioRegion`, `slime_prim_bitfield_{get,set}_u64`, `SlimeUnionSlot` (with range-overflow checks), `_Static_assert` layout checks, register-local `slime_prim_bump_next_offset`, `SLIME_PRIM_DEBUG=1` trapping fast-path checks (`SLIME_PRIM_TRAP()`), `SLIME_PRIM_MUST(NULL, ...)` trapping fallback, and `slime_prim_compiler_barrier`.
- **Remaining trusted operations registry:** `slime_prim_obligation_count()` and `slime_prim_obligation_at(i)` enumerate all 19 remaining trusted operations, their preconditions, check modes, and mapped `SlimeTrapCode` values (matching the 19 `@slime-obligation(...)` entries in `slime_primitives.h`).

### 8.2 Workspace Policy, Counts & `slime verify`

- `[workspace] forbid_trusted = true` bans `trusted = true`, `@!trusted`, `extern "c"`, raw pointers, `links`, and native inputs across the workspace (including non-virtual root packages and declared members) and its transitive closure (`E0221`), enforced in both `slime verify` and `verify_package_permissions` (`slime check`, `build`, `run`, `test`, `add`).
- `[workspace] max_trusted = N` caps the total count of trusted or foreign-code packages across both `slime verify` and `verify_package_permissions`.
- `slime audit [<file|pkg>] [--json]` scans nested `src/` trees recursively, classifies compound raw-pointer types recursively (`MutPtr` > `Callback` > `ConstPtr`), and reports `trusted_package_count`, `total_symbols`, and `total_raw_ptr_count` alongside replay fidelity.
- `slime verify [<file|pkg>] [--strict] [--forbid-trusted] [--json]` verifies trust boundaries with exhaustive AST scanning, prints per-package counts, enforces workspace bans, and checks machine-readable `@slime-obligation(...)` comments (incl. trailing inline comments, UTF-8 text, duplicate-key and unterminated-quote rejection, and `op=fence`). Statuses are strict: `proven` only when `exact_layout` `size=S` matches a real `_Static_assert(sizeof(...) == S)` in target, `declared_valid` for valid standalone comment clauses not yet AST-bound, `runtime_checked` only when backed by a real function definition witness (ignoring comments, C prototypes, and call sites), `unproven` when a witness is missing, and `failed` for malformed or violated clauses.
- **MIR verification:** `slime-mir` checks `extern "c"` symbol hygiene (rejecting empty and leading-`.` symbols), declaration-to-stub signature parity, `ExternArgMode::Direct` parameter type parity, `Type::U64` backing for `Slice`/`ScalarRef`, and slice/`ScalarRef` mutability and element type matching (`E_BAD_EXTERN_FN`).
- **Proposed surface syntax (not yet accepted in parser/checker):** inline `.slime` `trusted { ... }` blocks, native `.slime` union declarations, bit-field syntax, and inline assembly syntax remain **proposed** (parser/checker work is gated on concurrent frontend ownership). Today trusted systems primitives live behind `trusted = true` packages, `@linear` safe wrappers, and `runtime/slime-rt-c/slime_primitives.h`.
