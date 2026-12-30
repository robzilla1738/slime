# 3. Types, errors, refinements, and tests

Slime has no `null` and no exceptions. Absence is `Option<T>` (`Some(v)` / `None`) and failure is `Result<T, E>` (`Ok(v)` / `Err(e)`).

## Enum syntax and `?`

Use `.` (never `::`) for user-defined enum variants and module paths. Writing `::` produces `E0008`:

```slime,compile_fail(E0008)
enum Mode { Fast, Exact }
pub fn main() -> Mode { Mode::Fast }
```

Use bare `Some`, `None`, `Ok`, `Err` for built-ins, and postfix `?` to propagate errors. All `match` expressions must be exhaustive (`E0312`).

```slime,run
@copy
struct Sample {
    value: i32,
    gain: f32 where self >= 0.0 = 1.0,
}

enum ParseErr { Negative, TooBig }

fn parse_sample(x: i32) -> Result<Sample, ParseErr> {
    if x < 0 { return Err(ParseErr.Negative) }
    if x > 100 { return Err(ParseErr.TooBig) }
    Ok(Sample { value: x })
}

fn double_sample(x: i32) -> Result<i32, ParseErr> {
    let s = parse_sample(x)?
    Ok(s.value + s.value)
}

test "Result and refinements" {
    match double_sample(21) {
        Ok(v) => { assert v == 42 },
        Err(_) => { assert false },
    }
    match double_sample(-3) {
        Ok(_) => { assert false },
        Err(ParseErr.Negative) => {},
        Err(ParseErr.TooBig) => { assert false },
    }
}
```

## Checked arithmetic and explicit casts

Integer arithmetic traps on overflow in both debug and release builds. Convert types explicitly with `.to_i32()`, `.to_i64()`, `.to_u32()`, `.to_usize()`, or `.to_f32()`.

```slime,compile_fail(E0301)
fn add(a: i32, b: i64) -> i32 {
    a + b
}
```

## Property testing with `forall`

Run seeded property tests right inside `slime test` and the browser playground:

```slime,run
test "wrapping add commutes" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
}
```

## Exercise

Extend `parse_sample` to return `Err(ParseErr.TooBig)` above `50`, add a test covering `51`, and confirm `slime test` passes.
