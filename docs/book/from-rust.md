# Slime for Rust users

Slime borrows Rust's value-ownership instincts while dropping lifetime parameters, `unsafe` blocks in normal source, and macro-heavy boilerplate.

## Mental-model translation

| Concept | Rust | Slime |
| --- | --- | --- |
| Path & variant separator | `Mod::item`, `Enum::Var` | `Mod.item`, `Enum.Var` (`::` is `E0008`) |
| Built-in `Option`/`Result` | `Some(x)`, `None`, `Ok(x)`, `Err(e)` | Same bare constructors (`.Some`/`.None` also work in `match`) |
| Turbofish | `foo::<i32>(x)` | `foo.<i32>(x)` |
| Copy opt-in | `#[derive(Copy, Clone)]` | `@copy` |
| Shared borrow | `fn f(x: &T)` | `fn f(x: T)` |
| Exclusive mutable borrow | `fn f(x: &mut T)` / `f(&mut v)` | `fn f(mut x: T)` / `f(mut v)` (`E0406` if omitted) |
| Move ownership | `fn f(x: T)` / `f(v)` | `fn f(take x: T)` / `f(take v)` |
| Lifetimes | `fn slice<'a>(s: &'a str) -> &'a str` | Auto-tied or `from` (`view str from s`); no `'a` |
| Integer overflow | Wrap in release, panic in debug | Traps in **both** debug and release; use `.wrapping_*` / `.saturating_*` / `.checked_*` |
| Effects | Ambient `std::fs` / `std::net` | Explicit `uses { Fs, Net }` + grant flags |
| SoA & zero-alloc | Manual `struct-of-vecs` + custom alloc checks | First-class `columns<T>`, `table<T>`, `@no_alloc` |
| Error propagation | `?` with `From` | `?` with `Result<T, E>` / `Option<T>` |

## Side-by-side example

Coming from Rust, watch three habits first: `.` instead of `::`, `mut` at call sites, and explicit numeric casts (no `as`).

```slime,compile_fail(E0008)
enum Status { Ready, Busy }
pub fn main() -> Status { Status::Ready }
```

```slime,run
@copy
struct Meter {
    count: i32,
}

impl Meter {
    pub fn add(mut self, delta: i32) {
        self.count = self.count.saturating_add(delta)
    }
}

fn reset_pair(mut a: Meter, mut b: Meter) {
    a.count = 0
    b.count = 0
}

pub fn main() -> i32 {
    let mut left = Meter { count: 10 }
    let mut right = Meter { count: 5 }
    left.add(32)
    let score = left.count
    reset_pair(mut left, mut right)
    score + left.count + right.count
}

test "rust-style ownership without lifetimes" {
    assert main() == 42
}
```

## Where Rust still differs honestly

- Rust has a vastly larger crate ecosystem (`crates.io`) and mature `unsafe` FFI authoring in-language; Slime isolates C libraries behind `slime bind` and `trusted = true` packages.
- Slime has no general-purpose proc-macro system; it provides `comptime for f in T.fields` / `T.variants` for structured reflection and codecs.
- For reversible Rust module adoption, use `slime build --lib --target rust` to emit a static `.a` plus a `#![forbid(unsafe_code)]` Rust wrapper crate.

## Exercise

Translate a small Rust `struct Counter { n: i32 }` helper with `inc(&mut self)` and a `Result<i32, ParseErr>` check into Slime, compile it with `slime test`, and export a Rust wrapper with `slime build --lib --target rust`.
