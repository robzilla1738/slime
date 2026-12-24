# What building Slimefall found in Slime, for the v0.3 work

This is for whoever is working on Slime v0.3 and has not seen the game. Slimefall is a flight shooter of 7,079 lines of Slime in 9 packages (`apps/slimefall` on the branch `claude/slime-showcase-game-0y99lf`). Writing it, and then probing around each problem it hit, turned up the findings below.

- **Tested commit:** `211376f94f147a5e31246871b68848b1109d5488` of `main` (24 December 2026, "Refresh v0.3 handoff and record current CI status"). On 24 December, after the last run, `main` was still there, and GitHub had no v0.3 branch and no pull requests. Anything you have not pushed is not accounted for.
- **No compiler, runtime or library file was changed.** The branch only adds `apps/slimefall`.
- **Line numbers** are for that commit.
- **"Cause: confirmed"** means the code was read and explains every repro. **"Suspected"** means it was not traced all the way. No fix has been tried.

## New in this version

If you read the first version, search for **NEW**. Findings 1 to 19 keep their numbers and their text; only the counts, the short version, the untested list and the suggested order changed.

- **20:** shaders silently lose code. Part 1, after 4.
- **21:** the web page Slime generates draws nothing when the browser has WebGPU. Part 1, after 20.
- **22 and 23:** what the renderer and the library lack for good-looking 3D. Start of part 5.

**No physical GPU has run any of this.** The shaders and the generated page ran on Dawn, the WebGPU implementation inside Chrome (npm `webgpu` 0.6.2), with Mesa's `llvmpipe` driver, which does the GPU's work on the CPU. That shows what a shader computes and what WebGPU refuses. It says nothing about speed, about other drivers, or about a page in a real browser. The page ran in Node with a stand-in for the browser around it.

## Run the repros

```sh
cargo build --release
node apps/slimefall/notes/v03/run.mjs            # everything, a few seconds
node apps/slimefall/notes/v03/run.mjs 01_        # one finding
SLIME=/path/to/slime node apps/slimefall/notes/v03/run.mjs
```

It needs Node, and `cc` for the C cases. **NEW:** to run the shaders too, install the npm package `webgpu` in a folder of its own and a Vulkan driver (`mesa-vulkan-drivers` will do on a machine with no GPU), then add `WEBGPU=/that/folder/node_modules/webgpu/index.js`. Without it, shaders are judged by their text, and 3 cases are `skipped`.

Each case is checked, run in the VM, built as release WebAssembly and called. It prints one state, and notes where that differs from `baseline.txt`, the result on the commit above:

| State | Meaning | Today |
| --- | --- | ---: |
| `wrong` | builds and runs, gives a wrong answer or a false trap | 55 |
| `late` | `slime check` passes, the build fails | 53 |
| `rejected` | `slime check` fails | 37 |
| `ok` | right in the VM and in WebAssembly, or on WebGPU | 30 |

**NEW:** 27 of these are new: 16 `wrong`, 6 `late` and 5 `ok`. The older cases give the same results as before.

`cases/NN_name.slime` and `shaders/NN_name.slime` belong to finding NN, and `webapp/*` to finding 21. `cases/00_*` and `packages/same_name_two_packages` work today and should stay that way. A few cases are fixed by a good error instead of by running, and the text says which.

## The short version

1. **Fix findings 1 to 9, 20 and 21 first.** The program compiles, no warning appears, and the result is wrong.
2. **Most share one cause.** MIR lowering replaces what it cannot handle with a harmless-looking value: `Unit`, `true`, or length `0`. Turning those fallbacks into errors with a location (finding 10) would expose findings 5, 6, 8 and 9, the or-patterns of finding 1 and most of finding 11 at once, before any feature is added. I would start there. **NEW:** the shader compiler has the same habit in its own file, with `0.0` as the filler, and needs the same change (finding 20).
3. **The five-path comparison cannot catch these.** The VM and WebAssembly agreed on the same wrong answer in every `cases/` repro, because the fault is in the shared lowering. Tests need expected values written by hand. Ticket 04 already says so: "A shared frontend defect can fool every backend."
4. **NEW: graphics are held back by bugs first and by missing features second.** The language can already describe a good-looking picture (`picture/slime.png`, finding 22). The shader compiler drops ordinary code, the generated page does not start its pipeline, and nothing exists yet for depth, textures or models.

---

# Part 1: wrong results with no warning

## 1. `match` ignores or-patterns and nested patterns

```slime
match 3u32 { 9u32 | 37u32 => 1u32, _ => 0u32 }                    // gives 1, want 0
match Some(3u32) { Some(9u32) => 1u32, Some(_) => 0u32, None => 2u32 }  // gives 1, want 0
```

**What happens.** An arm with `|` always matches, for integers, ranges and enum variants, with or without a guard. An arm with a pattern inside `Some`, `Ok`, `Err`, an enum variant, a tuple or a struct matches on the outer shape alone: `Err(.A)` catches `Err(.B)`, `(9u32, _)` catches everything. `Some(Some(x))` tested against `Some(None)` traps with `InvalidEnumTag`.

**Cause: confirmed.** `lower_pattern_test` in `crates/slime-lower/src/mir_lower.rs:1729`. The `TupleStruct`, `Struct` and `EnumShorthand` arms compare the tag and never look at the inner patterns. The last arm, `_ => Bool(true)` at line 1862, catches `Or`, `Tuple` and `Slice`; plain structs get the same `true` just above it.

**Fix shape.** Recurse. An inner test must run only after the outer tag test passes, so it needs branches, not `And`. `Or` needs the same. Make the match on pattern kinds exhaustive, so that a new kind cannot fall through.

**Workaround used.** One arm per value, or a guard: `Some(x) if x == 9u32`.

**Test.** `01_*`, 13 cases. Also add: `|` inside `Some(..)`, `|` with bindings in both sides, a guard after a nested pattern, and an array in a pattern if you support it. Ticket 04, and the "Ranges and guards" row of `docs/v0.3-safety.md`.

## 2. `==` on `Option`, `Result` and enums compares only the variant

```slime
Some(3u32) == Some(4u32)    // true
Some(3u32) != Some(4u32)    // false
```

**Cause: confirmed.** `mir_lower.rs:1133` to `1171` takes the tags of both sides and compares those.

**Fix shape.** Compare payloads when tags match, or reject `==` on enums with payloads until that exists. Structs, arrays and tuples have no `==` either, but there the build fails (finding 11).

**Workaround.** `match` both sides. **Test.** `02_*`. Add payloads holding floats (NaN) and nested enums. Ticket 04.

## 3. The C library output disagrees with its own header

**Mutable slices do nothing.** For `pub fn fill(mut a: [u32], v: u32)` the header says

```c
void fill(SlimeMutSlice_U32 a, uint32_t v);   /* by value */
```

but the code is `define void @fill(ptr %p0, i32 %p1)`: it wants a pointer to that struct. Called as the header says on x86-64, it reads the caller's data as if it were a slice header. In the repro that data is zeros, so it saw length 0 and wrote nothing. With other data it would treat it as an address and write there.

**Small integers have the wrong size.** The header says `const uint8_t *ptr`, and `Px { r: u8, g: u8, n: u32 }` is asserted to be 8 bytes. The code reads four bytes for every `u8` and `u16`, so a correct C caller gets wrong values and reads past the end of its buffer. Summing the bytes 1, 2, 3, 4 gave 67,305,985.

**Cause: confirmed for sizes.** MIR has no 8 or 16-bit type (`crates/slime-mir/src/types.rs:38`), and `mir_lower.rs:369` to `371` maps them to `I32` and `U32`. The interop crate keeps its own, correct, widths. **Confirmed by reading the output for slices:** the header comes from `crates/slime-interop/src/c_emit.rs`, while lowering makes every `mut` parameter a reference.

**Why tests miss it.** `crates/slime-interop/tests/interop_e2e.rs:206` writes the exported functions in C itself, so that test never links the header with code the compiler built.

**Web is different.** The JavaScript bindings pass a pointer and widen each item, so they work. The cost there is four bytes for each `u8`, and a caller who reads memory directly must know it.

**Workaround.** None used; the game is web only and packs its pixels in `u32`. **Test.** `interop/c_mut_slice`, `interop/c_u8_slice`, `interop/c_u8_field`. Best of all, link each target's generated header with a library the compiler built, for every type the ABI accepts. Tickets 02 and 04.

## 4. Generated JavaScript bindings can overwrite tables

**What happens.** Two allocators share one memory. The module's own starts at `__heap_base`. The JavaScript one looks for an exported `__slime_heap_base` or `__heap_base`, finds neither, and starts at the end of the first pages. Once tables grow past those pages, an array passed from JavaScript lands on live rows. The repro ends in "memory access out of bounds". It could as easily corrupt data and carry on.

**Cause: confirmed.** `runtime/slime-rt-web/slime_host.mjs:130` picks the base. `crates/slime-llvm/src/driver.rs:90` never exports the symbol. The interop test passes `-Wl,--export=__heap_base` by hand (`interop_e2e.rs:533`, `712`), which hides it.

**Careful:** exporting `__heap_base` alone makes it worse, because both allocators would then start at the same address. The runtime already prefers `__slime_bump_alloc` if the module exports it, but no crate emits it. One allocator for both sides is the real fix.

**Workaround.** The game skips the bindings: it exports its own fixed buffers and passes no arrays in. **Test.** `interop/web_host_heap`, built through `slime build` and not by hand. Tickets 02 and 04.

## 20. NEW: shaders silently lose code

```slime
const K: f32 = 5.0
let r = 1.0 * K                                  // 0.0 in a shader

while k < x { k += 1u32  if k == 2u32 { n = 5u32 } }   // the `if` is missing from the shader
```

**What happens.** The same function is right in the VM and wrong on the GPU. The build succeeds and `slime check` says nothing. Each case below runs one function in both places:

| In a shader | Want | GPU gives |
| --- | ---: | ---: |
| an `if` that is the last thing in a loop body or block | 5 | 0 |
| a `while` that is the last thing in a block | 3 | 0 |
| `if .. { break }` | 2 | 10 |
| `if .. { continue }` | 2 | 3 |
| `if .. { return x }` | 5 | 3 |
| `for i in 0u32..n` | 6 | 0 |
| `loop { .. }` | 3 | 0 |
| a `f32` `const` | 5 | 0 |
| `if` or `match` used as an `f32` value | 5 | 0 |
| `.to_f32()` | 5 | 0 |
| `mat4.identity()` | 5 | 0 |
| a `mut` argument: the helper changes a copy | 4 | 3 |

Six relatives are caught, but only by Naga at the end of the build: an integer `const`, `if` as an integer value, `saturating_add`, `let y: u32 = 2` (it becomes an `i32`), `let (a, b) = ..`, and `v.xy = ..` (also wrong in the VM, finding 9). The message is "Function [0] 'f' is invalid", with no file or line.

**Cause: confirmed**, all in `crates/slime-lower/src/gpu_lower.rs`. It is a separate, much smaller lowering than `mir_lower.rs`, so fixing one does not fix the other.

- `lower_expr` answers `F32(0.0)` for whatever it does not know: other literals (line 602), every path that is not a local, so every `const` (618), unknown methods (749), unknown calls (791) and all other expressions (793). Where a float was expected, that is a valid shader with the wrong number.
- A block's last expression goes through `lower_expr`, which knows no control flow. So a last `if`, `while`, `break`, `continue` or `return` becomes an unused `0.0`. In `if x { break }`, the `break` is the last expression.
- `lower_stmt` (from 432) knows `if`, `while`, `return`, `break` and `continue`. `for`, `loop` and `match` fall through to `lower_expr`.
- A `let` with a pattern is skipped (438), and an assignment to something that is not a place is dropped (458), as in finding 9.

**Fix shape.** Replace the fallbacks with located errors, exactly as in finding 10. That alone removes the danger, except for `mut` arguments, which need their own error or a pointer. Then send a block's last expression through the statement path, and add `for`, `loop`, `match` and constants. `slime check` should run this lowering too.

**Workaround.** `while` with every way out in its condition, no `const`, a function that ends in a plain value, and no `if` at the end of a block. `picture/slime.slime` is written that way.

**Why tests miss it.** No test runs a shader and looks at the answer. `crates/slime-gpu/tests/shader_suite.rs` checks that shaders are valid, and a shader full of zeros is valid.

**Test.** `shaders/20_*`, 13 `wrong` and 6 `late`. `shaders/00_*` work and should stay. The method suits CI, because it needs no GPU: compile one function for the VM and as a compute shader, run both, compare. Tickets 04 and 21.

## 21. NEW: the generated web page draws nothing when WebGPU is there

The first web command in the README builds `apps/slime_asteroids` with `--release --bundle-html`. The page gives:

| Page | With WebGPU | Without |
| --- | --- | --- |
| `--release` | WebGPU refuses the pipeline, then the page throws "Expected 1 vertex buffer, got 4". Nothing is drawn | works, drawn with Canvas 2D |
| `--dev` | throws at the start: `missing WASM export "[object Object]"` | the same |

So the better browser gets the broken page. It falls back to Canvas 2D only when WebGPU is absent, not when it fails.

**Cause: confirmed for the first three. The last was read, not run, because the page stops before it.**

- **Shader names are lost.** `crates/slime-cli/src/commands.rs:257` and `263` look for the vertex and fragment functions in MIR, but `mir_lower.rs:435` leaves GPU functions out. The descriptor says `null`, and the page falls back to the name `particle_vert` (`runtime/slime-rt-web/slime_app_release.mjs:129`). The game's functions are `glow_vert` and `glow_frag`.
- **Buffers do not match.** The manifest lists one buffer for each field used, 4 here. The release page accepts exactly one (`slime_app_release.mjs:170`).
- **`--dev` reads `observe_exports` as strings** (`slime_app.mjs:211`), but they are objects. `tools/bundle_web.mjs:137` handles both.
- **Uniforms are never sent.** The release page makes the uniform buffers and never writes to them, so a camera would be all zeros. It also ignores `storage_columns`. The `--dev` page has code for both.

**Related.** `examples/02_particle_arena.slime` also builds as a page, and that page throws `missing export "slime_app_init"`. The bundler should refuse a program with no app. In shader manifests, `source_table` for a storage parameter is always the text `"particles"` (`gpu_lower.rs:213`).

**Why tests miss it.** `runtime/slime-rt-web/test_app_bundle.mjs` uses a pretend WebGPU, a handwritten descriptor that already says `particle_vert`, and a module written in C.

**Test.** `webapp/*`. Best is a test that builds the sample through `slime build`, runs the page on Dawn and checks that the canvas has more than one colour. `gpu.mjs page` does this. Ticket 21 asks for this game on physical WebGPU hardware; it needs this fixed first.

## 5. Strings and characters lose their value

```slime
"ab" == "xy"                                     // true
match 'b' { 'a' => 1u32, 'b' => 0u32, _ => 2u32 }   // 1
```

**Cause: confirmed.** `lower_literal` ends in `_ => ConstValue::Unit` (`mir_lower.rs:827`), so every `str` and `char` becomes the same empty value.

Until strings exist in MIR, using one where it matters should be an error. `char` could simply become a `u32`. **Workaround.** Every label in the game is an array of glyph numbers. **Test.** `05_*`. Ticket 10.

## 6. An array length that is not a plain number becomes 0

```slime
const N: usize = 8usize
let a: [u32; N] = [1u32; N]     // a.len() is 0, a[3] traps "len 0"
let b = [1u32; 4 * 2]           // b.len() is 0
```

This also covers parameters and struct fields, so `for x in a` quietly does nothing.

**Cause: confirmed.** `eval_const_usize` in `crates/slime-hir/src/lower.rs:1637` accepts only an integer literal. Its `None` then becomes `unwrap_or(0)` at `mir_lower.rs:352` and `1018`.

**Fix shape.** One constant evaluator, shared by array lengths, `const` items, patterns and range bounds. It would close findings 6 and 7 and the first five rows of 11. **Workaround.** Write the number. **Test.** `06_*`. Ticket 09.

## 7. A `const` as a match arm matches everything

```slime
const K: u32 = 9u32
match 3u32 { K => 1u32, _ => 0u32 }     // 1
```

**Cause: confirmed.** `lower_pattern` in `crates/slime-hir/src/lower.rs:1421` turns any lone name into a new variable, even one that names a `const`.

Either compare with the constant, or reject the name with an error. A warning for an arm that can never be reached would have caught this one and finding 1. **Workaround.** Literals, or `x if x == K`. **Test.** `07_const_arm`. Ticket 04 or 09.

## 8. `for` over anything but a named array or a written range runs zero times

```slime
for k in [1u32, 2u32, 3u32] { n += k }     // n stays 0
let r = 0u32..3u32
for k in r { n += 1u32 }                   // n stays 0
```

The same goes for the result of a call, a `str` and an `Option`. A named array, an array field, a table and a range written in the loop header all work.

**Cause: confirmed.** `lower_for` (`mir_lower.rs`, from about 1995) handles ranges by syntax. Everything else goes through `lower_place` at line 2098, which returns `None` for a value that is not a place, and the loop is then left out. Line 2313, `_ => {}`, does the same for other types.

**Fix shape.** Store the value in a temporary and loop over that. `check_for` in `crates/slime-check/src/checker.rs:2980` should reject types that cannot be looped over; today it gives the loop variable a fresh type and goes on. **Workaround.** `let` first, or a `while`. **Test.** `08_*`. Ticket 04.

## 9. Assigning to several vector components does nothing

```slime
let mut v = vec3(1.0, 1.0, 1.0)
v.xy = vec2(2.0, 2.0)       // v is unchanged
```

`v.xz += ...` and `s.v.xy = ...` are lost too. `v.x = ...` works. Spec 3.2 implies the assignment is valid, since it bans only repeated components.

**Cause: confirmed.** `HirStmtKind::Assign` at `mir_lower.rs:687` has `if let Some(place) = self.lower_place(..)` and no `else`. Any target that is not a place is dropped. **Workaround.** One component at a time. **Test.** `09_*`. Ticket 04.

---

# Part 2: the change that would help most

## 10. Make lowering fail loudly, and let `slime check` see it

`mir_lower.rs` has about 40 places that return `ConstValue::Unit` for something it does not support, besides the `true`, `0` and `_ => {}` fallbacks above. (Some of the 40 are correct: a `for` loop is `Unit`.) Two things follow:

- If the value is unused, or compared with another `Unit`, the program is silently wrong (part 1).
- If it is used, the MIR verifier stops the build, long after `slime check` said "0 errors", with something like this and nothing else:

```text
error: MIR verification failed:
  - BitAnd expects matching integer operands, got U32 and Unit
```

There is no file, line or function name, though the verifier's `MirDiagnostic` has a span. In a game of 7,000 lines I found the cause by deleting code until the message changed. **This cost more time than every missing feature together.**

**Where.** `crates/slime-cli/src/commands.rs:139`, `761` and `959` print only the message. 

**Suggested order**

1. Replace each fallback with a diagnostic that has a code and the expression's span ("closures passed as arguments are not supported yet"). The integer literal branch at `mir_lower.rs:810` already does this with E0319 and is a good model.
2. Print the function and source location with every verifier message.
3. Have `slime check` run lowering and verification, or at least `slime test` and the language server.
4. Add a CI rule: for every program in the corpus, `check` passing means that `build` passes. The `late` state in `run.mjs` tests that.

5. **NEW:** do steps 1 and 3 for `gpu_lower.rs` as well (finding 20).

**Test.** After step 1, no case for findings 5, 6, 8 or 9 should be `wrong`. After step 3, nothing in `cases/` should be `late`. `rejected` with a clear message is a good result. Tickets 04 and 09.

---

# Part 3: passes `slime check`, fails in the build

## 11. Features the checker accepts and the compiler cannot build

Each has a case named `11_*`. "Spec" means `docs/spec/01-grammar-and-types.md` promises it.

| What | Spec | Workaround used |
| --- | --- | --- |
| `const` made from an expression or another `const` (`W - 1u32`, `1.5 * 2.0`) | grammar | write the number |
| `const` arrays and `const` vectors | grammar | a function that returns it |
| `vec4(s)`, `vec3(v2, z)` | 3.2 | write every component |
| `min`, `clamp`, `mix`, `lerp`, `abs`, `floor`, `sqrt`, `sin` on vectors | 3.2 | per component |
| `vec3u(..)`, `mat3.from_cols(..)` | no | `mat4` works |
| `.get(i)` on arrays and slices | 3.4 | check the index first |
| `u8.try_from(x)` | 3.4 | compare first |
| `.to_u32()` on `i64` | not listed | go through another type |
| `Vec`, `String`, `str.len()`, `str` parameters | 3.3 | fixed arrays and tables |
| closures passed to a function, with or without captures | grammar | plain functions |
| `split_at`, `split_at_mut` | no | pass the slice and an offset |
| `.is_some()`, `.unwrap_or(x)` | no | `match` |
| `==` on structs, arrays and tuples, `^` on `bool` | no | compare fields |
| generic structs (`struct B<T> { v: T }`) | grammar | one struct for each type |
| `let P { x, y } = p`, `P { x, y } =>`, `Some((a, b)) =>` | grammar | read fields |
| `for k, x in array` | grammar | an index |
| passing a `mut` slice on to a function that only reads it | no | see below |

**Three that deserve more than a row**

- **`mut` slice to a reading function** (`11_mut_slice_as_shared`). `fn g(mut a: [f32]) { a[0] = 1.0; second(a) }` fails with "expects Slice { mutable: false }, got Slice { mutable: true }". This shaped the game more than any other gap. One frame is five exported calls so that each can borrow its buffers differently. Lending for reading should be allowed for the length of the call.
- **Two fixed indexes of one array** (`11_read_beside_mut_lend`). `g(mut a[0usize], a[1usize])` is refused by the MIR verifier, though the elements cannot overlap. The checker already compares fixed indexes and accepts it (`crates/slime-check/tests/negative_tests.rs:253`), so the two need to agree. Different fields of a struct work.
- **Repeating a value that cannot be copied** (`11_repeat_non_copy`) and **`.V(mut x)`** on a value used later (`11_match_mut_binding`) give "use of moved value `_t0`". Rejecting them may be right, but the message should name the type, suggest `@copy`, and come from `check`.

Tickets 09 and 10.

---

# Part 4: packages

## 12. Imports are done by text replacement

All of these come from `crates/slime-pkg/src/compile.rs`, which comments out the `use` lines, renames identifiers in the text, joins every package into one string and compiles that. **Cause: confirmed for each.**

| Repro in `packages/` | What happens | Why |
| --- | --- | --- |
| `import_after_range` | `0u32..M` with an imported `M`: "cannot find value `M`" | line 401 takes the second dot of `..` for a field access and skips the rename |
| `multiline_use` | `use liba.{` spread over lines: "expected item declaration" | `strip_use_lines` (188) and `parse_use_lines` (`graph.rs:394`) read one line at a time |
| `field_named_like_import` | a struct field with the name of an imported function: "no field `heat`" | the field is renamed where declared, but not after a dot |
| `field_named_like_own_fn` | the same inside one package. It checks alone and **breaks only when another package uses it** | the same |
| `undeclared_module` | `mod nothere` and calls into it pass `check`. As a statement, such a call vanishes | the module is never looked up. The right result is an error |

**Error locations are lost.** Any type error in a package that has dependencies is shown at `<folder>:1:1` with an empty line, even when it is in a dependency (`render_diags(file, "", ..)` at `commands.rs:758` and `956`).

**One file for each package.** Only `[lib] path` is read, and `mod other` does not load `other.slime`. The largest file in the game is 2,304 lines for that reason.

**Fix shape.** Resolve imports on syntax trees or HIR, and give each file its own `FileId`. That fixes the whole table and the locations together; patching the text rules one by one will leave more. **Workaround.** `0u32..(M)`, one-line `use`, names that never collide, and bisecting errors. **Also test** an error inside a dependency for its path and line. Tickets 09 and 12.

---

# Part 5: missing or refused

## 22. NEW: there is no 3D renderer

Shaders can be written in Slime, but nothing in Slime or its runtime can run more than one simple kind of drawing.

**What the web runtime does:** one pipeline and one pass, which draws a flat four-corner strip for each row of a table.

**What it lacks.** A search of `runtime`, `tools`, `crates` and `std` finds no use of any of these:

| Missing | What it stops |
| --- | --- |
| depth buffer | solid 3D objects that hide each other correctly |
| blending | glow, smoke, glass, soft edges |
| textures and samplers, in the runtime **and as types in shaders** | surface detail, shadow maps, reflections, reading an earlier pass |
| more than one pass, or drawing to an off-screen image | bloom, shadows, blur, colour grading |
| index buffers and meshes | models |
| starting a compute shader | simulation on the GPU. Compute shaders compile, but nothing in Slime starts them |

`Gpu.draw_instanced` (spec 03, section 3) and the `Gpu.Null` and `Gpu.Headless` worlds (spec 04) are described and do not exist.

**Native.** The only window is Linux X11, filled by the CPU (`runtime/slime-rt-native/slime_window_x11.c`). SPIR-V, MSL and HLSL are generated, but nothing loads them.

**What Slime could draw today.** `picture/slime.png` is one shader of 69 lines of Slime: shapes that melt together, soft shadow, gloss, rim light and fog. It needed the workarounds of finding 20 and my own code to start WebGPU, and it ran on the software device. Drawing like this needs no models or textures. It needs findings 20 and 21, a full-screen pass and working uniforms.

**About Slimefall.** The game draws everything on the CPU. That was my choice at the start, and I did not try its GPU path then. It is why the picture is rendered at 857 x 396 and enlarged.

**Order that pays soonest.** Full-screen pass and uniforms, then depth and blending, then off-screen images and more passes, then textures, then meshes and compute. Tickets 21 and 22; the renderer itself has no ticket in the roadmap.

## 23. NEW: nothing loads images, models or fonts

`std/` has audio, collections, color, csv, io, json, math, physics2d, ui and utf8. There is no reader for PNG or JPEG, none for glTF or OBJ, no font or text drawing for a GPU, and no way to build a file into the program.

**Workaround used.** Everything in Slimefall is made by code: shapes from formulas, letters from a hand-typed glyph table. The page can also pass raw bytes to an exported function.

**Smallest useful step.** A way to build a file's bytes into the module, and letting the browser decode images and pass in the pixels. A glTF reader in Slime would come after `u8` slices (finding 3), text and `Vec` (findings 5 and 11). Ticket 10.

## 13. Complete nested matches are called incomplete

```slime
match o { Some(Some(x)) => .., Some(None) => .., None => .. }   // E0312, missing Some(_)
match r { Ok(x) => .., Err(.A) => .., Err(.B) => .. }           // E0312, missing Err(_)
```

**Cause: confirmed.** `crates/slime-check/src/exhaust.rs:134` and `175`: a variant counts as covered only if one arm accepts its whole payload. The standard pattern-matrix method would answer this and unreachable arms together. Do it with finding 1: today an extra `_` arm silences the error and then runs into the wrong match. **Test.** `13_*`.

## 14. Syntax I kept reaching for

| Case | State |
| --- | --- |
| `if let`, `while let`, `let .. else` | not in the grammar. `if let` is the one I missed most |
| slices by range, `m[1usize..3usize]` | missing, and close behind |
| `loop { break value }` | in the grammar, refused as `()` |
| `loop { .. return n }` as the last expression | refused as `()`; it should have the never type |
| `const` and `fn` inside a function | in the grammar, "cannot find value" |
| a `const` or an open end in a range pattern | missing |
| `assert(cond, "text")` | read as a tuple. `assert cond, "text"` is the right form. The error could say so |

An operator at the start of a line ends the statement before it. The spec says so (1.6), but the error, "expected expression, found `&&`", could offer the fix.

## 15. Library gaps, most wanted first

- **Text:** `str` as bytes or by index, numbers to text.
- **Collections:** `Map.insert` and `.len()` do not exist, though spec 3.3 lists `Map` and `Set`.
- **Slices:** `fill`, `copy_from`, `swap`. Clearing a frame is a hand-written loop.
- **Bits:** `rotate_left`, `count_ones`, `leading_zeros`, `f32.to_bits`.
- **Conversions:** `.clamp_u8()` and `.wrap_u8()` are in spec 3.4 but missing. `bool`, `char` and plain enums have no `.to_u32()`.
- **Vectors:** `normalize` (spec 3.2), and `v[i]`.
- **Ranges:** `.step_by`, `.rev`.

Ticket 10.

---

# Part 6: output, speed and size

## 16. Two web builds that fail at link or code generation

- **`interop/link_memset`:** `[0.0; 400]` in a program with no tables: "undefined symbol: memset". `emit_wasm32_libc_shims` is only added when the program allocates (`crates/slime-llvm/src/emit.rs:292`), but LLVM can call `memset` at any time. **Confirmed.** Always emit the shims; unused ones are stripped.
- **`interop/web_array_field`:** an exported function that takes a `@copy` struct with a `[f32; 4]` field: "unsupported slice element type `nested fat pointer Slice ..`", with no location. **Suspected:** the ABI treats the array as a slice.

## 17. Checked slices cost more than they need to

**Every access checks the slice itself again:** that it is not null, does not wrap, lies in memory (a `memory.size` call) and is aligned. LLVM cannot move `memory.size` out of a loop. After `-Oz`, a plain sum over `[u32]` still does all four for each item, though LLVM has already removed the bounds check, the only one that depends on the item.

**Evidence, with its limits.** In an early build with only the terrain, I removed the repeats by hand from the compiler's output. The file went from 45,916 to 34,095 bytes and the best frame from about 41 to 30 ms. That was one experiment on one machine and has not been repeated on the finished game.

**Fix shape.** Check a slice once where it enters from outside, and trust it afterwards: memory never shrinks, and a slice cannot change inside a function. That keeps the safety. Tickets 05 to 08; your roadmap wants the baseline frozen first.

**Smaller points**

- **No SIMD switch** for WebAssembly, and `--release` always means `-Oz`. `-O3` doubled the size for little speed in a rough trial, so `-Oz` is a good default. A way to mark a few hot functions would be better than a global switch.
- **Memory is never returned** in WebAssembly. Making and dropping a 1,000-row table 1,000 times grew memory from 131,072 to 28,114,944 bytes. `docs/v0.3-safety.md` already records this. It means a long-running page must make its tables once.
- **`u8` slices use four bytes an item** in memory (finding 3).

## 18. Diagnostics and tools

- `slime test` gives a failure as `file#0:27..56`, which are byte offsets, and drops the text of `assert cond, "text"`.
- A trap in release WebAssembly shows as `unreachable` in `wasm-function[0]`. The reason is in memory at the address in the exported global `__slime_trap_code`. The generated JavaScript does not read it: the caller gets a plain `RuntimeError: unreachable`, not the `SlimeTrapError` that `slime_host.mjs` defines. There is no function name either. A build option to keep names would help. Ticket 17.
- `slime --help` says "Slime v0.1" (`crates/slime-cli/src/args.rs:894`). `slime build --help` is an "unknown option".

## 19. Where the documents and the compiler differ

- Spec 3.2 lists `vec4(s)`, `vec3(v2, z)`, `normalize` and vector forms of the maths functions. None build.
- Spec 3.3 lists `Vec`, `Map` and `Set` as built-in types. Of what I tried, only creating a `Vec` works.
- Spec 3.4 lists `try_from`, `.clamp_u8()`, `.wrap_u8()` and `.get(i)`. None build.
- The grammar allows items inside functions, `break` with a value, struct patterns, closures and generic structs. None build.
- **NEW:** spec 03 and 04 describe `Gpu.draw_instanced`, `Gpu.Null` and `Gpu.Headless`. None exist. Spec 03, section 2, says shader violations "are reported at the exact offending expression". Finding 20 shows many that are not reported at all.
- Spec 3.3 says that an exhaustive `match` is required. It does not say that nested patterns are ignored.

A line in the spec for each feature, saying which release builds it, would have saved most of my wrong turns. Running the spec's examples in CI would keep it true.

---

# Part 7: what worked, and should stay

- **Small, self-contained output.** The whole game is 328,808 bytes of WebAssembly with no imports. Nothing had to be written in JavaScript except input, sound output and the canvas.
- **`@no_alloc`.** About 249 functions carry it, checked through every call. The frame loop makes no allocations, and that needed no care on my part.
- **Tables and `Id`.** Enemies, shots and slime cells are tables. Stale handles return `None`, and `retain_mut` made removal easy. It is the best part of the language for games.
- **Traps instead of wrong numbers.** Overflow and bounds checks stop at the fault, on `u8` and `u16` too, and give the same trap code in the VM and in WebAssembly.
- **Speed of the tools.** A full release build of the game takes 8.6 s, and `check` feels instant.
- **`test` blocks in the source**, run in the VM, and borrow rules whose messages are clear when they come from `check`.
- **The size report after `--release`.**
- **Trailing-operator line continuation, named and default arguments, `where` limits on parameters, traits and methods** all behaved as written.

- **NEW: what shaders get right.** `while`, `if` with assignments, helper functions, structs, vectors and reading their components, uniforms, storage buffers and the maths functions I used (`sin`, `sqrt`, `exp`, `clamp`, `abs` and the like) behaved on Dawn. The three `00_shader_*` cases compare numbers with the VM; `picture/` was judged by eye. Sharing one function between CPU and GPU really works once finding 20 is out of the way.

The `00_*` cases pin 27 of the smaller behaviours. Please add to them.

## Measured numbers

24 December 2026, a shared 2.1 GHz Xeon cloud machine, Node v22.24.0, one thread. Treat times as rough and sizes as exact.

| What | Result | How |
| --- | --- | --- |
| Slime source | 7,079 lines, 9 packages | `wc -l` |
| WebAssembly | 328,808 B, 116,241 B with `gzip -9` | `slime build --release` |
| Whole page | 446,774 B | one HTML file, module included |
| Release build | 8.6 s | wall clock, compiler already built |
| Load and set-up | 22 ms | Node |
| One frame, median | 42 ms on the lightest world, 63 ms on the heaviest | scene 857 x 396, picture 1688 x 780, all drawn by the CPU |
| The same at lowest sharpness | 20 ms | |
| Where the 42 ms go | simulation 0.3, terrain and models 20.5, light and colour 11.7, final glass effect 8.4 | timer around each exported call |

**Not tested:** a real browser or phone, the native window, the JIT, Windows or macOS, Rust bindings, and any C compiler but the system `cc` on x86-64 Linux. The `cases/` ran in the VM and in WebAssembly only, though native code shares the lowering at fault.

**NEW: graphics, by how far each got**

| | State |
| --- | --- |
| WGSL shaders | **ran** on Dawn with a software device. Never on a physical GPU |
| The generated page | **ran** in Node with Dawn and a stand-in page. Never in a real browser |
| SPIR-V, MSL and HLSL | generated and accepted by Naga. **Never loaded or run** |
| Speed of any shader | **not measured.** A software device cannot tell |

## Suggested order of work

1. Finding 10, steps 1 and 2: loud, located errors. **NEW:** in `gpu_lower.rs` too, which turns finding 20 from wrong pictures into messages. Everything after it gets easier.
2. Findings 1, 2 and 13 together, as one pattern and equality change with hand-written expected values.
3. Findings 3 and 4, because they can corrupt a caller's memory.
4. **NEW:** finding 21. The fixes are small, and until then the sample in the README fails in browsers with WebGPU.
5. One constant evaluator: findings 6, 7, the `const` rows of 11, and constants in shaders.
6. Findings 5, 8 and 9, which are small once 10 is in. **NEW:** then the rest of finding 20: `for`, `loop`, `match` and block endings in shaders, with the CPU against GPU test in CI.
7. Package linking on syntax trees: finding 12.
8. Lending a `mut` slice for reading, slices by range, `if let`: the three gaps that most changed how the game had to be written.
9. **NEW:** finding 22 in the order given there, then 23. If looks matter most for v0.3, move the full-screen pass and uniforms up to follow step 6.
10. Finding 17, after your benchmark baseline is frozen.
