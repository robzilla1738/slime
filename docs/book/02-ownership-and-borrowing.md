# 2. Ownership, `mut`, `take`, and borrow errors

Slime gives you deterministic memory cleanup with no garbage collector and no `'a` lifetime syntax. Values have three parameter modes:

| Mode | Declaration | Call site | Meaning |
| --- | --- | --- | --- |
| Read view | `x: T` | `f(x)` | Borrow read-only (default) |
| Exclusive mutable | `mut x: T` | `f(mut x)` | Borrow exclusively for mutation |
| Move ownership | `take x: T` | `f(take x)` | Transfer ownership (cannot reuse `x` after) |

## Missing call-site `mut` (`E0406`)

Call sites mark mutation explicitly so readers can spot side effects immediately:

```slime,compile_fail(E0406)
fn bump(mut x: i32) {
    x += 1
}

pub fn main() -> i32 {
    let mut n = 0
    bump(n)
    n
}
```

Fix it by writing `mut n` at the call site:

```slime,run
fn bump(mut x: i32) {
    x += 1
}

pub fn main() -> i32 {
    let mut n = 0
    bump(mut n)
    n
}

test "mut call site increments" {
    assert main() == 1
}
```

## Law of Exclusivity (`E0404`)

An exclusive `mut` argument cannot overlap any other live read or write to the same value:

```slime,compile_fail(E0404)
fn swap_values(mut a: i32, mut b: i32) {
    let tmp = a
    a = b
    b = tmp
}

pub fn main() -> i32 {
    let mut left = 19
    swap_values(mut left, mut left)
    left
}
```

Run `slime explain E0404` offline (or open the diagnostic explanation in the browser playground or VS Code) to see the fix: pass two distinct variables or disjoint struct fields/projections.

```slime,run
fn swap_values(mut a: i32, mut b: i32) {
    let tmp = a
    a = b
    b = tmp
}

pub fn main() -> i32 {
    let mut left = 19
    let mut right = 42
    swap_values(mut left, mut right)
    left
}

test "swapping distinct locals succeeds" {
    assert main() == 42
}
```

## Use after move (`E0407`) and `@copy`

Owning types (`String`, `Vec<T>`, `Map<K, V>`, `table<T>`, `columns<T>`) move on `take`. Small plain-data structs opt into value copies with `@copy`.

```slime,compile_fail(E0407)
fn drop_vec(take v: Vec<i32>) {
    let _ = v.len()
}

pub fn main() -> usize {
    let items: Vec<i32> = Vec.new()
    drop_vec(take items)
    items.len()
}
```

To inspect without moving, pass a read view (`v: Vec<i32>`):

```slime,run
fn peek_len(v: Vec<i32>) -> usize {
    v.len()
}

pub fn main() -> usize {
    let mut items: Vec<i32> = Vec.new()
    items.push(7)
    let n = peek_len(items)
    assert items.len() == n
    n
}

test "read view keeps ownership" {
    assert main() == 1usize
}
```

## Exercise

Write a `@copy struct Pair { pub a: i32, pub b: i32 }` and a function `swap_pair(mut p: Pair)` that swaps `p.a` and `p.b` using `swap_values(mut p.a, mut p.b)`. Disjoint struct fields satisfy exclusivity without errors.
