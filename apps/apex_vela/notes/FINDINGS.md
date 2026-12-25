# What building Apex Vela found in Slime, for the v0.3 work

> **Historical branch findings.** The sections below describe the original game branch. For the current compiler, see the [v0.3 comparison and repro results](../../../docs/v0.3-apex-comparison.md), [typed resource API](../../../docs/v0.3-gpu-resources.md) and [remaining work](../../../docs/v0.3-remaining.md).

Apex Vela is a racing game of 9,093 lines of Slime in 14 packages (`apps/apex_vela`, branch `claude/slime-formula-racer-xxwf1a`). It is the second game after Slimefall, whose findings are in `apps/slimefall/notes/v03/FINDINGS.md` on the branch `claude/slime-showcase-game-0y99lf`. This file lists what is new here, or what this branch changes.

The branch starts at `main` as it was on 24 December 2026. Unlike the Slimefall branch, **it changes the compiler**, in commits of their own.

## Fixed on this branch, with tests

| What was wrong | Where | Test |
| --- | --- | --- |
| Shaders silently lost code: loops, `break`, constants, casts, assignment to a vector's part, and branches as values could compile to nothing or to zero (Slimefall's finding 20). They now work, or are an error. | `slime-lower/src/gpu_lower.rs` | `slime-lower/tests/gpu_lowering.rs` |
| No way to use textures, cube maps, shadow maps, samplers, derivatives or `discard` in a shader. Functions named `gpu_...` are now replaced by the chip's own operations. This is a stopgap, not a design: the names and the slot numbers deserve a proper form in v0.3. | `gpu_lower.rs`, `slime-gpu` | same |
| Two shader entry points with a uniform of the same name gave two bindings that clash. | `slime-gpu/src/naga_emit.rs` | same |
| A function that takes a slice was compiled again for every call, and the copies multiplied through nested calls. The game's text drawing became 23,388 functions: 2 MB of WebAssembly and a 99 second build. Now 396 KB and 8 seconds. | `slime-lower/src/mir_lower.rs`, `monomorphize_fn` | `slime-lower/tests/slices.rs` |
| A `mut` slice could not be lent to a function that only reads it. | `slime-mir`, `mir_lower.rs` | `slime-cli/tests/web_semantics.rs` |
| Large zeroed structs made the web build fail at the link with `memset` undefined. | `slime-llvm/src/emit.rs` | same |
| In a package, a name imported from another was not found right after `..`, as in `0u32..LAST` or `0u32..many(3u32)`. The step that renames imports took it for a field. | `slime-pkg/src/compile.rs`, `replace_identifiers` | `slime-pkg/tests/pkg_suite.rs` |
| In a package, a struct field with the name of a function there became an unknown field. Same step. | same | same |
| Errors in packages gave no file or line. They now name the package and the line and quote it. The span itself is still `1:1`, so an editor would point to the wrong place. | `slime-pkg/src/compile.rs` | none |

`replace_identifiers` works on text, before parsing. A field written short, as in `Car { wear }`, is still renamed when a function has that name. Renaming after name resolution would end this whole family.

## Still open

Each has an example in `repros/`. `sh repros/run.sh` checks and builds them all, and prints what happens today.

**Wrong without a word**
- `const_match_arm`: a constant's name in a `match` arm matches everything. (Slimefall's 07, still the most dangerous one.)
- `swizzle_assign`: `p.xy = ...` does nothing on the processor. (Slimefall's 09.)

**Passes `slime check`, then the build fails**
- `vector_min`: `min`, `max`, `clamp`, `mix`, `abs` on vectors. The error is about MIR, with no place in the source.
- `array_as_slice_twice`: `pull(mut a[0], a[1])`. Two different constant places in one array.
- `bindings_for_nested_structs`: the TypeScript writer stops on a struct that holds an array of structs, after the `.wasm` is written (`slime-interop/src/ts_emit.rs`, lines 834 and 884). `web/build.sh` has to ignore the failed command.

**Refused, and in the way of a game**
- `read_beside_mut`, `read_slice_beside_mut`: `push(mut p, p.x)`. The value could be read before the loan starts. This cost the most lines: every such call needs a `let` first.
- `scalar_plus_vector`: `1.0 + v`, which every shading language has.
- `shader_log2`: `log2` in a shader.
- `float_to_unsigned`, `float_bits`: no `to_u32()` or bits on an `f32`.
- `one_glyph_array_length`: there is no usable string without an allocator, so all text in the game is arrays of numbers, and two of different lengths can't be the arms of one `if`.
- `reserved_needs`: `needs` can't be a name, and the message does not say it is reserved.

## What held the picture back

- **Textures had to be added to `@gpu` first**, which took a large part of the work. Slime does have `@gpu(compute)` and storage buffers. The game does not use them: smoke, sparks and deciding what to draw run on the processor, so that part could go further.
- **No way to load a model, picture or sound.** Everything is written as code, which keeps the page small, but costs time for each shape.
- **No renderer in the library.** The game has its own drawing list, shadow maps, reflections, glow and blur: about 2,000 lines (`view`, `shade`, `stage`) that a second game would want to reuse.

## How it was tested

`web/test.mjs` plays the finished page by touch and by key. The shaders run on Dawn, the WebGPU implementation inside Chrome, with a driver that uses the processor. The browser is a stand-in. No real browser, phone or graphics chip has run it.
