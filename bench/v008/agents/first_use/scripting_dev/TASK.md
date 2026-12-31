# First-Use Task — Scripting Developer (`scripting_dev`)

You are coming from Python, JavaScript, or Lua. In Slime:
- Every integer has an explicit width and sign (`u32`, `i64`, `usize`) — arithmetic never silently converts or wraps.
- Missing values use `Option<T>` (`Some(v)` / `None`), never `null` or `undefined`.

## Goal

Fix `average_positive` in `broken.slime` so that:
1. It sums only strictly positive values (`x > 0i64`) safely using `i64` arithmetic.
2. When no positive values exist, it returns `None` instead of dividing by zero.
3. Otherwise it returns `Some(sum / count)`.
4. Do not modify `verify.slime`.
