# Findings from building the snow globe

Written against Slime 0.4 at the commit this branch started from. Everything was
worked round in the app; the compiler is unchanged. The most costly come first.

## Errors that point nowhere

1. **`match` with struct arms in a function used by a shader** passes the
   compiler and fails in Naga validation, with no line and no function name.
   Worked round with `if` chains.
2. **`fwidth` inside a branch** passes both Slime and Naga, and then the browser
   (Dawn/Tint) refuses the whole module, because it wants uniform control flow.
   Slime could refuse it, or warn, at compile time.
3. **Wrong slice passing over the web ABI** (a pointer where `{ptr, len}` is
   wanted) ends in a bare `unreachable` trap. A note in the manifest on how each
   export takes its slices would save an afternoon.
4. **`const` as a `match` arm matches everything**, without a warning that the
   arms below can't be reached. It reads as a comparison and is a new name.

## Shader language gaps

5. A helper that takes a storage buffer (`gpu_buf` or `[T]`) and indexes it
   fails. Storage can only be indexed in the entry point itself.
6. Missing in shaders: `refract`, free `signum`, `asin`, `acos`. Missing
   everywhere: free `ln`, `f32.from_bits`.
7. `discard` must be written `discard()`, and `u32(x)` as `x.to_u32()`. The
   messages do not suggest either.
8. `wrapping_mul` and `wrapping_add` give E0529 in a function that a shader
   uses, so the usual integer hashes can't be written.
9. `@builtin(global_invocation_id) id: vec3<u32>` makes `id.x` an `f32`. It has
   to be `vec3u`, and nothing says so.
10. `1.0 + v` is refused where `v + 1.0` is taken.
11. A repeated binding slot (E0331) is judged over the whole module, not for
    each entry point, so two passes that never meet can't share slot 0.

## Language rough edges

12. E_ALIAS_CONFLICT for reading `g.x` in the arguments of a call that also
    takes `mut g`, and for `push(mut p, p.x)`. A `let` first fixes it. This was
    the most frequent error by far.
13. Quotes inside a `{...}` in a string don't parse.
14. `println` isn't in scope for `slime run` on a single bare file.
15. Arrays of different lengths can't be the arms of an `if`, which makes tables
    of tunes awkward. The carols are strings that are read as they play.

## Not the compiler, but worth knowing

16. A whole number passed from the corners of a triangle to its pixels can come
    back as 3.9999997. `if kind == 4.0` then fails in patches. Slime has no way
    to mark such a value as flat, and `@interpolate(flat)` would be welcome.
17. With MSAA, colours at the very edge of a triangle are extrapolated and can
    fall below zero. Clamp before lighting, or bright specks appear.
