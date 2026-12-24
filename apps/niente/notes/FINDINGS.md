# What building this site found out about Slime

For whoever works on v0.3. Built from the `claude/slime-formula-racer-xxwf1a` branch, so some of this may
already be fixed elsewhere. Every item was hit while writing `apps/niente`; the snippet is the smallest form.

## Fixed on this branch, with a test

**Text literals lost every character outside ASCII.** `"it\u{2019}s"` and `"\n"` came out as other bytes, a
different way on each backend. Its own commit; test `text_keeps_its_characters` in
`crates/slime-cli/tests/web_semantics.rs`.

The snippets under "Wrong with no message" and "Refused" were run again on their own, with
`slime run x.slime --fn f`, just before this was written.

## Wrong, with no message

1. **A character never equals its number.** This returns 0, not 1. Comparing `char` with `u32` should be
   refused, or work. There is also no `c.to_u32()`.

       fn f() -> u32 { let mut n = 0u32
        for c in "a b" { if c == 32u32 { n += 1u32 } }
        n }

2. **A constant's name in a `match` arm matches everything.** Returns 1: `A` is a new name, not the constant.

       const A: u32 = 1u32
       fn f() -> u32 { match 5u32 { A => 1u32, _ => 2u32 } }

3. **Assigning to a swizzle does nothing on the CPU.** Returns 0.

       fn f() -> f32 { let mut v = vec3(0.0, 0.0, 0.0)
        v.xy = vec2(1.0, 2.0)
        v.x }

4. **A shader local whose name lowers to a WGSL built-in breaks the shader.** `let dot_ = dot(a, b)` became
   `var dot = dot(a, b)`, which WGSL rejects, while Slime reported success. (Seen in the site's shader, not
   cut down.)

## Refused

Those marked * are refused by "MIR verification failed", with no file or line.

5. **`str` can't be returned or kept in a struct.** * A local array of them works. So every caption is a literal
   at the call that writes it, and the copy sits inside the layout code.

       fn n(k: u32) -> str { if k == 0u32 { "a" } else { "b" } }
       struct S { s: str }   // then S { s: "abc" }

6. **`min`, `max`, `clamp`, `mix` and `abs` on vectors fail on the CPU** * and work in shaders. Code meant for
   both needs its own versions (`gpu_max2`, `gpu_abs2` in `shade`).

       fn f() -> f32 { let a = min(vec2(1.0, 2.0), vec2(2.0, 1.0))
        a.y }

7. **Two elements of one array can't be lent apart.** * `g(mut a[0], a[1])` overlaps "access to `a`".
8. **A `const` array is accepted, then can't be indexed.** * "cannot index type Unit":
   `const T: [f32; 2] = [1.0, 2.0]`, then `T[0]`.
9. **Reading a field in the arguments of a call that lends the same struct.** `step(mut p, p.x)` with
   `fn step(mut p: P, d: f32)`. `let x = p.x` first is fine; copying a plain number out could come before the
   borrow. The one that comes up most.
10. **`1.0 + vec2(1.0, 2.0)` is a type mismatch**; the other way round is fine.
11. **`f32` has no `to_u32()` and no `fract()`, and there is no `log2`.** `x.trunc_i32().to_u32()` and
    `x - x.floor()` do the first two.
12. **Arrays of different lengths can't be the two arms of one `if`**, even when both are only lent as slices.
13. **`s.len()` is `usize`**, so it needs `.to_u32()` wherever an index is `u32`.

## Tools

14. **Errors inside an imported package point at `../site:1:1`** with no line of source.
15. **One undeclared dependency is reported six times**, once per file that sees it.
16. **The TypeScript writer stops the build on some signatures** (slices inside a struct pointer), after the
    `.wasm` is already written. `web/build.sh` looks for the file instead of trusting the exit code.
17. **On the web, a read-only slice is two arguments and a `mut` slice is a pointer to `{ptr, len}`.** Sensible,
    but written down nowhere; a host written by hand finds out by trapping.
18. **No way to say what a trap was.** The code is a number in memory at `__slime_trap_code`; the line that
    trapped would save the most time of anything here.
