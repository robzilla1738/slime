# Slime conformance table

Generated from `conformance/table.toml` by `conformance/verify.py --write-docs`.
Do not edit by hand. Each cell names a runnable program under
`conformance/cases/` and is either `works` or `refused:<error code>`
(`E<code>` compiler diagnostic or `TRAP_<n>` standardized runtime trap code).

- Rows: 1095 (77 features, 1018 library operations)
- Cells: 4380 (4002 works, 378 refused)
- Backends: vm, jit, native, wasm
- Spec rules linked: 119
- Recorded gaps: 5

## Language features

Each row is one language feature. Every cell runs the listed program on that backend.

### `feature.lex_comments_whitespace` — Line, doc and nested block comments

Comments and whitespace separate tokens.

Spec: `01#1`, `01#1.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_comments_whitespace.slime` |
| jit | `works` | `conformance/cases/feature/lex_comments_whitespace.slime` |
| native | `works` | `conformance/cases/feature/lex_comments_whitespace.slime` |
| wasm | `works` | `conformance/cases/feature/lex_comments_whitespace.slime` |

### `feature.lex_identifiers_keywords` — Identifiers and reserved keywords

Identifiers and control-flow keywords parse.

Spec: `01#1.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_identifiers_keywords.slime` |
| jit | `works` | `conformance/cases/feature/lex_identifiers_keywords.slime` |
| native | `works` | `conformance/cases/feature/lex_identifiers_keywords.slime` |
| wasm | `works` | `conformance/cases/feature/lex_identifiers_keywords.slime` |

### `feature.lex_integer_literals` — Integer literal forms and suffixes

Decimal, hex, octal, binary, underscores and suffixes.

Spec: `01#1.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_integer_literals.slime` |
| jit | `works` | `conformance/cases/feature/lex_integer_literals.slime` |
| native | `works` | `conformance/cases/feature/lex_integer_literals.slime` |
| wasm | `works` | `conformance/cases/feature/lex_integer_literals.slime` |

### `feature.lex_float_literals` — Float literal forms and suffixes

Float literals with exponents and suffixes.

Spec: `01#1.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_float_literals.slime` |
| jit | `works` | `conformance/cases/feature/lex_float_literals.slime` |
| native | `works` | `conformance/cases/feature/lex_float_literals.slime` |
| wasm | `works` | `conformance/cases/feature/lex_float_literals.slime` |

### `feature.lex_string_char_bool` — Strings, raw strings, chars and bools

Escaped and raw strings, Unicode chars and bools.

Spec: `01#1.3`, `09#4`, `10#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_string_char_bool.slime` |
| jit | `works` | `conformance/cases/feature/lex_string_char_bool.slime` |
| native | `works` | `conformance/cases/feature/lex_string_char_bool.slime` |
| wasm | `works` | `conformance/cases/feature/lex_string_char_bool.slime` |

### `feature.lex_operators_precedence` — Operator precedence and associativity

Arithmetic, bitwise, logical, range and comparison precedence.

Spec: `01#1.4`, `10#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_operators_precedence.slime` |
| jit | `works` | `conformance/cases/feature/lex_operators_precedence.slime` |
| native | `works` | `conformance/cases/feature/lex_operators_precedence.slime` |
| wasm | `works` | `conformance/cases/feature/lex_operators_precedence.slime` |

### `feature.lex_optional_semicolons` — Optional semicolons and multiline chains

Newline-terminated statements and leading-dot chains.

Spec: `01#1.5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/lex_optional_semicolons.slime` |
| jit | `works` | `conformance/cases/feature/lex_optional_semicolons.slime` |
| native | `works` | `conformance/cases/feature/lex_optional_semicolons.slime` |
| wasm | `works` | `conformance/cases/feature/lex_optional_semicolons.slime` |

### `feature.grammar_items` — Module items: structs, enums, traits, impls and aliases

Core item declarations and type aliases.

Spec: `01#1`, `01#2`, `00#5`, `11#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/grammar_items.slime` |
| jit | `works` | `conformance/cases/feature/grammar_items.slime` |
| native | `works` | `conformance/cases/feature/grammar_items.slime` |
| wasm | `works` | `conformance/cases/feature/grammar_items.slime` |

### `feature.grammar_modules_aliases` — Modules, imports and aliases

Inline modules and use aliases preserve type identity.

Spec: `01#2`, `01#2.1`, `06#1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/grammar_modules_aliases.slime` |
| jit | `works` | `conformance/cases/feature/grammar_modules_aliases.slime` |
| native | `works` | `conformance/cases/feature/grammar_modules_aliases.slime` |
| wasm | `works` | `conformance/cases/feature/grammar_modules_aliases.slime` |

### `feature.types_scalars_math` — Scalars, vectors, matrices and math helpers

Integer and float scalars, vector math and rounding.

Spec: `01#3`, `01#3.1`, `00#1`, `00#2`, `00#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/types_scalars_math.slime` |
| jit | `works` | `conformance/cases/feature/types_scalars_math.slime` |
| native | `works` | `conformance/cases/feature/types_scalars_math.slime` |
| wasm | `works` | `conformance/cases/feature/types_scalars_math.slime` |

### `feature.types_elementary_math` — Elementary math, div_rn and min/max

CORE-MATH elementary functions and explicit division.

Spec: `01#3.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/types_elementary_math.slime` |
| jit | `works` | `conformance/cases/feature/types_elementary_math.slime` |
| native | `works` | `conformance/cases/feature/types_elementary_math.slime` |
| wasm | `works` | `conformance/cases/feature/types_elementary_math.slime` |

### `feature.types_compound` — Option, Result, arrays, slices, ranges and tuples

Built-in compound and verification types.

Spec: `01#3.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/types_compound.slime` |
| jit | `works` | `conformance/cases/feature/types_compound.slime` |
| native | `works` | `conformance/cases/feature/types_compound.slime` |
| wasm | `works` | `conformance/cases/feature/types_compound.slime` |

### `feature.types_collections` — Vec, Map, Set, table and columns

Owned collection and SoA containers.

Spec: `01#3.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/types_collections.slime` |
| jit | `works` | `conformance/cases/feature/types_collections.slime` |
| native | `works` | `conformance/cases/feature/types_collections.slime` |
| wasm | `works` | `conformance/cases/feature/types_collections.slime` |

### `feature.numeric_conversions_checked` — Checked, wrapping and saturating arithmetic

Explicit conversions, bit helpers and checked alternatives.

Spec: `01#3.3`, `02#standardized-runtime-trap-codes`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/numeric_conversions_checked.slime` |
| jit | `works` | `conformance/cases/feature/numeric_conversions_checked.slime` |
| native | `works` | `conformance/cases/feature/numeric_conversions_checked.slime` |
| wasm | `works` | `conformance/cases/feature/numeric_conversions_checked.slime` |

### `feature.numeric_pointer_width` — Pointer-width integers

usize/isize follow target pointer width.

Spec: `01#3.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/numeric_pointer_width.slime` |
| jit | `works` | `conformance/cases/feature/numeric_pointer_width.slime` |
| native | `works` | `conformance/cases/feature/numeric_pointer_width.slime` |
| wasm | `works` | `conformance/cases/feature/numeric_pointer_width.slime` |

### `feature.generics_traits` — Generics, trait bounds and default methods

Generic functions, impls, supertraits and default methods.

Spec: `01#3.4`, `00#4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/generics_traits.slime` |
| jit | `works` | `conformance/cases/feature/generics_traits.slime` |
| native | `works` | `conformance/cases/feature/generics_traits.slime` |
| wasm | `works` | `conformance/cases/feature/generics_traits.slime` |

### `feature.generics_dyn_shared` — dyn Trait, Box<dyn>, Shared<T> and closures

Dynamic dispatch, acyclic shared values and closures.

Spec: `01#3.4`, `02#6`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/generics_dyn_shared.slime` |
| jit | `works` | `conformance/cases/feature/generics_dyn_shared.slime` |
| native | `works` | `conformance/cases/feature/generics_dyn_shared.slime` |
| wasm | `works` | `conformance/cases/feature/generics_dyn_shared.slime` |

### `feature.generics_comptime` — Comptime schema reflection

Comptime field iteration and projected reads.

Spec: `01#3.4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/generics_comptime.slime` |
| jit | `works` | `conformance/cases/feature/generics_comptime.slime` |
| native | `works` | `conformance/cases/feature/generics_comptime.slime` |
| wasm | `works` | `conformance/cases/feature/generics_comptime.slime` |

### `feature.text_print_format` — print, println and format

Universal printing and string formatting.

Spec: `01#3.5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/text_print_format.slime` |
| jit | `works` | `conformance/cases/feature/text_print_format.slime` |
| native | `works` | `conformance/cases/feature/text_print_format.slime` |
| wasm | `works` | `conformance/cases/feature/text_print_format.slime` |

### `feature.text_fmt_into_noalloc` — @no_alloc fmt_into

Zero-allocation formatting into a caller buffer.

Spec: `01#3.5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/text_fmt_into_noalloc.slime` |
| jit | `works` | `conformance/cases/feature/text_fmt_into_noalloc.slime` |
| native | `works` | `conformance/cases/feature/text_fmt_into_noalloc.slime` |
| wasm | `works` | `conformance/cases/feature/text_fmt_into_noalloc.slime` |

### `feature.text_utf8_methods` — UTF-8 text and String methods

Search, split, trim, replace, chars/bytes and parse.

Spec: `01#3.5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/text_utf8_methods.slime` |
| jit | `works` | `conformance/cases/feature/text_utf8_methods.slime` |
| native | `works` | `conformance/cases/feature/text_utf8_methods.slime` |
| wasm | `works` | `conformance/cases/feature/text_utf8_methods.slime` |

### `feature.match_error_refinements` — Exhaustive match, ? and where refinements

Pattern matching, error propagation and checked refinements.

Spec: `01#3.6`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/match_error_refinements.slime` |
| jit | `works` | `conformance/cases/feature/match_error_refinements.slime` |
| native | `works` | `conformance/cases/feature/match_error_refinements.slime` |
| wasm | `works` | `conformance/cases/feature/match_error_refinements.slime` |

### `feature.ownership_move_copy` — Move by default and opt-in @copy

Copy structs remain usable; owners move.

Spec: `02#1`, `02#1.1`, `00#1`, `00#2`, `00#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_move_copy.slime` |
| jit | `works` | `conformance/cases/feature/ownership_move_copy.slime` |
| native | `works` | `conformance/cases/feature/ownership_move_copy.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_move_copy.slime` |

### `feature.ownership_clone_derive` — @derive(Clone, PartialEq)

Derived cloning and structural comparison.

Spec: `02#explicit-cloning-and-comparison`, `01#3.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_clone_derive.slime` |
| jit | `works` | `conformance/cases/feature/ownership_clone_derive.slime` |
| native | `works` | `conformance/cases/feature/ownership_clone_derive.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_clone_derive.slime` |

### `feature.ownership_parameter_modes` — Read, mut and take parameter modes

Call sites match declared parameter passing modes.

Spec: `02#1.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_parameter_modes.slime` |
| jit | `works` | `conformance/cases/feature/ownership_parameter_modes.slime` |
| native | `works` | `conformance/cases/feature/ownership_parameter_modes.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_parameter_modes.slime` |

### `feature.ownership_returned_views` — Returned views and from declarations

Lifetime-free views borrow from named sources.

Spec: `02#1.2.1`, `02#1.2.4`, `00#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_returned_views.slime` |
| jit | `works` | `conformance/cases/feature/ownership_returned_views.slime` |
| native | `works` | `conformance/cases/feature/ownership_returned_views.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_returned_views.slime` |

### `feature.ownership_view_spans` — view struct, spans and Owned</V>

Borrowed aggregates, spans and owned views.

Spec: `02#1.2.1`, `02#1.2.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_view_spans.slime` |
| jit | `works` | `conformance/cases/feature/ownership_view_spans.slime` |
| native | `works` | `conformance/cases/feature/ownership_view_spans.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_view_spans.slime` |

### `feature.ownership_view_struct_field` — Replacing one field in a view struct

Replacing a view field retires the previous loan.

Spec: `02#1.2.6`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_view_struct_field.slime` |
| jit | `works` | `conformance/cases/feature/ownership_view_struct_field.slime` |
| native | `works` | `conformance/cases/feature/ownership_view_struct_field.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_view_struct_field.slime` |

### `feature.ownership_reassign_slice` — Reassigning shared and mutable slices

Slice bindings switch lenders safely.

Spec: `02#1.2.5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_reassign_slice.slime` |
| jit | `works` | `conformance/cases/feature/ownership_reassign_slice.slime` |
| native | `works` | `conformance/cases/feature/ownership_reassign_slice.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_reassign_slice.slime` |

### `feature.ownership_vec_place_index` — Non-Copy Vec place indexing

Borrowing rows and resizing after last use.

Spec: `02#1.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_vec_place_index.slime` |
| jit | `works` | `conformance/cases/feature/ownership_vec_place_index.slime` |
| native | `works` | `conformance/cases/feature/ownership_vec_place_index.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_vec_place_index.slime` |

### `feature.ownership_raii_nested` — Deterministic RAII and recursive drops

Nested owned containers release their storage.

Spec: `02#1.4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_raii_nested.slime` |
| jit | `works` | `conformance/cases/feature/ownership_raii_nested.slime` |
| native | `works` | `conformance/cases/feature/ownership_raii_nested.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_raii_nested.slime` |

### `feature.ownership_scoped_mut` — Law of exclusivity and scoped mut captures

Disjoint mutable borrows and scoped captures.

Spec: `02#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/ownership_scoped_mut.slime` |
| jit | `works` | `conformance/cases/feature/ownership_scoped_mut.slime` |
| native | `works` | `conformance/cases/feature/ownership_scoped_mut.slime` |
| wasm | `works` | `conformance/cases/feature/ownership_scoped_mut.slime` |

### `feature.tasks_borrow_until_join` — Borrowing until tasks join

Scoped task borrows end at join.

Spec: `02#2.1`, `08#1`, `08#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tasks_borrow_until_join.slime` |
| jit | `works` | `conformance/cases/feature/tasks_borrow_until_join.slime` |
| native | `works` | `conformance/cases/feature/tasks_borrow_until_join.slime` |
| wasm | `works` | `conformance/cases/feature/tasks_borrow_until_join.slime` |

### `feature.tasks_generic_transfer` — Generic task and transfer requirements

Generic senders satisfy transfer bounds.

Spec: `02#2.2`, `08#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tasks_generic_transfer.slime` |
| jit | `works` | `conformance/cases/feature/tasks_generic_transfer.slime` |
| native | `works` | `conformance/cases/feature/tasks_generic_transfer.slime` |
| wasm | `works` | `conformance/cases/feature/tasks_generic_transfer.slime` |

### `feature.tasks_generic_callbacks` — Generic functions as callbacks

Function pointers and closures as generic callbacks.

Spec: `02#2.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tasks_generic_callbacks.slime` |
| jit | `works` | `conformance/cases/feature/tasks_generic_callbacks.slime` |
| native | `works` | `conformance/cases/feature/tasks_generic_callbacks.slime` |
| wasm | `works` | `conformance/cases/feature/tasks_generic_callbacks.slime` |

### `feature.tasks_bounded_channel` — Bounded channel operations

Send, recv, close and queue states.

Spec: `02#2.4`, `08#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tasks_bounded_channel.slime` |
| jit | `works` | `conformance/cases/feature/tasks_bounded_channel.slime` |
| native | `works` | `conformance/cases/feature/tasks_bounded_channel.slime` |
| wasm | `works` | `conformance/cases/feature/tasks_bounded_channel.slime` |

### `feature.tasks_par_for` — Parallel loops with side effects

par for runs over ranges with atomics.

Spec: `02#2.5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tasks_par_for.slime` |
| jit | `works` | `conformance/cases/feature/tasks_par_for.slime` |
| native | `works` | `conformance/cases/feature/tasks_par_for.slime` |
| wasm | `works` | `conformance/cases/feature/tasks_par_for.slime` |

### `feature.columns_projection` — columns<T> and disjoint projections

Handle-free SoA storage and projected views.

Spec: `02#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/columns_projection.slime` |
| jit | `works` | `conformance/cases/feature/columns_projection.slime` |
| native | `works` | `conformance/cases/feature/columns_projection.slime` |
| wasm | `works` | `conformance/cases/feature/columns_projection.slime` |

### `feature.table_generations` — table<T> and Id<T> generations

Generational handles, removal and stale lookup.

Spec: `02#4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/table_generations.slime` |
| jit | `works` | `conformance/cases/feature/table_generations.slime` |
| native | `works` | `conformance/cases/feature/table_generations.slime` |
| wasm | `works` | `conformance/cases/feature/table_generations.slime` |

### `feature.linear_consume` — @linear must-consume resources

Linear values are consumed exactly once.

Spec: `02#5`, `08#4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/linear_consume.slime` |
| jit | `works` | `conformance/cases/feature/linear_consume.slime` |
| native | `works` | `conformance/cases/feature/linear_consume.slime` |
| wasm | `works` | `conformance/cases/feature/linear_consume.slime` |

### `feature.map_set_deterministic` — Deterministic Map/Set and entry API

Insertion order, str lookup, entry and removal.

Spec: `02#6`, `00#1`, `04#5`, `06#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/map_set_deterministic.slime` |
| jit | `works` | `conformance/cases/feature/map_set_deterministic.slime` |
| native | `works` | `conformance/cases/feature/map_set_deterministic.slime` |
| wasm | `works` | `conformance/cases/feature/map_set_deterministic.slime` |

### `feature.no_alloc_pure` — @no_alloc transitive allocation checks

Pure allocation-free function compiles.

Spec: `02#6`, `02#7`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/no_alloc_pure.slime` |
| jit | `works` | `conformance/cases/feature/no_alloc_pure.slime` |
| native | `works` | `conformance/cases/feature/no_alloc_pure.slime` |
| wasm | `works` | `conformance/cases/feature/no_alloc_pure.slime` |

### `feature.gpu_entry_points` — @gpu vertex, fragment and compute entry points

Shader entry points and attributes compile in the @gpu subset.

Spec: `03#1`, `03#2`, `03#running-a-map-in-the-browser`, `03#choosing-a-backend-by-measured-cost`, `03#keeping-simulation-state-on-the-gpu`, `03#replaying-a-sequence-on-the-gpu`, `00#2`, `00#3`, `03#6`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/gpu_entry_points.slime` |
| jit | `works` | `conformance/cases/feature/gpu_entry_points.slime` |
| native | `works` | `conformance/cases/feature/gpu_entry_points.slime` |
| wasm | `works` | `conformance/cases/feature/gpu_entry_points.slime` |

### `feature.gpu_pointwise` — Pointwise @cpu_gpu functions

CPU call and shader generation for @cpu_gpu.

Spec: `03#pointwise-cpu-gpu-functions-v0-0-6-preview`, `03#6`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/gpu_pointwise.slime` |
| jit | `works` | `conformance/cases/feature/gpu_pointwise.slime` |
| native | `works` | `conformance/cases/feature/gpu_pointwise.slime` |
| wasm | `works` | `conformance/cases/feature/gpu_pointwise.slime` |

### `feature.gpu_workgroup_memory` — Workgroup memory, barriers and buffer exclusivity

Workgroup variables and barriers in compute shaders.

Spec: `03#3`, `03#4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/gpu_workgroup_memory.slime` |
| jit | `works` | `conformance/cases/feature/gpu_workgroup_memory.slime` |
| native | `works` | `conformance/cases/feature/gpu_workgroup_memory.slime` |
| wasm | `works` | `conformance/cases/feature/gpu_workgroup_memory.slime` |

### `feature.gpu_layout_structs` — std140/std430 layouts, slots and column pruning

Shader struct layouts and uniform bindings.

Spec: `03#2`, `03#resource-slots-and-derivative-diagnostics`, `03#4`, `03#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/gpu_layout_structs.slime` |
| jit | `works` | `conformance/cases/feature/gpu_layout_structs.slime` |
| native | `works` | `conformance/cases/feature/gpu_layout_structs.slime` |
| wasm | `works` | `conformance/cases/feature/gpu_layout_structs.slime` |

### `feature.caps_uses_with` — Explicit capabilities uses/with and fixed clock

Effects are declared and providers bound lexically.

Spec: `04#1`, `04#fixed-frame-deltas-in-callbacks`, `00#3`, `04#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/caps_uses_with.slime` |
| jit | `works` | `conformance/cases/feature/caps_uses_with.slime` |
| native | `works` | `conformance/cases/feature/caps_uses_with.slime` |
| wasm | `works` | `conformance/cases/feature/caps_uses_with.slime` |

### `feature.caps_runtime_grants` — Runtime grants for files and effects

File access uses the runtime grant.

Spec: `04#runtime-grants`, `04#rooted-files-in-0-0-8`, `06#4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/caps_runtime_grants.slime` |
| jit | `works` | `conformance/cases/feature/caps_runtime_grants.slime` |
| native | `works` | `conformance/cases/feature/caps_runtime_grants.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/feature/caps_runtime_grants.slime` |

### `feature.caps_rooted_files` — Rooted files and atomic writes

mkdir_p, exists, write_atomic and read_bytes.

Spec: `04#rooted-files-in-0-0-8`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/caps_rooted_files.slime` |
| jit | `works` | `conformance/cases/feature/caps_rooted_files.slime` |
| native | `works` | `conformance/cases/feature/caps_rooted_files.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/feature/caps_rooted_files.slime` |

### `feature.verify_forall` — Seeded forall property tests

forall tests type-check and run in the test runner.

Spec: `04#2`, `04#2.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/verify_forall.slime` |
| jit | `works` | `conformance/cases/feature/verify_forall.slime` |
| native | `works` | `conformance/cases/feature/verify_forall.slime` |
| wasm | `works` | `conformance/cases/feature/verify_forall.slime` |

### `feature.verify_std_verify` — Bounded model checker std.verify

std.verify explore runs over packed states.

Spec: `04#2.2`, `04#2`, `00#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/verify_std_verify.slime` |
| jit | `works` | `conformance/cases/feature/verify_std_verify.slime` |
| native | `works` | `conformance/cases/feature/verify_std_verify.slime` |
| wasm | `works` | `conformance/cases/feature/verify_std_verify.slime` |

### `feature.sim_std_sim` — Deterministic simulation types std.sim

SimClock and SimSeed produce deterministic values.

Spec: `04#4.3`, `00#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/sim_std_sim.slime` |
| jit | `works` | `conformance/cases/feature/sim_std_sim.slime` |
| native | `works` | `conformance/cases/feature/sim_std_sim.slime` |
| wasm | `works` | `conformance/cases/feature/sim_std_sim.slime` |

### `feature.recording_secret` — Recording and Secret<T> scrubbing

Secret values read and clone safely.

Spec: `04#4`, `04#4.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/recording_secret.slime` |
| jit | `works` | `conformance/cases/feature/recording_secret.slime` |
| native | `works` | `conformance/cases/feature/recording_secret.slime` |
| wasm | `works` | `conformance/cases/feature/recording_secret.slime` |

### `feature.recording_release_order` — Collection release expectations

Deterministic release order is recorded.

Spec: `04#4.2`, `04#collection-release-expectations`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/recording_release_order.slime` |
| jit | `works` | `conformance/cases/feature/recording_release_order.slime` |
| native | `works` | `conformance/cases/feature/recording_release_order.slime` |
| wasm | `works` | `conformance/cases/feature/recording_release_order.slime` |

### `feature.clock_replay_fixture` — Clock replay fixtures

Fixed clock reads and recorded fixture syntax.

Spec: `04#4.2`, `04#clock-fixtures`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/clock_replay_fixture.slime` |
| jit | `works` | `conformance/cases/feature/clock_replay_fixture.slime` |
| native | `works` | `conformance/cases/feature/clock_replay_fixture.slime` |
| wasm | `works` | `conformance/cases/feature/clock_replay_fixture.slime` |

### `feature.tooling_budget_export` — @budget, @export and inspectable artifacts

Budgeted module with a no_alloc ABI export.

Spec: `05#1`, `05#2`, `00#4`, `05#4`, `05#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tooling_budget_export.slime` |
| jit | `works` | `conformance/cases/feature/tooling_budget_export.slime` |
| native | `works` | `conformance/cases/feature/tooling_budget_export.slime` |
| wasm | `works` | `conformance/cases/feature/tooling_budget_export.slime` |

### `feature.tooling_cartridge_columns` — Engine cartridges and ABI-safe exports

Exportable function over a slice of Copy records.

Spec: `05#3`, `05#ed25519-package-trust-cards-runtime-libraries`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tooling_cartridge_columns.slime` |
| jit | `works` | `conformance/cases/feature/tooling_cartridge_columns.slime` |
| native | `works` | `conformance/cases/feature/tooling_cartridge_columns.slime` |
| wasm | `works` | `conformance/cases/feature/tooling_cartridge_columns.slime` |

### `feature.tooling_extern_c` — Foreign imports extern "c"

Foreign C declaration parses in a module.

Spec: `05#foreign-imports-extern-c-slime-bind-links`, `09#1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tooling_extern_c.slime` |
| jit | `works` | `conformance/cases/feature/tooling_extern_c.slime` |
| native | `works` | `conformance/cases/feature/tooling_extern_c.slime` |
| wasm | `works` | `conformance/cases/feature/tooling_extern_c.slime` |

### `feature.tooling_world` — @world, @step and @params surface

World state and step declaration compile.

Spec: `04#3`, `01#3.2`, `05#4`, `05#5`, `00#1`, `00#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/tooling_world.slime` |
| jit | `works` | `conformance/cases/feature/tooling_world.slime` |
| native | `works` | `conformance/cases/feature/tooling_world.slime` |
| wasm | `works` | `conformance/cases/feature/tooling_world.slime` |

### `feature.refusal_use_after_move` — Refuse use after move

Using a moved owner is refused with E0407.

Spec: `02#1.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0407` | `conformance/cases/feature/refusal_use_after_move.slime` |
| jit | `refused:E0407` | `conformance/cases/feature/refusal_use_after_move.slime` |
| native | `refused:E0407` | `conformance/cases/feature/refusal_use_after_move.slime` |
| wasm | `refused:E0407` | `conformance/cases/feature/refusal_use_after_move.slime` |

### `feature.refusal_borrow_parent` — Refuse replacing a borrowed parent

Replacing the parent of a live label is refused.

Spec: `02#1.2.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0404` | `conformance/cases/feature/refusal_borrow_parent.slime` |
| jit | `refused:E0404` | `conformance/cases/feature/refusal_borrow_parent.slime` |
| native | `refused:E0404` | `conformance/cases/feature/refusal_borrow_parent.slime` |
| wasm | `refused:E0404` | `conformance/cases/feature/refusal_borrow_parent.slime` |

### `feature.refusal_linear_unconsumed` — Refuse unconsumed @linear value

Dropping a linear value without consumption is refused.

Spec: `02#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E_LINEAR_UNCONSUMED` | `conformance/cases/feature/refusal_linear_unconsumed.slime` |
| jit | `refused:E_LINEAR_UNCONSUMED` | `conformance/cases/feature/refusal_linear_unconsumed.slime` |
| native | `refused:E_LINEAR_UNCONSUMED` | `conformance/cases/feature/refusal_linear_unconsumed.slime` |
| wasm | `refused:E_LINEAR_UNCONSUMED` | `conformance/cases/feature/refusal_linear_unconsumed.slime` |

### `feature.refusal_no_alloc_heap` — Refuse heap allocation in @no_alloc

Vec allocation inside @no_alloc is refused.

Spec: `02#6`, `02#7.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E_ALLOC_IN_NO_ALLOC` | `conformance/cases/feature/refusal_no_alloc_heap.slime` |
| jit | `refused:E_ALLOC_IN_NO_ALLOC` | `conformance/cases/feature/refusal_no_alloc_heap.slime` |
| native | `refused:E_ALLOC_IN_NO_ALLOC` | `conformance/cases/feature/refusal_no_alloc_heap.slime` |
| wasm | `refused:E_ALLOC_IN_NO_ALLOC` | `conformance/cases/feature/refusal_no_alloc_heap.slime` |

### `feature.refusal_gpu_divergent_barrier` — Refuse divergent GPU barrier

Barrier inside a branch is refused.

Spec: `03#3`, `03#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E_GPU_DIVERGENT_BARRIER` | `conformance/cases/feature/refusal_gpu_divergent_barrier.slime` |
| jit | `refused:E_GPU_DIVERGENT_BARRIER` | `conformance/cases/feature/refusal_gpu_divergent_barrier.slime` |
| native | `refused:E_GPU_DIVERGENT_BARRIER` | `conformance/cases/feature/refusal_gpu_divergent_barrier.slime` |
| wasm | `refused:E_GPU_DIVERGENT_BARRIER` | `conformance/cases/feature/refusal_gpu_divergent_barrier.slime` |

### `feature.refusal_gpu_binding_alias` — Refuse aliased GPU bindings

Passing one buffer as read and read_write is refused.

Spec: `03#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E_GPU_BINDING_ALIAS` | `conformance/cases/feature/refusal_gpu_binding_alias.slime` |
| jit | `refused:E_GPU_BINDING_ALIAS` | `conformance/cases/feature/refusal_gpu_binding_alias.slime` |
| native | `refused:E_GPU_BINDING_ALIAS` | `conformance/cases/feature/refusal_gpu_binding_alias.slime` |
| wasm | `refused:E_GPU_BINDING_ALIAS` | `conformance/cases/feature/refusal_gpu_binding_alias.slime` |

### `feature.refusal_unknown_net_op` — Refuse unknown capability operation

Net.dns_resolve is refused with E0310.

Spec: `04#rooted-files-in-0-0-8`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0310` | `conformance/cases/feature/refusal_unknown_net_op.slime` |
| jit | `refused:E0310` | `conformance/cases/feature/refusal_unknown_net_op.slime` |
| native | `refused:E0310` | `conformance/cases/feature/refusal_unknown_net_op.slime` |
| wasm | `refused:E0310` | `conformance/cases/feature/refusal_unknown_net_op.slime` |

### `feature.refusal_private_effect` — Refuse public function with undeclared effect

Private effect escaping a public boundary is refused.

Spec: `04#fixed-frame-deltas-in-callbacks`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0315` | `conformance/cases/feature/refusal_private_effect.slime` |
| jit | `refused:E0315` | `conformance/cases/feature/refusal_private_effect.slime` |
| native | `refused:E0315` | `conformance/cases/feature/refusal_private_effect.slime` |
| wasm | `refused:E0315` | `conformance/cases/feature/refusal_private_effect.slime` |

### `feature.refusal_clock_precision` — Refuse wrong fixed-clock type

Clock.Fixed(dt: f64) mismatch is refused.

Spec: `04#fixed-frame-deltas-in-callbacks`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0301` | `conformance/cases/feature/refusal_clock_precision.slime` |
| jit | `refused:E0301` | `conformance/cases/feature/refusal_clock_precision.slime` |
| native | `refused:E0301` | `conformance/cases/feature/refusal_clock_precision.slime` |
| wasm | `refused:E0301` | `conformance/cases/feature/refusal_clock_precision.slime` |

### `feature.refusal_str_in_task` — Refuse borrowed str escaping to a task

A `str` from parameter cannot return through a spawned task.

Spec: `02#2.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0409` | `conformance/cases/feature/refusal_str_in_task.slime` |
| jit | `refused:E0409` | `conformance/cases/feature/refusal_str_in_task.slime` |
| native | `refused:E0409` | `conformance/cases/feature/refusal_str_in_task.slime` |
| wasm | `refused:E0409` | `conformance/cases/feature/refusal_str_in_task.slime` |

### `feature.refusal_literal_width` — Refuse too-narrow integer literal

Literal exceeding u8 after inference is refused.

Spec: `01#3.3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0319` | `conformance/cases/feature/refusal_literal_width.slime` |
| jit | `refused:E0319` | `conformance/cases/feature/refusal_literal_width.slime` |
| native | `refused:E0319` | `conformance/cases/feature/refusal_literal_width.slime` |
| wasm | `refused:E0319` | `conformance/cases/feature/refusal_literal_width.slime` |

### `feature.zst_layout` — Zero-sized types ((), empty struct, [ZST; N], Vec<ZST>)

Empty structs, unit, fixed arrays of ZSTs, and Vec<ZST> compile and preserve length across all backends.

Spec: `02#7`, `02#7.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/zst_layout.slime` |
| jit | `works` | `conformance/cases/feature/zst_layout.slime` |
| native | `works` | `conformance/cases/feature/zst_layout.slime` |
| wasm | `works` | `conformance/cases/feature/zst_layout.slime` |

### `feature.portable_tools_subset` — Portable zero-capability tools subset (std.path, std.compress)

Pure std.path normalization and std.compress CRC-32 execute identically with zero host capabilities.

Spec: `06#3`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/portable_tools_subset.slime` |
| jit | `works` | `conformance/cases/feature/portable_tools_subset.slime` |
| native | `works` | `conformance/cases/feature/portable_tools_subset.slime` |
| wasm | `works` | `conformance/cases/feature/portable_tools_subset.slime` |

### `feature.stream_freestanding` — Freestanding @no_alloc byte streams (std.stream)

SliceReader and SliceWriter operate under @no_alloc with zero-copy borrowed reads.

Spec: `07#1`, `07#1.1`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/stream_freestanding.slime` |
| jit | `works` | `conformance/cases/feature/stream_freestanding.slime` |
| native | `works` | `conformance/cases/feature/stream_freestanding.slime` |
| wasm | `works` | `conformance/cases/feature/stream_freestanding.slime` |

### `feature.io_stream_caps` — Capability-gated I/O streams (std.io_stream)

FileWriter and FileReader perform capability-gated Fs streaming I/O (TRAP_14 on standalone Wasm).

Spec: `07#1.2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/io_stream_caps.slime` |
| jit | `works` | `conformance/cases/feature/io_stream_caps.slime` |
| native | `works` | `conformance/cases/feature/io_stream_caps.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/feature/io_stream_caps.slime` |

### `feature.utf8_segmentation` — Bytes, Unicode scalar values, and grapheme clusters (std.utf8)

text_metrics_slice distinguishes UTF-8 byte length, scalar count, and extended grapheme clusters.

Spec: `07#2`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/utf8_segmentation.slime` |
| jit | `works` | `conformance/cases/feature/utf8_segmentation.slime` |
| native | `works` | `conformance/cases/feature/utf8_segmentation.slime` |
| wasm | `works` | `conformance/cases/feature/utf8_segmentation.slime` |

### `feature.codec_limits_and_borrowing` — Zero-copy borrowing and bounded codec validation (std.stream, std.json)

SliceReader.read_borrowed borrows without copying and fast_validate_json rejects excessive depth and malformed syntax.

Spec: `07#3`, `07#4`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/codec_limits_and_borrowing.slime` |
| jit | `works` | `conformance/cases/feature/codec_limits_and_borrowing.slime` |
| native | `works` | `conformance/cases/feature/codec_limits_and_borrowing.slime` |
| wasm | `works` | `conformance/cases/feature/codec_limits_and_borrowing.slime` |

### `feature.streaming_codecs_example` — Streaming and codecs quick example (std.utf8, std.stream, std.json)

Executes the combined UTF-8 metrics, SliceReader borrow, and JSON validator example from spec 07 section 5.

Spec: `07#5`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/feature/streaming_codecs_example.slime` |
| jit | `works` | `conformance/cases/feature/streaming_codecs_example.slime` |
| native | `works` | `conformance/cases/feature/streaming_codecs_example.slime` |
| wasm | `works` | `conformance/cases/feature/streaming_codecs_example.slime` |

## Library operations

Each row is one operation from `contracts/v007_ops.toml` (capability or handle operation, or built-in method/free function).

### `library.op.1` — Clock.delta_secs() -> f32

Clock capability operation, contract id 1.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[1]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/001_clock_delta_secs.slime` |
| jit | `works` | `conformance/cases/op/001_clock_delta_secs.slime` |
| native | `works` | `conformance/cases/op/001_clock_delta_secs.slime` |
| wasm | `works` | `conformance/cases/op/001_clock_delta_secs.slime` |

### `library.op.2` — Clock.now_ns() -> u64

Clock capability operation, contract id 2.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[2]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/002_clock_now_ns.slime` |
| jit | `works` | `conformance/cases/op/002_clock_now_ns.slime` |
| native | `works` | `conformance/cases/op/002_clock_now_ns.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/002_clock_now_ns.slime` |

### `library.op.3` — Clock.unix_ms() -> u64

Clock capability operation, contract id 3.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[3]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/003_clock_unix_ms.slime` |
| jit | `works` | `conformance/cases/op/003_clock_unix_ms.slime` |
| native | `works` | `conformance/cases/op/003_clock_unix_ms.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/003_clock_unix_ms.slime` |

### `library.op.4` — Clock.sleep_until_ns(deadline_ns: u64) -> u64

Clock capability operation, contract id 4.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[4]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/004_clock_sleep_until_ns.slime` |
| jit | `works` | `conformance/cases/op/004_clock_sleep_until_ns.slime` |
| native | `works` | `conformance/cases/op/004_clock_sleep_until_ns.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/004_clock_sleep_until_ns.slime` |

### `library.op.5` — Clock.poll_ready_timers() -> u64

Clock capability operation, contract id 5.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[5]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/005_clock_poll_ready_timers.slime` |
| jit | `works` | `conformance/cases/op/005_clock_poll_ready_timers.slime` |
| native | `works` | `conformance/cases/op/005_clock_poll_ready_timers.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/005_clock_poll_ready_timers.slime` |

### `library.op.6` — Clock.deadline_after_ns(duration_ns: u64) -> u64

Clock capability operation, contract id 6.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[6]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/006_clock_deadline_after_ns.slime` |
| jit | `works` | `conformance/cases/op/006_clock_deadline_after_ns.slime` |
| native | `works` | `conformance/cases/op/006_clock_deadline_after_ns.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/006_clock_deadline_after_ns.slime` |

### `library.op.7` — Clock.is_expired(deadline_ns: u64) -> bool

Clock capability operation, contract id 7.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[7]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/007_clock_is_expired.slime` |
| jit | `works` | `conformance/cases/op/007_clock_is_expired.slime` |
| native | `works` | `conformance/cases/op/007_clock_is_expired.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/007_clock_is_expired.slime` |

### `library.op.101` — Fs.open(path: str, mode: u32) -> Result<File, IoError>

Fs capability operation, contract id 101.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[101]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/101_fs_open.slime` |
| jit | `works` | `conformance/cases/op/101_fs_open.slime` |
| native | `works` | `conformance/cases/op/101_fs_open.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/101_fs_open.slime` |

### `library.op.102` — File.read(self, mut buf: [u8]) -> Result<usize, IoError>

Fs capability operation, contract id 102.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[102]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/102_file_read.slime` |
| jit | `works` | `conformance/cases/op/102_file_read.slime` |
| native | `works` | `conformance/cases/op/102_file_read.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/102_file_read.slime` |

### `library.op.103` — File.write(mut self, buf: [u8]) -> Result<usize, IoError>

Fs capability operation, contract id 103.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[103]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/103_file_write.slime` |
| jit | `works` | `conformance/cases/op/103_file_write.slime` |
| native | `works` | `conformance/cases/op/103_file_write.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/103_file_write.slime` |

### `library.op.104` — Fs.stat(path: str) -> Result<FsMeta, IoError>

Fs capability operation, contract id 104.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[104]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/104_fs_stat.slime` |
| jit | `works` | `conformance/cases/op/104_fs_stat.slime` |
| native | `works` | `conformance/cases/op/104_fs_stat.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/104_fs_stat.slime` |

### `library.op.105` — File.sync(mut self) -> Result<(), IoError>

Fs capability operation, contract id 105.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[105]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/105_file_sync.slime` |
| jit | `works` | `conformance/cases/op/105_file_sync.slime` |
| native | `works` | `conformance/cases/op/105_file_sync.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/105_file_sync.slime` |

### `library.op.106` — Fs.rename(from: str, to: str) -> Result<(), IoError>

Fs capability operation, contract id 106.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[106]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/106_fs_rename.slime` |
| jit | `works` | `conformance/cases/op/106_fs_rename.slime` |
| native | `works` | `conformance/cases/op/106_fs_rename.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/106_fs_rename.slime` |

### `library.op.107` — File.close(take self) -> Result<(), IoError>

Fs capability operation, contract id 107.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[107]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/107_file_close.slime` |
| jit | `works` | `conformance/cases/op/107_file_close.slime` |
| native | `works` | `conformance/cases/op/107_file_close.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/107_file_close.slime` |

### `library.op.108` — Fs.sync_dir(path: str) -> Result<(), IoError>

Fs capability operation, contract id 108.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[108]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/108_fs_sync_dir.slime` |
| jit | `works` | `conformance/cases/op/108_fs_sync_dir.slime` |
| native | `works` | `conformance/cases/op/108_fs_sync_dir.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/108_fs_sync_dir.slime` |

### `library.op.109` — Fs.remove(path: str) -> Result<(), IoError>

Fs capability operation, contract id 109.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[109]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/109_fs_remove.slime` |
| jit | `works` | `conformance/cases/op/109_fs_remove.slime` |
| native | `works` | `conformance/cases/op/109_fs_remove.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/109_fs_remove.slime` |

### `library.op.110` — Fs.mkdir_all(path: str) -> Result<(), IoError>

Fs capability operation, contract id 110.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[110]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/110_fs_mkdir_all.slime` |
| jit | `works` | `conformance/cases/op/110_fs_mkdir_all.slime` |
| native | `works` | `conformance/cases/op/110_fs_mkdir_all.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/110_fs_mkdir_all.slime` |

### `library.op.111` — Fs.read_dir(path: str) -> Result<Vec<String>, IoError>

Fs capability operation, contract id 111.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[111]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/111_fs_read_dir.slime` |
| jit | `works` | `conformance/cases/op/111_fs_read_dir.slime` |
| native | `works` | `conformance/cases/op/111_fs_read_dir.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/111_fs_read_dir.slime` |

### `library.op.112` — Fs.read_bytes(path: str) -> Result<Vec<u8>, IoError>

Fs capability operation, contract id 112.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[112]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/112_fs_read_bytes.slime` |
| jit | `works` | `conformance/cases/op/112_fs_read_bytes.slime` |
| native | `works` | `conformance/cases/op/112_fs_read_bytes.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/112_fs_read_bytes.slime` |

### `library.op.113` — Fs.write_atomic(path: str, data: [u8]) -> Result<(), IoError>

Fs capability operation, contract id 113.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[113]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/113_fs_write_atomic.slime` |
| jit | `works` | `conformance/cases/op/113_fs_write_atomic.slime` |
| native | `works` | `conformance/cases/op/113_fs_write_atomic.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/113_fs_write_atomic.slime` |

### `library.op.114` — Fs.exists(path: str) -> Result<bool, IoError>

Fs capability operation, contract id 114.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[114]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/114_fs_exists.slime` |
| jit | `works` | `conformance/cases/op/114_fs_exists.slime` |
| native | `works` | `conformance/cases/op/114_fs_exists.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/114_fs_exists.slime` |

### `library.op.115` — Fs.mkdir_p(path: str) -> Result<(), IoError>

Fs capability operation, contract id 115.

Spec: `04#1`, `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#ops[115]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/115_fs_mkdir_p.slime` |
| jit | `works` | `conformance/cases/op/115_fs_mkdir_p.slime` |
| native | `works` | `conformance/cases/op/115_fs_mkdir_p.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/115_fs_mkdir_p.slime` |

### `library.op.201` — Net.tcp_listen(addr: SockAddr) -> Result<TcpListener, IoError>

Net capability operation, contract id 201.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[201]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/201_net_tcp_listen.slime` |
| jit | `works` | `conformance/cases/op/201_net_tcp_listen.slime` |
| native | `works` | `conformance/cases/op/201_net_tcp_listen.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/201_net_tcp_listen.slime` |

### `library.op.202` — TcpListener.local_addr(self) -> Result<SockAddr, IoError>

Net capability operation, contract id 202.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[202]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/202_tcp_listener_local_addr.slime` |
| jit | `works` | `conformance/cases/op/202_tcp_listener_local_addr.slime` |
| native | `works` | `conformance/cases/op/202_tcp_listener_local_addr.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/202_tcp_listener_local_addr.slime` |

### `library.op.203` — TcpListener.accept(self, deadline_ns: u64) -> Result<(TcpStream, SockAddr), IoError>

Net capability operation, contract id 203.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[203]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/203_tcp_listener_accept.slime` |
| jit | `works` | `conformance/cases/op/203_tcp_listener_accept.slime` |
| native | `works` | `conformance/cases/op/203_tcp_listener_accept.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/203_tcp_listener_accept.slime` |

### `library.op.204` — Net.tcp_connect(addr: SockAddr, deadline_ns: u64) -> Result<TcpStream, IoError>

Net capability operation, contract id 204.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[204]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/204_net_tcp_connect.slime` |
| jit | `works` | `conformance/cases/op/204_net_tcp_connect.slime` |
| native | `works` | `conformance/cases/op/204_net_tcp_connect.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/204_net_tcp_connect.slime` |

### `library.op.205` — TcpStream.read(mut self, mut buf: [u8], deadline_ns: u64) -> Result<usize, IoError>

Net capability operation, contract id 205.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[205]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/205_tcp_stream_read.slime` |
| jit | `works` | `conformance/cases/op/205_tcp_stream_read.slime` |
| native | `works` | `conformance/cases/op/205_tcp_stream_read.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/205_tcp_stream_read.slime` |

### `library.op.206` — TcpStream.write(mut self, buf: [u8], deadline_ns: u64) -> Result<usize, IoError>

Net capability operation, contract id 206.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[206]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/206_tcp_stream_write.slime` |
| jit | `works` | `conformance/cases/op/206_tcp_stream_write.slime` |
| native | `works` | `conformance/cases/op/206_tcp_stream_write.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/206_tcp_stream_write.slime` |

### `library.op.207` — TcpStream.poll_ready(self, interest: u32, deadline_ns: u64) -> Result<u32, IoError>

Net capability operation, contract id 207.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[207]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/207_tcp_stream_poll_ready.slime` |
| jit | `works` | `conformance/cases/op/207_tcp_stream_poll_ready.slime` |
| native | `works` | `conformance/cases/op/207_tcp_stream_poll_ready.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/207_tcp_stream_poll_ready.slime` |

### `library.op.208` — TcpStream.shutdown_write(mut self) -> Result<(), IoError>

Net capability operation, contract id 208.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[208]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/208_tcp_stream_shutdown_write.slime` |
| jit | `works` | `conformance/cases/op/208_tcp_stream_shutdown_write.slime` |
| native | `works` | `conformance/cases/op/208_tcp_stream_shutdown_write.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/208_tcp_stream_shutdown_write.slime` |

### `library.op.209` — TcpStream.close(take self) -> Result<(), IoError>

Net capability operation, contract id 209.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[209]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/209_tcp_stream_close.slime` |
| jit | `works` | `conformance/cases/op/209_tcp_stream_close.slime` |
| native | `works` | `conformance/cases/op/209_tcp_stream_close.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/209_tcp_stream_close.slime` |

### `library.op.210` — TcpListener.close(take self) -> Result<(), IoError>

Net capability operation, contract id 210.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[210]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/210_tcp_listener_close.slime` |
| jit | `works` | `conformance/cases/op/210_tcp_listener_close.slime` |
| native | `works` | `conformance/cases/op/210_tcp_listener_close.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/210_tcp_listener_close.slime` |

### `library.op.301` — Db.open(path: str, busy_deadline_ns: u64) -> Result<DbConn, DbError>

Db capability operation, contract id 301.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[301]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/301_db_open.slime` |
| jit | `works` | `conformance/cases/op/301_db_open.slime` |
| native | `works` | `conformance/cases/op/301_db_open.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/301_db_open.slime` |

### `library.op.302` — DbConn.close(take self) -> Result<(), DbError>

Db capability operation, contract id 302.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[302]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/302_db_conn_close.slime` |
| jit | `works` | `conformance/cases/op/302_db_conn_close.slime` |
| native | `works` | `conformance/cases/op/302_db_conn_close.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/302_db_conn_close.slime` |

### `library.op.303` — DbConn.prepare(self, sql: str) -> Result<DbStmt, DbError>

Db capability operation, contract id 303.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[303]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/303_db_conn_prepare.slime` |
| jit | `works` | `conformance/cases/op/303_db_conn_prepare.slime` |
| native | `works` | `conformance/cases/op/303_db_conn_prepare.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/303_db_conn_prepare.slime` |

### `library.op.304` — DbStmt.bind_i64(mut self, idx: i32, val: i64) -> Result<(), DbError>

Db capability operation, contract id 304.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[304]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/304_db_stmt_bind_i64.slime` |
| jit | `works` | `conformance/cases/op/304_db_stmt_bind_i64.slime` |
| native | `works` | `conformance/cases/op/304_db_stmt_bind_i64.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/304_db_stmt_bind_i64.slime` |

### `library.op.305` — DbStmt.bind_f64(mut self, idx: i32, val: f64) -> Result<(), DbError>

Db capability operation, contract id 305.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[305]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/305_db_stmt_bind_f64.slime` |
| jit | `works` | `conformance/cases/op/305_db_stmt_bind_f64.slime` |
| native | `works` | `conformance/cases/op/305_db_stmt_bind_f64.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/305_db_stmt_bind_f64.slime` |

### `library.op.306` — DbStmt.bind_text(mut self, idx: i32, text: str) -> Result<(), DbError>

Db capability operation, contract id 306.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[306]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/306_db_stmt_bind_text.slime` |
| jit | `works` | `conformance/cases/op/306_db_stmt_bind_text.slime` |
| native | `works` | `conformance/cases/op/306_db_stmt_bind_text.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/306_db_stmt_bind_text.slime` |

### `library.op.307` — DbStmt.bind_blob(mut self, idx: i32, data: [u8]) -> Result<(), DbError>

Db capability operation, contract id 307.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[307]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/307_db_stmt_bind_blob.slime` |
| jit | `works` | `conformance/cases/op/307_db_stmt_bind_blob.slime` |
| native | `works` | `conformance/cases/op/307_db_stmt_bind_blob.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/307_db_stmt_bind_blob.slime` |

### `library.op.308` — DbStmt.bind_null(mut self, idx: i32) -> Result<(), DbError>

Db capability operation, contract id 308.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[308]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/308_db_stmt_bind_null.slime` |
| jit | `works` | `conformance/cases/op/308_db_stmt_bind_null.slime` |
| native | `works` | `conformance/cases/op/308_db_stmt_bind_null.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/308_db_stmt_bind_null.slime` |

### `library.op.309` — DbStmt.query(mut self, deadline_ns: u64) -> Result<DbRows, DbError>

Db capability operation, contract id 309.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[309]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/309_db_stmt_query.slime` |
| jit | `works` | `conformance/cases/op/309_db_stmt_query.slime` |
| native | `works` | `conformance/cases/op/309_db_stmt_query.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/309_db_stmt_query.slime` |

### `library.op.310` — DbStmt.exec(mut self, deadline_ns: u64) -> Result<u64, DbError>

Db capability operation, contract id 310.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[310]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/310_db_stmt_exec.slime` |
| jit | `works` | `conformance/cases/op/310_db_stmt_exec.slime` |
| native | `works` | `conformance/cases/op/310_db_stmt_exec.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/310_db_stmt_exec.slime` |

### `library.op.311` — DbStmt.finalize(take self) -> Result<(), DbError>

Db capability operation, contract id 311.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[311]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/311_db_stmt_finalize.slime` |
| jit | `works` | `conformance/cases/op/311_db_stmt_finalize.slime` |
| native | `works` | `conformance/cases/op/311_db_stmt_finalize.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/311_db_stmt_finalize.slime` |

### `library.op.317` — DbConn.begin_tx(mut self, deadline_ns: u64) -> Result<DbTx, DbError>

Db capability operation, contract id 317.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[317]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/317_db_conn_begin_tx.slime` |
| jit | `works` | `conformance/cases/op/317_db_conn_begin_tx.slime` |
| native | `works` | `conformance/cases/op/317_db_conn_begin_tx.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/317_db_conn_begin_tx.slime` |

### `library.op.318` — DbTx.commit(take self) -> Result<(), DbError>

Db capability operation, contract id 318.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[318]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/318_db_tx_commit.slime` |
| jit | `works` | `conformance/cases/op/318_db_tx_commit.slime` |
| native | `works` | `conformance/cases/op/318_db_tx_commit.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/318_db_tx_commit.slime` |

### `library.op.319` — DbTx.rollback(take self) -> Result<(), DbError>

Db capability operation, contract id 319.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[319]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/319_db_tx_rollback.slime` |
| jit | `works` | `conformance/cases/op/319_db_tx_rollback.slime` |
| native | `works` | `conformance/cases/op/319_db_tx_rollback.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/319_db_tx_rollback.slime` |

### `library.op.322` — DbConn.set_busy_deadline(mut self, deadline_ns: u64) -> Result<(), DbError>

Db capability operation, contract id 322.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[322]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/322_db_conn_set_busy_deadline.slime` |
| jit | `works` | `conformance/cases/op/322_db_conn_set_busy_deadline.slime` |
| native | `works` | `conformance/cases/op/322_db_conn_set_busy_deadline.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/322_db_conn_set_busy_deadline.slime` |

### `library.op.323` — DbConn.schema_version(self) -> Result<u64, DbError>

Db capability operation, contract id 323.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[323]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/323_db_conn_schema_version.slime` |
| jit | `works` | `conformance/cases/op/323_db_conn_schema_version.slime` |
| native | `works` | `conformance/cases/op/323_db_conn_schema_version.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/323_db_conn_schema_version.slime` |

### `library.op.324` — DbRows.col_count(self) -> u32

Db capability operation, contract id 324.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[324]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/324_db_rows_col_count.slime` |
| jit | `works` | `conformance/cases/op/324_db_rows_col_count.slime` |
| native | `works` | `conformance/cases/op/324_db_rows_col_count.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/324_db_rows_col_count.slime` |

### `library.op.325` — DbRows.row_count(self) -> u32

Db capability operation, contract id 325.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[325]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/325_db_rows_row_count.slime` |
| jit | `works` | `conformance/cases/op/325_db_rows_row_count.slime` |
| native | `works` | `conformance/cases/op/325_db_rows_row_count.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/325_db_rows_row_count.slime` |

### `library.op.326` — DbRows.col_name(self, col: u32) -> Result<String, DbError>

Db capability operation, contract id 326.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[326]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/326_db_rows_col_name.slime` |
| jit | `works` | `conformance/cases/op/326_db_rows_col_name.slime` |
| native | `works` | `conformance/cases/op/326_db_rows_col_name.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/326_db_rows_col_name.slime` |

### `library.op.327` — DbRows.cell_type(self, row: u32, col: u32) -> Result<u32, DbError>

Db capability operation, contract id 327.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[327]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/327_db_rows_cell_type.slime` |
| jit | `works` | `conformance/cases/op/327_db_rows_cell_type.slime` |
| native | `works` | `conformance/cases/op/327_db_rows_cell_type.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/327_db_rows_cell_type.slime` |

### `library.op.328` — DbRows.cell_i64(self, row: u32, col: u32) -> Result<i64, DbError>

Db capability operation, contract id 328.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[328]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/328_db_rows_cell_i64.slime` |
| jit | `works` | `conformance/cases/op/328_db_rows_cell_i64.slime` |
| native | `works` | `conformance/cases/op/328_db_rows_cell_i64.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/328_db_rows_cell_i64.slime` |

### `library.op.329` — DbRows.cell_f64(self, row: u32, col: u32) -> Result<f64, DbError>

Db capability operation, contract id 329.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[329]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/329_db_rows_cell_f64.slime` |
| jit | `works` | `conformance/cases/op/329_db_rows_cell_f64.slime` |
| native | `works` | `conformance/cases/op/329_db_rows_cell_f64.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/329_db_rows_cell_f64.slime` |

### `library.op.330` — DbRows.cell_bytes(self, row: u32, col: u32) -> Result<Vec<u8>, DbError>

Db capability operation, contract id 330.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[330]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/330_db_rows_cell_bytes.slime` |
| jit | `works` | `conformance/cases/op/330_db_rows_cell_bytes.slime` |
| native | `works` | `conformance/cases/op/330_db_rows_cell_bytes.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/330_db_rows_cell_bytes.slime` |

### `library.op.331` — DbRows.free(take self) -> Result<(), DbError>

Db capability operation, contract id 331.

Spec: `04#1`, `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#ops[331]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/331_db_rows_free.slime` |
| jit | `works` | `conformance/cases/op/331_db_rows_free.slime` |
| native | `works` | `conformance/cases/op/331_db_rows_free.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/331_db_rows_free.slime` |

### `library.op.401` — Chan.bounded<T: Send>(capacity: usize) -> Chan<T>

Chan capability operation, contract id 401.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[401]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/401_chan_bounded.slime` |
| jit | `works` | `conformance/cases/op/401_chan_bounded.slime` |
| native | `works` | `conformance/cases/op/401_chan_bounded.slime` |
| wasm | `works` | `conformance/cases/op/401_chan_bounded.slime` |

### `library.op.402` — Chan<T>.send(self, take value: T) -> bool

Chan capability operation, contract id 402.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[402]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/402_chan_send.slime` |
| jit | `works` | `conformance/cases/op/402_chan_send.slime` |
| native | `works` | `conformance/cases/op/402_chan_send.slime` |
| wasm | `works` | `conformance/cases/op/402_chan_send.slime` |

### `library.op.403` — Chan<T>.recv(self) -> Option<T>

Chan capability operation, contract id 403.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[403]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/403_chan_recv.slime` |
| jit | `works` | `conformance/cases/op/403_chan_recv.slime` |
| native | `works` | `conformance/cases/op/403_chan_recv.slime` |
| wasm | `works` | `conformance/cases/op/403_chan_recv.slime` |

### `library.op.404` — Chan<T>.try_recv(self) -> i32

Chan capability operation, contract id 404.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[404]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/404_chan_try_recv.slime` |
| jit | `works` | `conformance/cases/op/404_chan_try_recv.slime` |
| native | `works` | `conformance/cases/op/404_chan_try_recv.slime` |
| wasm | `works` | `conformance/cases/op/404_chan_try_recv.slime` |

### `library.op.405` — Chan<T>.close(self)

Chan capability operation, contract id 405.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[405]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/405_chan_close.slime` |
| jit | `works` | `conformance/cases/op/405_chan_close.slime` |
| native | `works` | `conformance/cases/op/405_chan_close.slime` |
| wasm | `works` | `conformance/cases/op/405_chan_close.slime` |

### `library.op.406` — Chan<T>.recv_state(self) -> RecvState<T>

Chan capability operation, contract id 406.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[406]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/406_chan_recv_state.slime` |
| jit | `works` | `conformance/cases/op/406_chan_recv_state.slime` |
| native | `works` | `conformance/cases/op/406_chan_recv_state.slime` |
| wasm | `works` | `conformance/cases/op/406_chan_recv_state.slime` |

### `library.op.407` — Chan<T>.try_send_owned(self, take value: T) -> SendOwnedResult<T>

Chan capability operation, contract id 407.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[407]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/407_chan_try_send_owned.slime` |
| jit | `works` | `conformance/cases/op/407_chan_try_send_owned.slime` |
| native | `works` | `conformance/cases/op/407_chan_try_send_owned.slime` |
| wasm | `works` | `conformance/cases/op/407_chan_try_send_owned.slime` |

### `library.op.408` — Chan<T>.recv_wait(self, deadline_ns: u64) -> RecvWaitResult<T>

Chan capability operation, contract id 408.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[408]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/408_chan_recv_wait.slime` |
| jit | `works` | `conformance/cases/op/408_chan_recv_wait.slime` |
| native | `works` | `conformance/cases/op/408_chan_recv_wait.slime` |
| wasm | `works` | `conformance/cases/op/408_chan_recv_wait.slime` |

### `library.op.409` — Chan<T>.send_wait(self, take value: T, deadline_ns: u64) -> SendWaitResult<T>

Chan capability operation, contract id 409.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[409]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/409_chan_send_wait.slime` |
| jit | `works` | `conformance/cases/op/409_chan_send_wait.slime` |
| native | `works` | `conformance/cases/op/409_chan_send_wait.slime` |
| wasm | `works` | `conformance/cases/op/409_chan_send_wait.slime` |

### `library.op.410` — Chan.rendezvous<T: Send>() -> Chan<T>

Chan capability operation, contract id 410.

Spec: `02#2.4`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[410]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/410_chan_rendezvous.slime` |
| jit | `works` | `conformance/cases/op/410_chan_rendezvous.slime` |
| native | `works` | `conformance/cases/op/410_chan_rendezvous.slime` |
| wasm | `works` | `conformance/cases/op/410_chan_rendezvous.slime` |

### `library.op.501` — tasks { spawn { ... } }

Task capability operation, contract id 501.

Spec: `02#2.1`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[501]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/501_task_spawn.slime` |
| jit | `works` | `conformance/cases/op/501_task_spawn.slime` |
| native | `works` | `conformance/cases/op/501_task_spawn.slime` |
| wasm | `works` | `conformance/cases/op/501_task_spawn.slime` |

### `library.op.502` — tasks { ... }

Task capability operation, contract id 502.

Spec: `02#2.1`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[502]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/502_task_join_all.slime` |
| jit | `works` | `conformance/cases/op/502_task_join_all.slime` |
| native | `works` | `conformance/cases/op/502_task_join_all.slime` |
| wasm | `works` | `conformance/cases/op/502_task_join_all.slime` |

### `library.op.503` — internal cancel_all

Task capability operation, contract id 503.

Spec: `02#2.1`, `04#1`.
Contract: `contracts/v007_ops.toml#ops[503]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/503_task_cancel_all.slime` |
| jit | `works` | `conformance/cases/op/503_task_cancel_all.slime` |
| native | `works` | `conformance/cases/op/503_task_cancel_all.slime` |
| wasm | `works` | `conformance/cases/op/503_task_cancel_all.slime` |

### `library.op.601` — Stdio.read_bytes(limit: usize) -> Result<Vec<u8>, IoError>

Stdio capability operation, contract id 601.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[601]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/601_stdio_read_bytes.slime` |
| jit | `works` | `conformance/cases/op/601_stdio_read_bytes.slime` |
| native | `works` | `conformance/cases/op/601_stdio_read_bytes.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/601_stdio_read_bytes.slime` |

### `library.op.602` — Stdio.write_bytes(bytes: [u8]) -> Result<(), IoError>

Stdio capability operation, contract id 602.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[602]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/602_stdio_write_bytes.slime` |
| jit | `works` | `conformance/cases/op/602_stdio_write_bytes.slime` |
| native | `works` | `conformance/cases/op/602_stdio_write_bytes.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/602_stdio_write_bytes.slime` |

### `library.op.603` — Stdio.flush() -> Result<(), IoError>

Stdio capability operation, contract id 603.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[603]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/603_stdio_flush.slime` |
| jit | `works` | `conformance/cases/op/603_stdio_flush.slime` |
| native | `works` | `conformance/cases/op/603_stdio_flush.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/603_stdio_flush.slime` |

### `library.op.701` — Desktop.open(title: str, width: u32, height: u32) -> Result<DesktopWindow, IoError>

Desktop capability operation, contract id 701.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[701]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/701_desktop_open.slime` |
| jit | `works` | `conformance/cases/op/701_desktop_open.slime` |
| native | `works` | `conformance/cases/op/701_desktop_open.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/701_desktop_open.slime` |

### `library.op.702` — Window.close(take self) -> Result<(), DesktopError>

Desktop capability operation, contract id 702.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[702]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/702_desktop_window_close.slime` |
| jit | `works` | `conformance/cases/op/702_desktop_window_close.slime` |
| native | `works` | `conformance/cases/op/702_desktop_window_close.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/702_desktop_window_close.slime` |

### `library.op.703` — Window.next_event(mut self, timeout_ms: i32) -> Result<DesktopEvent, DesktopError>

Desktop capability operation, contract id 703.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[703]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/703_desktop_window_next_event.slime` |
| jit | `works` | `conformance/cases/op/703_desktop_window_next_event.slime` |
| native | `works` | `conformance/cases/op/703_desktop_window_next_event.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/703_desktop_window_next_event.slime` |

### `library.op.704` — Window.begin_frame(mut self) -> Result<u64, DesktopError>

Desktop capability operation, contract id 704.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[704]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/704_desktop_window_begin_frame.slime` |
| jit | `works` | `conformance/cases/op/704_desktop_window_begin_frame.slime` |
| native | `works` | `conformance/cases/op/704_desktop_window_begin_frame.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/704_desktop_window_begin_frame.slime` |

### `library.op.705` — Window.end_frame(mut self) -> Result<(), DesktopError>

Desktop capability operation, contract id 705.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[705]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/705_desktop_window_end_frame.slime` |
| jit | `works` | `conformance/cases/op/705_desktop_window_end_frame.slime` |
| native | `works` | `conformance/cases/op/705_desktop_window_end_frame.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/705_desktop_window_end_frame.slime` |

### `library.op.706` — Window.clipboard_get(self) -> Result<String, DesktopError>

Desktop capability operation, contract id 706.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[706]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/706_desktop_window_clipboard_get.slime` |
| jit | `works` | `conformance/cases/op/706_desktop_window_clipboard_get.slime` |
| native | `works` | `conformance/cases/op/706_desktop_window_clipboard_get.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/706_desktop_window_clipboard_get.slime` |

### `library.op.707` — Window.clipboard_set(mut self, text: str) -> Result<(), DesktopError>

Desktop capability operation, contract id 707.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[707]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/707_desktop_window_clipboard_set.slime` |
| jit | `works` | `conformance/cases/op/707_desktop_window_clipboard_set.slime` |
| native | `works` | `conformance/cases/op/707_desktop_window_clipboard_set.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/707_desktop_window_clipboard_set.slime` |

### `library.op.708` — Window.open_file_dialog(mut self, default_name: str, filter: str) -> Result<PickedFile, DesktopError>

Desktop capability operation, contract id 708.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[708]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/708_desktop_window_open_file_dialog.slime` |
| jit | `works` | `conformance/cases/op/708_desktop_window_open_file_dialog.slime` |
| native | `refused:TRAP_6` | `conformance/cases/op/708_desktop_window_open_file_dialog.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/708_desktop_window_open_file_dialog.slime` |

### `library.op.709` — Window.save_file_dialog(mut self, default_name: str, filter: str) -> Result<PickedFile, DesktopError>

Desktop capability operation, contract id 709.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[709]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/709_desktop_window_save_file_dialog.slime` |
| jit | `works` | `conformance/cases/op/709_desktop_window_save_file_dialog.slime` |
| native | `refused:TRAP_6` | `conformance/cases/op/709_desktop_window_save_file_dialog.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/709_desktop_window_save_file_dialog.slime` |

### `library.op.710` — PickedFile.read(self, offset: u64, limit: usize) -> Result<Vec<u8>, IoError>

Desktop capability operation, contract id 710.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[710]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/710_picked_file_read.slime` |
| jit | `works` | `conformance/cases/op/710_picked_file_read.slime` |
| native | `refused:TRAP_6` | `conformance/cases/op/710_picked_file_read.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/710_picked_file_read.slime` |

### `library.op.711` — PickedFile.write(mut self, data: [u8]) -> Result<usize, IoError>

Desktop capability operation, contract id 711.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[711]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/711_picked_file_write.slime` |
| jit | `works` | `conformance/cases/op/711_picked_file_write.slime` |
| native | `refused:TRAP_6` | `conformance/cases/op/711_picked_file_write.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/711_picked_file_write.slime` |

### `library.op.712` — PickedFile.close(take self) -> Result<(), IoError>

Desktop capability operation, contract id 712.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[712]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/712_picked_file_close.slime` |
| jit | `works` | `conformance/cases/op/712_picked_file_close.slime` |
| native | `refused:TRAP_6` | `conformance/cases/op/712_picked_file_close.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/712_picked_file_close.slime` |

### `library.op.713` — Window.clear(mut self, color: u32) -> Result<(), DesktopError>

Desktop capability operation, contract id 713.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[713]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0310` | `conformance/cases/op/713_desktop_window_clear.slime` |
| jit | `refused:E0310` | `conformance/cases/op/713_desktop_window_clear.slime` |
| native | `refused:E0310` | `conformance/cases/op/713_desktop_window_clear.slime` |
| wasm | `refused:E0310` | `conformance/cases/op/713_desktop_window_clear.slime` |

### `library.op.714` — Window.fill_rect(mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) -> Result<(), DesktopError>

Desktop capability operation, contract id 714.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[714]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/714_desktop_window_fill_rect.slime` |
| jit | `works` | `conformance/cases/op/714_desktop_window_fill_rect.slime` |
| native | `works` | `conformance/cases/op/714_desktop_window_fill_rect.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/714_desktop_window_fill_rect.slime` |

### `library.op.715` — Window.stroke_rect(mut self, x: f32, y: f32, w: f32, h: f32, thickness: f32, radius: f32, color: u32) -> Result<(), DesktopError>

Desktop capability operation, contract id 715.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[715]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/715_desktop_window_stroke_rect.slime` |
| jit | `works` | `conformance/cases/op/715_desktop_window_stroke_rect.slime` |
| native | `works` | `conformance/cases/op/715_desktop_window_stroke_rect.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/715_desktop_window_stroke_rect.slime` |

### `library.op.716` — Window.draw_line(mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, color: u32) -> Result<(), DesktopError>

Desktop capability operation, contract id 716.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[716]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/716_desktop_window_draw_line.slime` |
| jit | `works` | `conformance/cases/op/716_desktop_window_draw_line.slime` |
| native | `works` | `conformance/cases/op/716_desktop_window_draw_line.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/716_desktop_window_draw_line.slime` |

### `library.op.717` — Window.draw_image(mut self, rgba: [u8], iw: u32, ih: u32, dx: f32, dy: f32, dw: f32, dh: f32) -> Result<(), DesktopError>

Desktop capability operation, contract id 717.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[717]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0310` | `conformance/cases/op/717_desktop_window_draw_image.slime` |
| jit | `refused:E0310` | `conformance/cases/op/717_desktop_window_draw_image.slime` |
| native | `refused:E0310` | `conformance/cases/op/717_desktop_window_draw_image.slime` |
| wasm | `refused:E0310` | `conformance/cases/op/717_desktop_window_draw_image.slime` |

### `library.op.718` — Window.push_clip(mut self, x: f32, y: f32, w: f32, h: f32) -> Result<(), DesktopError>

Desktop capability operation, contract id 718.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[718]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/718_desktop_window_push_clip.slime` |
| jit | `works` | `conformance/cases/op/718_desktop_window_push_clip.slime` |
| native | `works` | `conformance/cases/op/718_desktop_window_push_clip.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/718_desktop_window_push_clip.slime` |

### `library.op.719` — Window.pop_clip(mut self) -> Result<(), DesktopError>

Desktop capability operation, contract id 719.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[719]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/719_desktop_window_pop_clip.slime` |
| jit | `works` | `conformance/cases/op/719_desktop_window_pop_clip.slime` |
| native | `works` | `conformance/cases/op/719_desktop_window_pop_clip.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/719_desktop_window_pop_clip.slime` |

### `library.op.720` — Window.draw_text(mut self, text: str, x: f32, y: f32, font_px: f32, color: u32, flags: u32) -> Result<(), DesktopError>

Desktop capability operation, contract id 720.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[720]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/720_desktop_window_draw_text.slime` |
| jit | `works` | `conformance/cases/op/720_desktop_window_draw_text.slime` |
| native | `works` | `conformance/cases/op/720_desktop_window_draw_text.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/720_desktop_window_draw_text.slime` |

### `library.op.721` — Window.measure_text(self, text: str, font_px: f32, flags: u32) -> Result<(f32, f32), DesktopError>

Desktop capability operation, contract id 721.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[721]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0310` | `conformance/cases/op/721_desktop_window_measure_text.slime` |
| jit | `refused:E0310` | `conformance/cases/op/721_desktop_window_measure_text.slime` |
| native | `refused:E0310` | `conformance/cases/op/721_desktop_window_measure_text.slime` |
| wasm | `refused:E0310` | `conformance/cases/op/721_desktop_window_measure_text.slime` |

### `library.op.722` — Window.a11y_commit(mut self, nodes: [A11yNode], focus_id: u64) -> Result<(), DesktopError>

Desktop capability operation, contract id 722.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[722]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0310` | `conformance/cases/op/722_desktop_window_a11y_commit.slime` |
| jit | `refused:E0310` | `conformance/cases/op/722_desktop_window_a11y_commit.slime` |
| native | `refused:E0310` | `conformance/cases/op/722_desktop_window_a11y_commit.slime` |
| wasm | `refused:E0310` | `conformance/cases/op/722_desktop_window_a11y_commit.slime` |

### `library.op.723` — Window.menu_set(mut self, items: [MenuItem]) -> Result<(), DesktopError>

Desktop capability operation, contract id 723.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[723]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0310` | `conformance/cases/op/723_desktop_window_menu_set.slime` |
| jit | `refused:E0310` | `conformance/cases/op/723_desktop_window_menu_set.slime` |
| native | `refused:E0310` | `conformance/cases/op/723_desktop_window_menu_set.slime` |
| wasm | `refused:E0310` | `conformance/cases/op/723_desktop_window_menu_set.slime` |

### `library.op.724` — Window.text_input_start(mut self, x: f32, y: f32, w: f32, h: f32) -> Result<(), DesktopError>

Desktop capability operation, contract id 724.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[724]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/724_desktop_window_text_input_start.slime` |
| jit | `works` | `conformance/cases/op/724_desktop_window_text_input_start.slime` |
| native | `works` | `conformance/cases/op/724_desktop_window_text_input_start.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/724_desktop_window_text_input_start.slime` |

### `library.op.725` — Window.text_input_stop(mut self) -> Result<(), DesktopError>

Desktop capability operation, contract id 725.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#ops[725]`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/op/725_desktop_window_text_input_stop.slime` |
| jit | `works` | `conformance/cases/op/725_desktop_window_text_input_stop.slime` |
| native | `works` | `conformance/cases/op/725_desktop_window_text_input_stop.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/op/725_desktop_window_text_input_stop.slime` |

### `library.builtin.Option.is_some.method` — Option<T>.is_some(self) -> bool

Returns true when the option holds Some.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.is_some.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.is_some.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.is_some.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.is_some.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.is_some.method.slime` |

### `library.builtin.Option.is_none.method` — Option<T>.is_none(self) -> bool

Returns true when the option is None.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.is_none.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.is_none.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.is_none.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.is_none.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.is_none.method.slime` |

### `library.builtin.Option.unwrap.method` — Option<T>.unwrap(self) -> T

Returns the inner value or traps on None.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.unwrap.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.unwrap.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.unwrap.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.unwrap.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.unwrap.method.slime` |

### `library.builtin.Option.expect.method` — Option<T>.expect(self, message: str) -> T

Returns the inner value or traps with a message on None.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.expect.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.expect.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.expect.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.expect.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.expect.method.slime` |

### `library.builtin.Option.unwrap_or.method` — Option<T>.unwrap_or(self, default: T) -> T

Returns the inner value or default when None.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.unwrap_or.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.unwrap_or.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.unwrap_or.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.unwrap_or.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.unwrap_or.method.slime` |

### `library.builtin.Option.as_view.method` — Option<T>.as_view(self) -> Option<view T>

Borrows the inner value as Option<view T>.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.as_view.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.as_view.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.as_view.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.as_view.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.as_view.method.slime` |

### `library.builtin.Option.map.method` — Option<T>.map<U>(self, f: fn(T) -> U) -> Option<U>

Transforms the contained Some value with f.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.map.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.map.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.map.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.map.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.map.method.slime` |

### `library.builtin.Option.and_then.method` — Option<T>.and_then<U>(self, f: fn(T) -> Option<U>) -> Option<U>

Calls f on Some and flattens the returned Option.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.and_then.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.and_then.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.and_then.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.and_then.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.and_then.method.slime` |

### `library.builtin.Option.unwrap_or_else.method` — Option<T>.unwrap_or_else(self, f: fn() -> T) -> T

Returns the contained value or computes a fallback with f.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.unwrap_or_else.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.unwrap_or_else.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.unwrap_or_else.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.unwrap_or_else.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.unwrap_or_else.method.slime` |

### `library.builtin.Option.ok_or.method` — Option<T>.ok_or<E>(self, err: E) -> Result<T, E>

Converts Some(v) to Ok(v) and None to Err(err).

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.ok_or.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.ok_or.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.ok_or.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.ok_or.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.ok_or.method.slime` |

### `library.builtin.Option.ok_or_else.method` — Option<T>.ok_or_else<E>(self, f: fn() -> E) -> Result<T, E>

Converts Some(v) to Ok(v) and None to Err(f()).

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.ok_or_else.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.ok_or_else.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.ok_or_else.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.ok_or_else.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.ok_or_else.method.slime` |

### `library.builtin.Option.filter.method` — Option<T>.filter(self, pred: fn(T) -> bool) -> Option<T>

Returns None if pred returns false for the contained value.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.filter.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.filter.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.filter.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.filter.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.filter.method.slime` |

### `library.builtin.Option.or.method` — Option<T>.or(self, other: Option<T>) -> Option<T>

Returns self if Some, otherwise returns other.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.or.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.or.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.or.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.or.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.or.method.slime` |

### `library.builtin.Option.or_else.method` — Option<T>.or_else(self, f: fn() -> Option<T>) -> Option<T>

Returns self if Some, otherwise calls f.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.or_else.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.or_else.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.or_else.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.or_else.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.or_else.method.slime` |

### `library.builtin.Option.Some.ctor` — Some(value: T) -> Option<T>

Constructs a present Option value.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.Some.ctor`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.Some.ctor.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.Some.ctor.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.Some.ctor.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.Some.ctor.slime` |

### `library.builtin.Option.None.ctor` — None -> Option<T>

Constructs an absent Option value.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Option.None.ctor`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Option.None.ctor.slime` |
| jit | `works` | `conformance/cases/library/builtin__Option.None.ctor.slime` |
| native | `works` | `conformance/cases/library/builtin__Option.None.ctor.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Option.None.ctor.slime` |

### `library.builtin.Result.Ok.ctor` — Ok(value: T) -> Result<T, E>

Constructs a successful Result value.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.Ok.ctor`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.Ok.ctor.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.Ok.ctor.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.Ok.ctor.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.Ok.ctor.slime` |

### `library.builtin.Result.Err.ctor` — Err(error: E) -> Result<T, E>

Constructs a failed Result value.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.Err.ctor`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.Err.ctor.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.Err.ctor.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.Err.ctor.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.Err.ctor.slime` |

### `library.builtin.Result.is_ok.method` — Result<T, E>.is_ok(self) -> bool

Returns true when the result is Ok.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.is_ok.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.is_ok.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.is_ok.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.is_ok.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.is_ok.method.slime` |

### `library.builtin.Result.is_err.method` — Result<T, E>.is_err(self) -> bool

Returns true when the result is Err.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.is_err.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.is_err.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.is_err.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.is_err.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.is_err.method.slime` |

### `library.builtin.Result.unwrap.method` — Result<T, E>.unwrap(self) -> T

Returns the Ok value or traps on Err.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.unwrap.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.unwrap.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.unwrap.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.unwrap.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.unwrap.method.slime` |

### `library.builtin.Result.expect.method` — Result<T, E>.expect(self, message: str) -> T

Returns the Ok value or traps with a message on Err.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.expect.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.expect.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.expect.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.expect.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.expect.method.slime` |

### `library.builtin.Result.unwrap_or.method` — Result<T, E>.unwrap_or(self, default: T) -> T

Returns the Ok value or default when Err.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.unwrap_or.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.unwrap_or.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.unwrap_or.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.unwrap_or.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.unwrap_or.method.slime` |

### `library.builtin.Result.map.method` — Result<T, E>.map<U>(self, f: fn(T) -> U) -> Result<U, E>

Transforms the Ok value with f, leaving Err unchanged.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.map.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.map.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.map.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.map.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.map.method.slime` |

### `library.builtin.Result.map_err.method` — Result<T, E>.map_err<F>(self, f: fn(E) -> F) -> Result<T, F>

Transforms the Err value with f, leaving Ok unchanged.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.map_err.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.map_err.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.map_err.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.map_err.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.map_err.method.slime` |

### `library.builtin.Result.and_then.method` — Result<T, E>.and_then<U>(self, f: fn(T) -> Result<U, E>) -> Result<U, E>

Calls f on Ok and flattens the returned Result.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.and_then.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.and_then.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.and_then.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.and_then.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.and_then.method.slime` |

### `library.builtin.Result.unwrap_or_else.method` — Result<T, E>.unwrap_or_else(self, f: fn(E) -> T) -> T

Returns the Ok value or computes a fallback from Err with f.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.unwrap_or_else.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.unwrap_or_else.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.unwrap_or_else.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.unwrap_or_else.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.unwrap_or_else.method.slime` |

### `library.builtin.Result.ok.method` — Result<T, E>.ok(self) -> Option<T>

Converts Ok(v) to Some(v) and Err(_) to None.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.ok.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.ok.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.ok.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.ok.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.ok.method.slime` |

### `library.builtin.Result.err.method` — Result<T, E>.err(self) -> Option<E>

Converts Err(e) to Some(e) and Ok(_) to None.

Spec: `01#3.2`, `01#3.6`.
Contract: `contracts/v007_ops.toml#builtins.Result.err.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Result.err.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Result.err.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Result.err.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Result.err.method.slime` |

### `library.builtin.Vec.new.static` — Vec.<T>.new() -> Vec<T>

Creates an empty growable list.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.new.static.slime` |

### `library.builtin.Vec.with_capacity.static` — Vec.<T>.with_capacity(cap: usize) -> Vec<T>

Creates an empty list with reserved capacity.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.with_capacity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.with_capacity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.with_capacity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.with_capacity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.with_capacity.static.slime` |

### `library.builtin.Vec.len.method` — Vec<T>.len(self) -> usize

Returns the number of elements.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.len.method.slime` |

### `library.builtin.Vec.is_empty.method` — Vec<T>.is_empty(self) -> bool

Returns true when the list has no elements.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.is_empty.method.slime` |

### `library.builtin.Vec.push.method` — Vec<T>.push(mut self, value: T)

Appends an element to the end of the list.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.push.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.push.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.push.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.push.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.push.method.slime` |

### `library.builtin.Vec.pop.method` — Vec<T>.pop(mut self) -> Option<T>

Removes and returns the last element.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.pop.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.pop.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.pop.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.pop.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.pop.method.slime` |

### `library.builtin.Vec.clear.method` — Vec<T>.clear(mut self)

Removes all elements.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.clear.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.clear.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.clear.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.clear.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.clear.method.slime` |

### `library.builtin.Vec.reserve.method` — Vec<T>.reserve(mut self, additional: usize)

Reserves capacity for additional elements.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.reserve.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.reserve.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.reserve.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.reserve.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.reserve.method.slime` |

### `library.builtin.Vec.get.method` — Vec<T>.get(self, index: usize) -> Option<T>

Returns the element at index (borrowed when non-Copy).

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.get.method.slime` |

### `library.builtin.Vec.get_mut.method` — Vec<T>.get_mut(mut self, index: usize) -> Option<mut T>

Returns a mutable view to the element at index.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.get_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.get_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.get_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.get_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.get_mut.method.slime` |

### `library.builtin.Vec.first.method` — Vec<T>.first(self) -> Option<T>

Returns the first element if non-empty.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.first.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.first.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.first.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.first.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.first.method.slime` |

### `library.builtin.Vec.last.method` — Vec<T>.last(self) -> Option<T>

Returns the last element if non-empty.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.last.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.last.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.last.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.last.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.last.method.slime` |

### `library.builtin.Vec.first_mut.method` — Vec<T>.first_mut(mut self) -> Option<mut T>

Returns a mutable view to the first element.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.first_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.first_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.first_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.first_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.first_mut.method.slime` |

### `library.builtin.Vec.last_mut.method` — Vec<T>.last_mut(mut self) -> Option<mut T>

Returns a mutable view to the last element.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.last_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.last_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.last_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.last_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.last_mut.method.slime` |

### `library.builtin.Vec.remove.method` — Vec<T>.remove(mut self, index: usize) -> Option<T>

Removes and returns the element at index, preserving order.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.remove.method.slime` |

### `library.builtin.Vec.swap_remove.method` — Vec<T>.swap_remove(mut self, index: usize) -> Option<T>

Removes and returns the element at index by swapping with the last.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.swap_remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.swap_remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.swap_remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.swap_remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.swap_remove.method.slime` |

### `library.builtin.Vec.swap.method` — Vec<T>.swap(mut self, i: usize, j: usize)

Swaps the elements at indices i and j.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.swap.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.swap.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.swap.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.swap.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.swap.method.slime` |

### `library.builtin.Vec.next.method` — Vec<T>.next(mut self) -> Option<T>

Removes and returns the first element, or None when empty. Shifts the remaining elements in O(n) time. Use a for loop to scan the entire list.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.next.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.next.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.next.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.next.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.next.method.slime` |

### `library.builtin.Vec.reverse.method` — Vec<T>.reverse(mut self)

Reverses the list elements in place.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.reverse.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.reverse.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.reverse.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.reverse.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.reverse.method.slime` |

### `library.builtin.Vec.truncate.method` — Vec<T>.truncate(mut self, new_len: usize)

Shortens the list to at most new_len elements.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.truncate.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.truncate.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.truncate.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.truncate.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.truncate.method.slime` |

### `library.builtin.Vec.insert.method` — Vec<T>.insert(mut self, index: usize, value: T)

Inserts value at index, shifting subsequent elements right.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.insert.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.insert.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.insert.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.insert.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.insert.method.slime` |

### `library.builtin.Vec.extend.method` — Vec<T>.extend(mut self, other: Vec<T>)

Appends all elements from other in order.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.extend.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.extend.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.extend.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.extend.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.extend.method.slime` |

### `library.builtin.Vec.drain.method` — Vec<T>.drain(mut self, range: Range<usize>) -> Vec<T>

Removes and returns elements in range.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.drain.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.drain.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.drain.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.drain.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.drain.method.slime` |

### `library.builtin.Vec.dedup.method` — Vec<T>.dedup(mut self)

Removes consecutive duplicate elements in place.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.dedup.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.dedup.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.dedup.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.dedup.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.dedup.method.slime` |

### `library.builtin.Vec.min.method` — Vec<T>.min(self) -> Option<T>

Returns the minimum element, or None if empty.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.min.method.slime` |

### `library.builtin.Vec.max.method` — Vec<T>.max(self) -> Option<T>

Returns the maximum element, or None if empty.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.max.method.slime` |

### `library.builtin.Vec.chunks.method` — Vec<T>.chunks(self, size: usize) -> Vec<Vec<T>>

Splits the list into non-overlapping chunks of size.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.chunks.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.chunks.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.chunks.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.chunks.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.chunks.method.slime` |

### `library.builtin.Vec.windows.method` — Vec<T>.windows(self, size: usize) -> Vec<Vec<T>>

Returns overlapping sliding windows of size.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.windows.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.windows.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.windows.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.windows.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.windows.method.slime` |

### `library.builtin.Vec.join.method` — Vec<String>.join(self, sep: str) -> String

Joins text elements with separator sep into a String.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.join.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.join.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.join.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.join.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.join.method.slime` |

### `library.builtin.Vec.as_slice.method` — Vec<T>.as_slice(self) -> [T]

Borrows the list contents as a read-only slice.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.as_slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.as_slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.as_slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.as_slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.as_slice.method.slime` |

### `library.builtin.Vec.as_mut_slice.method` — Vec<T>.as_mut_slice(mut self) -> mut [T]

Borrows the list contents as a mutable slice.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.as_mut_slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.as_mut_slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.as_mut_slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.as_mut_slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.as_mut_slice.method.slime` |

### `library.builtin.Vec.split_at.method` — Vec<T>.split_at(self, mid: usize) -> Option<([T], [T])>

Splits the list view into two read-only slices at mid.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.split_at.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.split_at.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.split_at.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.split_at.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.split_at.method.slime` |

### `library.builtin.Vec.split_at_mut.method` — Vec<T>.split_at_mut(mut self, mid: usize) -> Option<(mut [T], mut [T])>

Splits the list into two disjoint mutable slices at mid.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.split_at_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.split_at_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.split_at_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.split_at_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.split_at_mut.method.slime` |

### `library.builtin.Vec.find.method` — Vec<T>.find(self, pred: Fn(T) -> bool) -> Option<T>

Returns the first element satisfying pred.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.find.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.find.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.find.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.find.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.find.method.slime` |

### `library.builtin.Vec.retain_mut.method` — Vec<T>.retain_mut(mut self, pred: Fn(mut T) -> bool)

Keeps only elements for which pred returns true.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.retain_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.retain_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.retain_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.retain_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.retain_mut.method.slime` |

### `library.builtin.Vec.sort_by.method` — Vec<T>.sort_by(mut self, less: Fn(T, T) -> bool)

Sorts Copy elements in place using a comparator.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.sort_by.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.sort_by.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.sort_by.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.sort_by.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.sort_by.method.slime` |

### `library.builtin.Vec.clone.method` — Vec<T>.clone(self) -> Vec<T>

Returns a deep copy of the list.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.clone.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.clone.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.clone.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.clone.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.clone.method.slime` |

### `library.builtin.Vec.iter.method` — Vec<T>.iter(self) -> Iter<T>

Returns a fused iterator over the list elements.

Spec: `01#3.2`, `00#5`.
Contract: `contracts/v007_ops.toml#builtins.Vec.iter.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.iter.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.iter.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.iter.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.iter.method.slime` |

### `library.builtin.Map.new.static` — Map.<K, V>.new() -> Map<K, V>

Creates an empty hash map.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.new.static.slime` |

### `library.builtin.Map.with_capacity.static` — Map.<K, V>.with_capacity(cap: usize) -> Map<K, V>

Creates an empty map with reserved capacity.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.with_capacity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.with_capacity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.with_capacity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.with_capacity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.with_capacity.static.slime` |

### `library.builtin.Map.len.method` — Map<K, V>.len(self) -> usize

Returns the number of key-value entries.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.len.method.slime` |

### `library.builtin.Map.is_empty.method` — Map<K, V>.is_empty(self) -> bool

Returns true when the map has no entries.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.is_empty.method.slime` |

### `library.builtin.Map.clear.method` — Map<K, V>.clear(mut self)

Removes all entries from the map.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.clear.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.clear.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.clear.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.clear.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.clear.method.slime` |

### `library.builtin.Map.insert.method` — Map<K, V>.insert(mut self, key: K, value: V)

Inserts or overwrites a key-value entry.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.insert.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.insert.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.insert.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.insert.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.insert.method.slime` |

### `library.builtin.Map.get.method` — Map<K, V>.get(self, key: K) -> Option<V>

Looks up a value by key.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.get.method.slime` |

### `library.builtin.Map.get_mut.method` — Map<K, V>.get_mut(mut self, key: K) -> Option<mut V>

Returns a mutable view to the value for key.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.get_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.get_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.get_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.get_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.get_mut.method.slime` |

### `library.builtin.Map.entry.method` — Map<K, V>.entry(mut self, key: K) -> MapEntry<K, V>

Gets a handle for in-place insertion or update at key.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.entry.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.entry.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.entry.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.entry.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.entry.method.slime` |

### `library.builtin.Map.contains_key.method` — Map<K, V>.contains_key(self, key: K) -> bool

Returns true when key is present in the map.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.contains_key.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.contains_key.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.contains_key.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.contains_key.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.contains_key.method.slime` |

### `library.builtin.Map.remove.method` — Map<K, V>.remove(mut self, key: K) -> Option<V>

Removes key and returns its value, preserving order.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.remove.method.slime` |

### `library.builtin.Map.swap_remove.method` — Map<K, V>.swap_remove(mut self, key: K) -> Option<V>

Removes key in O(1) by swapping with the last entry.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.swap_remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.swap_remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.swap_remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.swap_remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.swap_remove.method.slime` |

### `library.builtin.Map.keys.method` — Map<K, V>.keys(self) -> Vec<K>

Returns a Vec of the map's keys in insertion order.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.keys.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.keys.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.keys.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.keys.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.keys.method.slime` |

### `library.builtin.Map.values.method` — Map<K, V>.values(self) -> Vec<V>

Returns a Vec of the map's values in insertion order.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Map.values.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Map.values.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Map.values.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Map.values.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Map.values.method.slime` |

### `library.builtin.MapEntry.or_insert.method` — MapEntry<K, V>.or_insert(take self, default: V) -> mut V

Inserts default if absent and returns a mutable view.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.MapEntry.or_insert.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__MapEntry.or_insert.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__MapEntry.or_insert.method.slime` |
| native | `works` | `conformance/cases/library/builtin__MapEntry.or_insert.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__MapEntry.or_insert.method.slime` |

### `library.builtin.MapEntry.or_insert_with.method` — MapEntry<K, V>.or_insert_with(take self, init: Fn() -> V) -> mut V

Inserts the closure result if absent and returns a mutable view.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.MapEntry.or_insert_with.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__MapEntry.or_insert_with.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__MapEntry.or_insert_with.method.slime` |
| native | `works` | `conformance/cases/library/builtin__MapEntry.or_insert_with.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__MapEntry.or_insert_with.method.slime` |

### `library.builtin.Set.new.static` — Set.<K>.new() -> Set<K>

Creates an empty hash set.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.new.static.slime` |

### `library.builtin.Set.with_capacity.static` — Set.<K>.with_capacity(cap: usize) -> Set<K>

Creates an empty set with reserved capacity.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.with_capacity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.with_capacity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.with_capacity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.with_capacity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.with_capacity.static.slime` |

### `library.builtin.Set.len.method` — Set<K>.len(self) -> usize

Returns the number of elements.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.len.method.slime` |

### `library.builtin.Set.is_empty.method` — Set<K>.is_empty(self) -> bool

Returns true when the set has no elements.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.is_empty.method.slime` |

### `library.builtin.Set.clear.method` — Set<K>.clear(mut self)

Removes all elements from the set.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.clear.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.clear.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.clear.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.clear.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.clear.method.slime` |

### `library.builtin.Set.contains.method` — Set<K>.contains(self, value: K) -> bool

Returns true when value is in the set.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.contains.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.contains.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.contains.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.contains.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.contains.method.slime` |

### `library.builtin.Set.insert.method` — Set<K>.insert(mut self, value: K) -> bool

Inserts value; returns true if it was newly added.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.insert.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.insert.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.insert.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.insert.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.insert.method.slime` |

### `library.builtin.Set.remove.method` — Set<K>.remove(mut self, value: K) -> bool

Removes value; returns true if it was present.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.remove.method.slime` |

### `library.builtin.Set.swap_remove.method` — Set<K>.swap_remove(mut self, value: K) -> bool

Removes value in O(1) by swapping with the last entry.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.swap_remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.swap_remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.swap_remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.swap_remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.swap_remove.method.slime` |

### `library.builtin.Set.union.method` — Set<K>.union(self, other: Set<K>) -> Set<K>

Returns a new set containing elements from either set.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.union.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.union.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.union.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.union.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.union.method.slime` |

### `library.builtin.Set.intersection.method` — Set<K>.intersection(self, other: Set<K>) -> Set<K>

Returns a new set containing elements present in both sets.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.intersection.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.intersection.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.intersection.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.intersection.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.intersection.method.slime` |

### `library.builtin.Set.difference.method` — Set<K>.difference(self, other: Set<K>) -> Set<K>

Returns a new set containing elements in self but not other.

Spec: `02#6`.
Contract: `contracts/v007_ops.toml#builtins.Set.difference.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Set.difference.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Set.difference.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Set.difference.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Set.difference.method.slime` |

### `library.builtin.String.new.static` — String.new() -> String

Creates an empty owned UTF-8 string.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__String.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.new.static.slime` |

### `library.builtin.String.with_capacity.static` — String.with_capacity(cap: usize) -> String

Creates an empty string with reserved byte capacity.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.with_capacity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.with_capacity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.with_capacity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__String.with_capacity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.with_capacity.static.slime` |

### `library.builtin.String.from.static` — String.from(text: str) -> String

Allocates an owned String copied from a str slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__String.from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.from.static.slime` |

### `library.builtin.String.as_str.method` — String.as_str(self) -> str

Borrows the string as an immutable str view.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.as_str.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.as_str.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.as_str.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.as_str.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.as_str.method.slime` |

### `library.builtin.String.clear.method` — String.clear(mut self)

Clears the string contents without dropping capacity.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.clear.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.clear.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.clear.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.clear.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.clear.method.slime` |

### `library.builtin.String.reserve.method` — String.reserve(mut self, additional: usize)

Reserves capacity for additional bytes.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.reserve.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.reserve.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.reserve.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.reserve.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.reserve.method.slime` |

### `library.builtin.String.push_str.method` — String.push_str(mut self, text: str)

Appends a UTF-8 str slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.push_str.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.push_str.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.push_str.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.push_str.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.push_str.method.slime` |

### `library.builtin.String.push_scalar.method` — String.push_scalar(mut self, codepoint: u32) -> bool

Appends a valid Unicode scalar value; returns false if invalid.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.push_scalar.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.push_scalar.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.push_scalar.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.push_scalar.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.push_scalar.method.slime` |

### `library.builtin.String.clone.method` — String.clone(self) -> String

Allocates an independent copy of the string.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.clone.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.clone.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.clone.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.clone.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.clone.method.slime` |

### `library.builtin.String.strip_prefix.method` — String.strip_prefix(self, prefix: str) -> Option<str>

Returns the slice after prefix, or None if prefix does not match.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.strip_prefix.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.strip_prefix.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.strip_prefix.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.strip_prefix.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.strip_prefix.method.slime` |

### `library.builtin.str.strip_prefix.method` — str.strip_prefix(self, prefix: str) -> Option<str>

Returns the slice after prefix, or None if prefix does not match.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.strip_prefix.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.strip_prefix.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.strip_prefix.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.strip_prefix.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.strip_prefix.method.slime` |

### `library.builtin.String.strip_suffix.method` — String.strip_suffix(self, suffix: str) -> Option<str>

Returns the slice before suffix, or None if suffix does not match.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.strip_suffix.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.strip_suffix.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.strip_suffix.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.strip_suffix.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.strip_suffix.method.slime` |

### `library.builtin.str.strip_suffix.method` — str.strip_suffix(self, suffix: str) -> Option<str>

Returns the slice before suffix, or None if suffix does not match.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.strip_suffix.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.strip_suffix.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.strip_suffix.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.strip_suffix.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.strip_suffix.method.slime` |

### `library.builtin.String.split_whitespace.method` — String.split_whitespace(self) -> Vec<String>

Splits on ASCII whitespace, skipping empty runs.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.split_whitespace.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.split_whitespace.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.split_whitespace.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.split_whitespace.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.split_whitespace.method.slime` |

### `library.builtin.str.split_whitespace.method` — str.split_whitespace(self) -> Vec<String>

Splits on ASCII whitespace, skipping empty runs.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.split_whitespace.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.split_whitespace.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.split_whitespace.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.split_whitespace.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.split_whitespace.method.slime` |

### `library.builtin.String.to_lowercase.method` — String.to_lowercase(self) -> String

Returns a new String with ASCII uppercase letters converted to lowercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.to_lowercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.to_lowercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.to_lowercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.to_lowercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.to_lowercase.method.slime` |

### `library.builtin.str.to_lowercase.method` — str.to_lowercase(self) -> String

Returns a new String with ASCII uppercase letters converted to lowercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.to_lowercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.to_lowercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.to_lowercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.to_lowercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.to_lowercase.method.slime` |

### `library.builtin.String.to_uppercase.method` — String.to_uppercase(self) -> String

Returns a new String with ASCII lowercase letters converted to uppercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.to_uppercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.to_uppercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.to_uppercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.to_uppercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.to_uppercase.method.slime` |

### `library.builtin.str.to_uppercase.method` — str.to_uppercase(self) -> String

Returns a new String with ASCII lowercase letters converted to uppercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.to_uppercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.to_uppercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.to_uppercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.to_uppercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.to_uppercase.method.slime` |

### `library.builtin.String.to_ascii_lowercase.method` — String.to_ascii_lowercase(self) -> String

Returns a new String with ASCII uppercase letters converted to lowercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.to_ascii_lowercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.to_ascii_lowercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.to_ascii_lowercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.to_ascii_lowercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.to_ascii_lowercase.method.slime` |

### `library.builtin.str.to_ascii_lowercase.method` — str.to_ascii_lowercase(self) -> String

Returns a new String with ASCII uppercase letters converted to lowercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.to_ascii_lowercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.to_ascii_lowercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.to_ascii_lowercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.to_ascii_lowercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.to_ascii_lowercase.method.slime` |

### `library.builtin.String.to_ascii_uppercase.method` — String.to_ascii_uppercase(self) -> String

Returns a new String with ASCII lowercase letters converted to uppercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.to_ascii_uppercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.to_ascii_uppercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.to_ascii_uppercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.to_ascii_uppercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.to_ascii_uppercase.method.slime` |

### `library.builtin.str.to_ascii_uppercase.method` — str.to_ascii_uppercase(self) -> String

Returns a new String with ASCII lowercase letters converted to uppercase.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.to_ascii_uppercase.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.to_ascii_uppercase.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.to_ascii_uppercase.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.to_ascii_uppercase.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.to_ascii_uppercase.method.slime` |

### `library.builtin.String.repeat.method` — String.repeat(self, count: usize) -> String

Returns a new String containing self repeated count times.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.repeat.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.repeat.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.repeat.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.repeat.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.repeat.method.slime` |

### `library.builtin.str.repeat.method` — str.repeat(self, count: usize) -> String

Returns a new String containing self repeated count times.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.repeat.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.repeat.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.repeat.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.repeat.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.repeat.method.slime` |

### `library.builtin.String.push_u64_dec.method` — String.push_u64_dec(mut self, val: u64)

Appends the base-10 decimal digits of val.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.push_u64_dec.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.push_u64_dec.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.push_u64_dec.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.push_u64_dec.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.push_u64_dec.method.slime` |

### `library.builtin.String.from_utf8.static` — String.from_utf8(bytes: [u8]) -> Result<String, str>

Validates UTF-8 bytes and returns an owned String.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.from_utf8.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.from_utf8.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.from_utf8.static.slime` |
| native | `works` | `conformance/cases/library/builtin__String.from_utf8.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.from_utf8.static.slime` |

### `library.builtin.str.from_utf8.static` — str.from_utf8(bytes: [u8]) -> Result<String, str>

Validates UTF-8 bytes and returns an owned String.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.from_utf8.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.from_utf8.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.from_utf8.static.slime` |
| native | `works` | `conformance/cases/library/builtin__str.from_utf8.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.from_utf8.static.slime` |

### `library.builtin.str.view_utf8.static` — str.view_utf8(bytes: [u8]) -> Option<str> from bytes

Borrows validated UTF-8 bytes without allocation. Invalid input returns None.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.view_utf8.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.view_utf8.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.view_utf8.static.slime` |
| native | `works` | `conformance/cases/library/builtin__str.view_utf8.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.view_utf8.static.slime` |

### `library.builtin.String.push.method` — String.push(mut self, ch: char)

Appends a single Unicode scalar character to self.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.push.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.push.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.push.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.push.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.push.method.slime` |

### `library.builtin.u8.to_char.method` — u8.to_char(self) -> char

Converts a byte (U+0000..=U+00FF) to its Unicode scalar char.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_char.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_char.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_char.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_char.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_char.method.slime` |

### `library.builtin.bool.to_string.method` — bool.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.bool.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__bool.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__bool.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__bool.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__bool.to_string.method.slime` |

### `library.builtin.i8.to_string.method` — i8.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_string.method.slime` |

### `library.builtin.i16.to_string.method` — i16.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_string.method.slime` |

### `library.builtin.i32.to_string.method` — i32.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_string.method.slime` |

### `library.builtin.i64.to_string.method` — i64.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_string.method.slime` |

### `library.builtin.isize.to_string.method` — isize.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_string.method.slime` |

### `library.builtin.u8.to_string.method` — u8.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_string.method.slime` |

### `library.builtin.u16.to_string.method` — u16.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_string.method.slime` |

### `library.builtin.u32.to_string.method` — u32.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_string.method.slime` |

### `library.builtin.u64.to_string.method` — u64.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_string.method.slime` |

### `library.builtin.usize.to_string.method` — usize.to_string(self) -> String

Formats the scalar value as an owned String.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_string.method.slime` |

### `library.builtin.f32.to_string.method` — f32.to_string(self) -> String

Returns an owned String using the same shortest round-trip formatting as default interpolation.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.to_string.method.slime` |

### `library.builtin.f64.to_string.method` — f64.to_string(self) -> String

Returns an owned String using the same shortest round-trip formatting as default interpolation.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.to_string.method.slime` |

### `library.builtin.String.cmp.method` — String.cmp(self, other: str) -> i32

Lexicographical byte comparison returning -1, 0, or 1.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.cmp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.cmp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.cmp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.cmp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.cmp.method.slime` |

### `library.builtin.str.cmp.method` — str.cmp(self, other: str) -> i32

Lexicographical byte comparison returning -1, 0, or 1.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.cmp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.cmp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.cmp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.cmp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.cmp.method.slime` |

### `library.builtin.String.len.method` — String.len(self) -> usize

Returns the byte length.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.len.method.slime` |

### `library.builtin.str.len.method` — str.len(self) -> usize

Returns the byte length.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.len.method.slime` |

### `library.builtin.String.is_empty.method` — String.is_empty(self) -> bool

Returns true when the byte length is zero.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.is_empty.method.slime` |

### `library.builtin.str.is_empty.method` — str.is_empty(self) -> bool

Returns true when the byte length is zero.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.is_empty.method.slime` |

### `library.builtin.String.as_bytes.method` — String.as_bytes(self) -> [u8]

Returns the UTF-8 byte slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.as_bytes.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.as_bytes.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.as_bytes.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.as_bytes.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.as_bytes.method.slime` |

### `library.builtin.str.as_bytes.method` — str.as_bytes(self) -> [u8]

Returns the UTF-8 byte slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.as_bytes.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.as_bytes.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.as_bytes.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.as_bytes.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.as_bytes.method.slime` |

### `library.builtin.String.bytes.method` — String.bytes(self) -> [u8]

Returns the UTF-8 byte slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.bytes.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.bytes.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.bytes.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.bytes.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.bytes.method.slime` |

### `library.builtin.str.bytes.method` — str.bytes(self) -> [u8]

Returns the UTF-8 byte slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.bytes.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.bytes.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.bytes.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.bytes.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.bytes.method.slime` |

### `library.builtin.String.chars.method` — String.chars(self) -> Vec<char>

Collects Unicode scalar values into a Vec<char>.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.chars.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.chars.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.chars.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.chars.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.chars.method.slime` |

### `library.builtin.str.chars.method` — str.chars(self) -> Vec<char>

Collects Unicode scalar values into a Vec<char>.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.chars.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.chars.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.chars.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.chars.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.chars.method.slime` |

### `library.builtin.String.to_string.method` — String.to_string(self) -> String

Copies the text into an owned String.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.to_string.method.slime` |

### `library.builtin.str.to_string.method` — str.to_string(self) -> String

Copies the text into an owned String.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.to_string.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.to_string.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.to_string.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.to_string.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.to_string.method.slime` |

### `library.builtin.String.starts_with.method` — String.starts_with(self, prefix: str) -> bool

Returns true if text starts with prefix.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.starts_with.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.starts_with.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.starts_with.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.starts_with.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.starts_with.method.slime` |

### `library.builtin.str.starts_with.method` — str.starts_with(self, prefix: str) -> bool

Returns true if text starts with prefix.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.starts_with.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.starts_with.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.starts_with.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.starts_with.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.starts_with.method.slime` |

### `library.builtin.String.ends_with.method` — String.ends_with(self, suffix: str) -> bool

Returns true if text ends with suffix.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.ends_with.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.ends_with.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.ends_with.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.ends_with.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.ends_with.method.slime` |

### `library.builtin.str.ends_with.method` — str.ends_with(self, suffix: str) -> bool

Returns true if text ends with suffix.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.ends_with.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.ends_with.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.ends_with.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.ends_with.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.ends_with.method.slime` |

### `library.builtin.String.contains.method` — String.contains(self, needle: str) -> bool

Returns true if needle occurs within text.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.contains.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.contains.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.contains.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.contains.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.contains.method.slime` |

### `library.builtin.str.contains.method` — str.contains(self, needle: str) -> bool

Returns true if needle occurs within text.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.contains.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.contains.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.contains.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.contains.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.contains.method.slime` |

### `library.builtin.String.find.method` — String.find(self, needle: str) -> Option<usize>

Returns the byte offset of the first match.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.find.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.find.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.find.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.find.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.find.method.slime` |

### `library.builtin.str.find.method` — str.find(self, needle: str) -> Option<usize>

Returns the byte offset of the first match.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.find.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.find.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.find.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.find.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.find.method.slime` |

### `library.builtin.String.split.method` — String.split(self, sep: str) -> Vec<str>

Splits text by separator into borrowed slices.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.split.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.split.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.split.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.split.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.split.method.slime` |

### `library.builtin.str.split.method` — str.split(self, sep: str) -> Vec<str>

Splits text by separator into borrowed slices.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.split.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.split.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.split.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.split.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.split.method.slime` |

### `library.builtin.String.split_once.method` — String.split_once(self, sep: str) -> Option<(str, str)>

Splits text at the first occurrence of sep.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.split_once.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.split_once.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.split_once.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.split_once.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.split_once.method.slime` |

### `library.builtin.str.split_once.method` — str.split_once(self, sep: str) -> Option<(str, str)>

Splits text at the first occurrence of sep.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.split_once.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.split_once.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.split_once.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.split_once.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.split_once.method.slime` |

### `library.builtin.String.lines.method` — String.lines(self) -> Vec<str>

Splits text on line endings into borrowed slices.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.lines.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.lines.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.lines.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.lines.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.lines.method.slime` |

### `library.builtin.str.lines.method` — str.lines(self) -> Vec<str>

Splits text on line endings into borrowed slices.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.lines.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.lines.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.lines.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.lines.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.lines.method.slime` |

### `library.builtin.String.trim.method` — String.trim(self) -> str

Trims leading and trailing whitespace.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.trim.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.trim.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.trim.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.trim.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.trim.method.slime` |

### `library.builtin.str.trim.method` — str.trim(self) -> str

Trims leading and trailing whitespace.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.trim.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.trim.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.trim.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.trim.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.trim.method.slime` |

### `library.builtin.String.trim_start.method` — String.trim_start(self) -> str

Trims leading whitespace.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.trim_start.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.trim_start.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.trim_start.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.trim_start.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.trim_start.method.slime` |

### `library.builtin.str.trim_start.method` — str.trim_start(self) -> str

Trims leading whitespace.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.trim_start.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.trim_start.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.trim_start.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.trim_start.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.trim_start.method.slime` |

### `library.builtin.String.trim_end.method` — String.trim_end(self) -> str

Trims trailing whitespace.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.trim_end.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.trim_end.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.trim_end.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.trim_end.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.trim_end.method.slime` |

### `library.builtin.str.trim_end.method` — str.trim_end(self) -> str

Trims trailing whitespace.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.trim_end.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.trim_end.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.trim_end.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.trim_end.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.trim_end.method.slime` |

### `library.builtin.String.replace.method` — String.replace(self, from: str, to: str) -> String

Replaces all occurrences of from with to.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.replace.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.replace.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.replace.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.replace.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.replace.method.slime` |

### `library.builtin.str.replace.method` — str.replace(self, from: str, to: str) -> String

Replaces all occurrences of from with to.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.replace.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.replace.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.replace.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.replace.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.replace.method.slime` |

### `library.builtin.String.parse.method` — String.parse.<T>(self) -> Result<T, FmtError>

Parses text into type T.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.parse.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.parse.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.parse.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.parse.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.parse.method.slime` |

### `library.builtin.str.parse.method` — str.parse.<T>(self) -> Result<T, FmtError>

Parses text into type T.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.parse.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.parse.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.parse.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.parse.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.parse.method.slime` |

### `library.builtin.String.span_of.method` — String.span_of(self, sub: str) -> StrSpan

Computes a 32-bit UTF-8 span of a borrowed sub-slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.span_of.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.span_of.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.span_of.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.span_of.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.span_of.method.slime` |

### `library.builtin.str.span_of.method` — str.span_of(self, sub: str) -> StrSpan

Computes a 32-bit UTF-8 span of a borrowed sub-slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.span_of.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.span_of.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.span_of.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.span_of.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.span_of.method.slime` |

### `library.builtin.String.span64_of.method` — String.span64_of(self, sub: str) -> StrSpan64

Computes a 64-bit UTF-8 span of a borrowed sub-slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.span64_of.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.span64_of.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.span64_of.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.span64_of.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.span64_of.method.slime` |

### `library.builtin.str.span64_of.method` — str.span64_of(self, sub: str) -> StrSpan64

Computes a 64-bit UTF-8 span of a borrowed sub-slice.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.span64_of.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.span64_of.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.span64_of.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.span64_of.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.span64_of.method.slime` |

### `library.builtin.String.slice.method` — String.slice(self, span: StrSpan) -> str

Slices text using a StrSpan or StrSpan64.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.String.slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__String.slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__String.slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__String.slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__String.slice.method.slime` |

### `library.builtin.str.slice.method` — str.slice(self, span: StrSpan) -> str

Slices text using a StrSpan or StrSpan64.

Spec: `01#3.5`.
Contract: `contracts/v007_ops.toml#builtins.str.slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__str.slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__str.slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__str.slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__str.slice.method.slime` |

### `library.builtin.StrSpan.new.static` — StrSpan.new(start: u32, len: u32) -> StrSpan

Constructs a 32-bit offset+length span.

Spec: `02#1.2.2`.
Contract: `contracts/v007_ops.toml#builtins.StrSpan.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__StrSpan.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__StrSpan.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__StrSpan.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__StrSpan.new.static.slime` |

### `library.builtin.ByteSpan.new.static` — ByteSpan.new(start: u32, len: u32) -> ByteSpan

Constructs a 32-bit offset+length span.

Spec: `02#1.2.2`.
Contract: `contracts/v007_ops.toml#builtins.ByteSpan.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__ByteSpan.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__ByteSpan.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__ByteSpan.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__ByteSpan.new.static.slime` |

### `library.builtin.StrSpan64.new.static` — StrSpan64.new(start: u64, len: u64) -> StrSpan64

Constructs a 64-bit offset+length span.

Spec: `02#1.2.2`.
Contract: `contracts/v007_ops.toml#builtins.StrSpan64.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__StrSpan64.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__StrSpan64.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__StrSpan64.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__StrSpan64.new.static.slime` |

### `library.builtin.Array.len.method` — Array.len(self) -> usize

Returns the element count.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.len.method.slime` |

### `library.builtin.Slice.len.method` — Slice.len(self) -> usize

Returns the element count.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.len.method.slime` |

### `library.builtin.Array.is_empty.method` — Array.is_empty(self) -> bool

Returns true when length is zero.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.is_empty.method.slime` |

### `library.builtin.Slice.is_empty.method` — Slice.is_empty(self) -> bool

Returns true when length is zero.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.is_empty.method.slime` |

### `library.builtin.Array.get.method` — Array.get(self, index: usize) -> Option<T>

Bounds-checked element lookup.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.get.method.slime` |

### `library.builtin.Slice.get.method` — Slice.get(self, index: usize) -> Option<T>

Bounds-checked element lookup.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.get.method.slime` |

### `library.builtin.Array.as_slice.method` — Array.as_slice(self) -> [T]

Borrows as a read-only slice.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.as_slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.as_slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.as_slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.as_slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.as_slice.method.slime` |

### `library.builtin.Slice.as_slice.method` — Slice.as_slice(self) -> [T]

Borrows as a read-only slice.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.as_slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.as_slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.as_slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.as_slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.as_slice.method.slime` |

### `library.builtin.Array.as_mut_slice.method` — Array.as_mut_slice(mut self) -> mut [T]

Borrows as a mutable slice.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.as_mut_slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.as_mut_slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.as_mut_slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.as_mut_slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.as_mut_slice.method.slime` |

### `library.builtin.Slice.as_mut_slice.method` — Slice.as_mut_slice(mut self) -> mut [T]

Borrows as a mutable slice.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.as_mut_slice.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.as_mut_slice.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.as_mut_slice.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.as_mut_slice.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.as_mut_slice.method.slime` |

### `library.builtin.Array.split_at.method` — Array.split_at(self, mid: usize) -> Option<([T], [T])>

Splits into two read-only slices.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.split_at.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.split_at.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.split_at.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.split_at.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.split_at.method.slime` |

### `library.builtin.Slice.split_at.method` — Slice.split_at(self, mid: usize) -> Option<([T], [T])>

Splits into two read-only slices.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.split_at.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.split_at.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.split_at.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.split_at.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.split_at.method.slime` |

### `library.builtin.Array.split_at_mut.method` — Array.split_at_mut(mut self, mid: usize) -> Option<(mut [T], mut [T])>

Splits into two disjoint mutable slices.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.split_at_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.split_at_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.split_at_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.split_at_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.split_at_mut.method.slime` |

### `library.builtin.Slice.split_at_mut.method` — Slice.split_at_mut(mut self, mid: usize) -> Option<(mut [T], mut [T])>

Splits into two disjoint mutable slices.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.split_at_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.split_at_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.split_at_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.split_at_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.split_at_mut.method.slime` |

### `library.builtin.Array.fill.method` — Array.fill(mut self, value: T)

Writes value into every slot.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.fill.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.fill.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.fill.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.fill.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.fill.method.slime` |

### `library.builtin.Slice.fill.method` — Slice.fill(mut self, value: T)

Writes value into every slot.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.fill.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.fill.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.fill.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.fill.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.fill.method.slime` |

### `library.builtin.Array.copy_from.method` — Array.copy_from(mut self, src: [T])

Copies elements from a non-overlapping slice.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.copy_from.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.copy_from.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.copy_from.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.copy_from.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.copy_from.method.slime` |

### `library.builtin.Slice.copy_from.method` — Slice.copy_from(mut self, src: [T])

Copies elements from a non-overlapping slice.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.copy_from.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.copy_from.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.copy_from.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.copy_from.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.copy_from.method.slime` |

### `library.builtin.Array.swap.method` — Array.swap(mut self, i: usize, j: usize)

Swaps elements at i and j.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.swap.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.swap.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.swap.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.swap.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.swap.method.slime` |

### `library.builtin.Slice.swap.method` — Slice.swap(mut self, i: usize, j: usize)

Swaps elements at i and j.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.swap.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.swap.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.swap.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.swap.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.swap.method.slime` |

### `library.builtin.Array.sort_by.method` — Array.sort_by(mut self, less: Fn(T, T) -> bool)

Sorts Copy elements in place.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.sort_by.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.sort_by.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.sort_by.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.sort_by.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.sort_by.method.slime` |

### `library.builtin.Slice.sort_by.method` — Slice.sort_by(mut self, less: Fn(T, T) -> bool)

Sorts Copy elements in place.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.sort_by.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.sort_by.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.sort_by.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.sort_by.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.sort_by.method.slime` |

### `library.builtin.Array.iter.method` — Array.iter(self) -> Iter<T>

Returns a fused iterator over elements.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Array.iter.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.iter.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.iter.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.iter.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.iter.method.slime` |

### `library.builtin.Slice.iter.method` — Slice.iter(self) -> Iter<T>

Returns a fused iterator over elements.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.iter.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.iter.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.iter.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.iter.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.iter.method.slime` |

### `library.builtin.table.new.static` — table.<T>.new() -> table<T>

Creates an empty SoA generational table.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__table.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.new.static.slime` |

### `library.builtin.table.with_capacity.static` — table.<T>.with_capacity(cap: usize) -> table<T>

Creates an empty SoA table with reserved capacity.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.with_capacity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.with_capacity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.with_capacity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__table.with_capacity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.with_capacity.static.slime` |

### `library.builtin.table.len.method` — table<T>.len(self) -> usize

Returns the live row count.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.len.method.slime` |

### `library.builtin.table.is_empty.method` — table<T>.is_empty(self) -> bool

Returns true when there are no live rows.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.is_empty.method.slime` |

### `library.builtin.table.insert.method` — table<T>.insert(mut self, row: T) -> Id<T>

Inserts a row and returns its generational handle.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.insert.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.insert.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.insert.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.insert.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.insert.method.slime` |

### `library.builtin.table.try_insert.method` — table<T>.try_insert(mut self, row: T) -> Result<Id<T>, CapacityError>

Fallibly inserts a row without exceeding capacity.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.try_insert.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.try_insert.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.try_insert.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.try_insert.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.try_insert.method.slime` |

### `library.builtin.table.get.method` — table<T>.get(self, id: Id<T>) -> Option<T>

Looks up a live row by generational handle.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.get.method.slime` |

### `library.builtin.table.remove.method` — table<T>.remove(mut self, id: Id<T>)

Removes a row by handle.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.remove.method.slime` |

### `library.builtin.table.swap_remove.method` — table<T>.swap_remove(mut self, id: Id<T>)

Removes a row by swapping dense storage with the last row.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.swap_remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.swap_remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.swap_remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.swap_remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.swap_remove.method.slime` |

### `library.builtin.table.retain_mut.method` — table<T>.retain_mut(mut self, pred: Fn(mut T) -> bool)

Retains rows satisfying pred with mutable access.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.retain_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.retain_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.retain_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.retain_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.retain_mut.method.slime` |

### `library.builtin.table.for_each_pair_mut.method` — table<T>.for_each_pair_mut(mut self, body: Fn(mut T, mut T))

Visits every unordered pair of distinct rows mutably.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.for_each_pair_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.for_each_pair_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.for_each_pair_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.for_each_pair_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.for_each_pair_mut.method.slime` |

### `library.builtin.table.into_columns.method` — table<T>.into_columns(take self) -> columns<T>

Converts a table into handle-free SoA columns.

Spec: `02#4`.
Contract: `contracts/v007_ops.toml#builtins.table.into_columns.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__table.into_columns.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__table.into_columns.method.slime` |
| native | `works` | `conformance/cases/library/builtin__table.into_columns.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__table.into_columns.method.slime` |

### `library.builtin.columns.new.static` — columns.<T>.new() -> columns<T>

Creates empty handle-free SoA columns.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.new.static.slime` |

### `library.builtin.columns.with_capacity.static` — columns.<T>.with_capacity(cap: usize) -> columns<T>

Creates empty SoA columns with reserved capacity.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.with_capacity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.with_capacity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.with_capacity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.with_capacity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.with_capacity.static.slime` |

### `library.builtin.columns.len.method` — columns<T>.len(self) -> usize

Returns the row count.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.len.method.slime` |

### `library.builtin.columns.capacity.method` — columns<T>.capacity(self) -> usize

Returns the allocated capacity.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.capacity.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.capacity.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.capacity.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.capacity.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.capacity.method.slime` |

### `library.builtin.columns.is_empty.method` — columns<T>.is_empty(self) -> bool

Returns true when empty.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.is_empty.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.is_empty.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.is_empty.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.is_empty.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.is_empty.method.slime` |

### `library.builtin.columns.reserve.method` — columns<T>.reserve(mut self, additional: usize)

Reserves capacity for additional rows.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.reserve.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.reserve.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.reserve.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.reserve.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.reserve.method.slime` |

### `library.builtin.columns.clear.method` — columns<T>.clear(mut self)

Clears all rows.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.clear.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.clear.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.clear.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.clear.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.clear.method.slime` |

### `library.builtin.columns.push.method` — columns<T>.push(mut self, row: T)

Appends a row.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.push.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.push.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.push.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.push.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.push.method.slime` |

### `library.builtin.columns.try_push.method` — columns<T>.try_push(mut self, row: T) -> Result<(), CapacityError>

Fallibly appends a row without reallocating.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.try_push.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.try_push.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.try_push.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.try_push.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.try_push.method.slime` |

### `library.builtin.columns.get.method` — columns<T>.get(self, index: usize) -> Option<T>

Returns the row at index.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.get.method.slime` |

### `library.builtin.columns.set.method` — columns<T>.set(mut self, index: usize, row: T)

Overwrites the row at index.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.set.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.set.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.set.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.set.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.set.method.slime` |

### `library.builtin.columns.pop.method` — columns<T>.pop(mut self) -> Option<T>

Removes and returns the last row.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.pop.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.pop.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.pop.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.pop.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.pop.method.slime` |

### `library.builtin.columns.remove.method` — columns<T>.remove(mut self, index: usize) -> Option<T>

Removes and returns the row at index.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.remove.method.slime` |

### `library.builtin.columns.swap_remove.method` — columns<T>.swap_remove(mut self, index: usize) -> Option<T>

Removes a row in O(1) by swapping with the last.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.swap_remove.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.swap_remove.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.swap_remove.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.swap_remove.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.swap_remove.method.slime` |

### `library.builtin.columns.retain_mut.method` — columns<T>.retain_mut(mut self, pred: Fn(mut T) -> bool)

Retains rows matching pred with mutable access.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.retain_mut.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.retain_mut.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.retain_mut.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.retain_mut.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.retain_mut.method.slime` |

### `library.builtin.columns.project.method` — columns<T>.project(self, fields...) -> columns<T, fields...>

Projects a subset of SoA column fields as a view.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.project.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.project.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.project.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.project.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.project.method.slime` |

### `library.builtin.columns.into_table.method` — columns<T>.into_table(take self) -> table<T>

Converts SoA columns into a generational table.

Spec: `02#3`.
Contract: `contracts/v007_ops.toml#builtins.columns.into_table.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__columns.into_table.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__columns.into_table.method.slime` |
| native | `works` | `conformance/cases/library/builtin__columns.into_table.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__columns.into_table.method.slime` |

### `library.builtin.i8.try_from.static` — i8.try_from(value: Int) -> Option<i8>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.try_from.static.slime` |

### `library.builtin.i16.try_from.static` — i16.try_from(value: Int) -> Option<i16>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.try_from.static.slime` |

### `library.builtin.i32.try_from.static` — i32.try_from(value: Int) -> Option<i32>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.try_from.static.slime` |

### `library.builtin.i64.try_from.static` — i64.try_from(value: Int) -> Option<i64>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.try_from.static.slime` |

### `library.builtin.isize.try_from.static` — isize.try_from(value: Int) -> Option<isize>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.try_from.static.slime` |

### `library.builtin.u8.try_from.static` — u8.try_from(value: Int) -> Option<u8>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.try_from.static.slime` |

### `library.builtin.u16.try_from.static` — u16.try_from(value: Int) -> Option<u16>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.try_from.static.slime` |

### `library.builtin.u32.try_from.static` — u32.try_from(value: Int) -> Option<u32>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.try_from.static.slime` |

### `library.builtin.u64.try_from.static` — u64.try_from(value: Int) -> Option<u64>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.try_from.static.slime` |

### `library.builtin.usize.try_from.static` — usize.try_from(value: Int) -> Option<usize>

Checked conversion from any integer type.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.try_from.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.try_from.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.try_from.static.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.try_from.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.try_from.static.slime` |

### `library.builtin.i8.abs.method` — i8.abs(self) -> i8

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.abs.method.slime` |

### `library.builtin.i16.abs.method` — i16.abs(self) -> i16

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.abs.method.slime` |

### `library.builtin.i32.abs.method` — i32.abs(self) -> i32

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.abs.method.slime` |

### `library.builtin.i64.abs.method` — i64.abs(self) -> i64

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.abs.method.slime` |

### `library.builtin.isize.abs.method` — isize.abs(self) -> isize

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.abs.method.slime` |

### `library.builtin.u8.abs.method` — u8.abs(self) -> u8

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.abs.method.slime` |

### `library.builtin.u16.abs.method` — u16.abs(self) -> u16

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.abs.method.slime` |

### `library.builtin.u32.abs.method` — u32.abs(self) -> u32

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.abs.method.slime` |

### `library.builtin.u64.abs.method` — u64.abs(self) -> u64

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.abs.method.slime` |

### `library.builtin.usize.abs.method` — usize.abs(self) -> usize

Returns the absolute value.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.abs.method.slime` |

### `library.builtin.i8.min.method` — i8.min(self, other: i8) -> i8

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.min.method.slime` |

### `library.builtin.i16.min.method` — i16.min(self, other: i16) -> i16

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.min.method.slime` |

### `library.builtin.i32.min.method` — i32.min(self, other: i32) -> i32

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.min.method.slime` |

### `library.builtin.i64.min.method` — i64.min(self, other: i64) -> i64

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.min.method.slime` |

### `library.builtin.isize.min.method` — isize.min(self, other: isize) -> isize

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.min.method.slime` |

### `library.builtin.u8.min.method` — u8.min(self, other: u8) -> u8

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.min.method.slime` |

### `library.builtin.u16.min.method` — u16.min(self, other: u16) -> u16

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.min.method.slime` |

### `library.builtin.u32.min.method` — u32.min(self, other: u32) -> u32

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.min.method.slime` |

### `library.builtin.u64.min.method` — u64.min(self, other: u64) -> u64

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.min.method.slime` |

### `library.builtin.usize.min.method` — usize.min(self, other: usize) -> usize

Returns the smaller of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.min.method.slime` |

### `library.builtin.i8.max.method` — i8.max(self, other: i8) -> i8

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.max.method.slime` |

### `library.builtin.i16.max.method` — i16.max(self, other: i16) -> i16

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.max.method.slime` |

### `library.builtin.i32.max.method` — i32.max(self, other: i32) -> i32

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.max.method.slime` |

### `library.builtin.i64.max.method` — i64.max(self, other: i64) -> i64

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.max.method.slime` |

### `library.builtin.isize.max.method` — isize.max(self, other: isize) -> isize

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.max.method.slime` |

### `library.builtin.u8.max.method` — u8.max(self, other: u8) -> u8

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.max.method.slime` |

### `library.builtin.u16.max.method` — u16.max(self, other: u16) -> u16

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.max.method.slime` |

### `library.builtin.u32.max.method` — u32.max(self, other: u32) -> u32

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.max.method.slime` |

### `library.builtin.u64.max.method` — u64.max(self, other: u64) -> u64

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.max.method.slime` |

### `library.builtin.usize.max.method` — usize.max(self, other: usize) -> usize

Returns the larger of self and other.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.max.method.slime` |

### `library.builtin.i8.clamp.method` — i8.clamp(self, lo: i8, hi: i8) -> i8

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.clamp.method.slime` |

### `library.builtin.i16.clamp.method` — i16.clamp(self, lo: i16, hi: i16) -> i16

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.clamp.method.slime` |

### `library.builtin.i32.clamp.method` — i32.clamp(self, lo: i32, hi: i32) -> i32

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.clamp.method.slime` |

### `library.builtin.i64.clamp.method` — i64.clamp(self, lo: i64, hi: i64) -> i64

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.clamp.method.slime` |

### `library.builtin.isize.clamp.method` — isize.clamp(self, lo: isize, hi: isize) -> isize

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.clamp.method.slime` |

### `library.builtin.u8.clamp.method` — u8.clamp(self, lo: u8, hi: u8) -> u8

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.clamp.method.slime` |

### `library.builtin.u16.clamp.method` — u16.clamp(self, lo: u16, hi: u16) -> u16

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.clamp.method.slime` |

### `library.builtin.u32.clamp.method` — u32.clamp(self, lo: u32, hi: u32) -> u32

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.clamp.method.slime` |

### `library.builtin.u64.clamp.method` — u64.clamp(self, lo: u64, hi: u64) -> u64

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.clamp.method.slime` |

### `library.builtin.usize.clamp.method` — usize.clamp(self, lo: usize, hi: usize) -> usize

Clamps self to the inclusive range [lo, hi].

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.clamp.method.slime` |

### `library.builtin.i8.wrapping_add.method` — i8.wrapping_add(self, rhs: i8) -> i8

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrapping_add.method.slime` |

### `library.builtin.i16.wrapping_add.method` — i16.wrapping_add(self, rhs: i16) -> i16

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrapping_add.method.slime` |

### `library.builtin.i32.wrapping_add.method` — i32.wrapping_add(self, rhs: i32) -> i32

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrapping_add.method.slime` |

### `library.builtin.i64.wrapping_add.method` — i64.wrapping_add(self, rhs: i64) -> i64

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrapping_add.method.slime` |

### `library.builtin.isize.wrapping_add.method` — isize.wrapping_add(self, rhs: isize) -> isize

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrapping_add.method.slime` |

### `library.builtin.u8.wrapping_add.method` — u8.wrapping_add(self, rhs: u8) -> u8

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrapping_add.method.slime` |

### `library.builtin.u16.wrapping_add.method` — u16.wrapping_add(self, rhs: u16) -> u16

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrapping_add.method.slime` |

### `library.builtin.u32.wrapping_add.method` — u32.wrapping_add(self, rhs: u32) -> u32

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrapping_add.method.slime` |

### `library.builtin.u64.wrapping_add.method` — u64.wrapping_add(self, rhs: u64) -> u64

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrapping_add.method.slime` |

### `library.builtin.usize.wrapping_add.method` — usize.wrapping_add(self, rhs: usize) -> usize

Modular two's-complement addition.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrapping_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrapping_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrapping_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrapping_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrapping_add.method.slime` |

### `library.builtin.i8.wrapping_sub.method` — i8.wrapping_sub(self, rhs: i8) -> i8

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrapping_sub.method.slime` |

### `library.builtin.i16.wrapping_sub.method` — i16.wrapping_sub(self, rhs: i16) -> i16

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrapping_sub.method.slime` |

### `library.builtin.i32.wrapping_sub.method` — i32.wrapping_sub(self, rhs: i32) -> i32

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrapping_sub.method.slime` |

### `library.builtin.i64.wrapping_sub.method` — i64.wrapping_sub(self, rhs: i64) -> i64

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrapping_sub.method.slime` |

### `library.builtin.isize.wrapping_sub.method` — isize.wrapping_sub(self, rhs: isize) -> isize

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrapping_sub.method.slime` |

### `library.builtin.u8.wrapping_sub.method` — u8.wrapping_sub(self, rhs: u8) -> u8

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrapping_sub.method.slime` |

### `library.builtin.u16.wrapping_sub.method` — u16.wrapping_sub(self, rhs: u16) -> u16

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrapping_sub.method.slime` |

### `library.builtin.u32.wrapping_sub.method` — u32.wrapping_sub(self, rhs: u32) -> u32

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrapping_sub.method.slime` |

### `library.builtin.u64.wrapping_sub.method` — u64.wrapping_sub(self, rhs: u64) -> u64

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrapping_sub.method.slime` |

### `library.builtin.usize.wrapping_sub.method` — usize.wrapping_sub(self, rhs: usize) -> usize

Modular two's-complement subtraction.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrapping_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrapping_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrapping_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrapping_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrapping_sub.method.slime` |

### `library.builtin.i8.wrapping_mul.method` — i8.wrapping_mul(self, rhs: i8) -> i8

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrapping_mul.method.slime` |

### `library.builtin.i16.wrapping_mul.method` — i16.wrapping_mul(self, rhs: i16) -> i16

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrapping_mul.method.slime` |

### `library.builtin.i32.wrapping_mul.method` — i32.wrapping_mul(self, rhs: i32) -> i32

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrapping_mul.method.slime` |

### `library.builtin.i64.wrapping_mul.method` — i64.wrapping_mul(self, rhs: i64) -> i64

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrapping_mul.method.slime` |

### `library.builtin.isize.wrapping_mul.method` — isize.wrapping_mul(self, rhs: isize) -> isize

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrapping_mul.method.slime` |

### `library.builtin.u8.wrapping_mul.method` — u8.wrapping_mul(self, rhs: u8) -> u8

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrapping_mul.method.slime` |

### `library.builtin.u16.wrapping_mul.method` — u16.wrapping_mul(self, rhs: u16) -> u16

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrapping_mul.method.slime` |

### `library.builtin.u32.wrapping_mul.method` — u32.wrapping_mul(self, rhs: u32) -> u32

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrapping_mul.method.slime` |

### `library.builtin.u64.wrapping_mul.method` — u64.wrapping_mul(self, rhs: u64) -> u64

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrapping_mul.method.slime` |

### `library.builtin.usize.wrapping_mul.method` — usize.wrapping_mul(self, rhs: usize) -> usize

Modular two's-complement multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrapping_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrapping_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrapping_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrapping_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrapping_mul.method.slime` |

### `library.builtin.i8.wrapping_neg.method` — i8.wrapping_neg(self) -> i8

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrapping_neg.method.slime` |

### `library.builtin.i16.wrapping_neg.method` — i16.wrapping_neg(self) -> i16

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrapping_neg.method.slime` |

### `library.builtin.i32.wrapping_neg.method` — i32.wrapping_neg(self) -> i32

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrapping_neg.method.slime` |

### `library.builtin.i64.wrapping_neg.method` — i64.wrapping_neg(self) -> i64

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrapping_neg.method.slime` |

### `library.builtin.isize.wrapping_neg.method` — isize.wrapping_neg(self) -> isize

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrapping_neg.method.slime` |

### `library.builtin.u8.wrapping_neg.method` — u8.wrapping_neg(self) -> u8

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrapping_neg.method.slime` |

### `library.builtin.u16.wrapping_neg.method` — u16.wrapping_neg(self) -> u16

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrapping_neg.method.slime` |

### `library.builtin.u32.wrapping_neg.method` — u32.wrapping_neg(self) -> u32

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrapping_neg.method.slime` |

### `library.builtin.u64.wrapping_neg.method` — u64.wrapping_neg(self) -> u64

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrapping_neg.method.slime` |

### `library.builtin.usize.wrapping_neg.method` — usize.wrapping_neg(self) -> usize

Modular negation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrapping_neg.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrapping_neg.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrapping_neg.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrapping_neg.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrapping_neg.method.slime` |

### `library.builtin.i8.wrapping_shl.method` — i8.wrapping_shl(self, bits: u32) -> i8

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrapping_shl.method.slime` |

### `library.builtin.i16.wrapping_shl.method` — i16.wrapping_shl(self, bits: u32) -> i16

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrapping_shl.method.slime` |

### `library.builtin.i32.wrapping_shl.method` — i32.wrapping_shl(self, bits: u32) -> i32

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrapping_shl.method.slime` |

### `library.builtin.i64.wrapping_shl.method` — i64.wrapping_shl(self, bits: u32) -> i64

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrapping_shl.method.slime` |

### `library.builtin.isize.wrapping_shl.method` — isize.wrapping_shl(self, bits: u32) -> isize

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrapping_shl.method.slime` |

### `library.builtin.u8.wrapping_shl.method` — u8.wrapping_shl(self, bits: u32) -> u8

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrapping_shl.method.slime` |

### `library.builtin.u16.wrapping_shl.method` — u16.wrapping_shl(self, bits: u32) -> u16

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrapping_shl.method.slime` |

### `library.builtin.u32.wrapping_shl.method` — u32.wrapping_shl(self, bits: u32) -> u32

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrapping_shl.method.slime` |

### `library.builtin.u64.wrapping_shl.method` — u64.wrapping_shl(self, bits: u32) -> u64

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrapping_shl.method.slime` |

### `library.builtin.usize.wrapping_shl.method` — usize.wrapping_shl(self, bits: u32) -> usize

Left shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrapping_shl.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrapping_shl.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrapping_shl.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrapping_shl.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrapping_shl.method.slime` |

### `library.builtin.i8.wrapping_shr.method` — i8.wrapping_shr(self, bits: u32) -> i8

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrapping_shr.method.slime` |

### `library.builtin.i16.wrapping_shr.method` — i16.wrapping_shr(self, bits: u32) -> i16

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrapping_shr.method.slime` |

### `library.builtin.i32.wrapping_shr.method` — i32.wrapping_shr(self, bits: u32) -> i32

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrapping_shr.method.slime` |

### `library.builtin.i64.wrapping_shr.method` — i64.wrapping_shr(self, bits: u32) -> i64

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrapping_shr.method.slime` |

### `library.builtin.isize.wrapping_shr.method` — isize.wrapping_shr(self, bits: u32) -> isize

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrapping_shr.method.slime` |

### `library.builtin.u8.wrapping_shr.method` — u8.wrapping_shr(self, bits: u32) -> u8

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrapping_shr.method.slime` |

### `library.builtin.u16.wrapping_shr.method` — u16.wrapping_shr(self, bits: u32) -> u16

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrapping_shr.method.slime` |

### `library.builtin.u32.wrapping_shr.method` — u32.wrapping_shr(self, bits: u32) -> u32

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrapping_shr.method.slime` |

### `library.builtin.u64.wrapping_shr.method` — u64.wrapping_shr(self, bits: u32) -> u64

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrapping_shr.method.slime` |

### `library.builtin.usize.wrapping_shr.method` — usize.wrapping_shr(self, bits: u32) -> usize

Right shift with shift count masked by bit width.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrapping_shr.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrapping_shr.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrapping_shr.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrapping_shr.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrapping_shr.method.slime` |

### `library.builtin.i8.saturating_add.method` — i8.saturating_add(self, rhs: i8) -> i8

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.saturating_add.method.slime` |

### `library.builtin.i16.saturating_add.method` — i16.saturating_add(self, rhs: i16) -> i16

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.saturating_add.method.slime` |

### `library.builtin.i32.saturating_add.method` — i32.saturating_add(self, rhs: i32) -> i32

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.saturating_add.method.slime` |

### `library.builtin.i64.saturating_add.method` — i64.saturating_add(self, rhs: i64) -> i64

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.saturating_add.method.slime` |

### `library.builtin.isize.saturating_add.method` — isize.saturating_add(self, rhs: isize) -> isize

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.saturating_add.method.slime` |

### `library.builtin.u8.saturating_add.method` — u8.saturating_add(self, rhs: u8) -> u8

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.saturating_add.method.slime` |

### `library.builtin.u16.saturating_add.method` — u16.saturating_add(self, rhs: u16) -> u16

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.saturating_add.method.slime` |

### `library.builtin.u32.saturating_add.method` — u32.saturating_add(self, rhs: u32) -> u32

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.saturating_add.method.slime` |

### `library.builtin.u64.saturating_add.method` — u64.saturating_add(self, rhs: u64) -> u64

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.saturating_add.method.slime` |

### `library.builtin.usize.saturating_add.method` — usize.saturating_add(self, rhs: usize) -> usize

Saturating addition clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.saturating_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.saturating_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.saturating_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.saturating_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.saturating_add.method.slime` |

### `library.builtin.i8.saturating_sub.method` — i8.saturating_sub(self, rhs: i8) -> i8

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.saturating_sub.method.slime` |

### `library.builtin.i16.saturating_sub.method` — i16.saturating_sub(self, rhs: i16) -> i16

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.saturating_sub.method.slime` |

### `library.builtin.i32.saturating_sub.method` — i32.saturating_sub(self, rhs: i32) -> i32

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.saturating_sub.method.slime` |

### `library.builtin.i64.saturating_sub.method` — i64.saturating_sub(self, rhs: i64) -> i64

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.saturating_sub.method.slime` |

### `library.builtin.isize.saturating_sub.method` — isize.saturating_sub(self, rhs: isize) -> isize

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.saturating_sub.method.slime` |

### `library.builtin.u8.saturating_sub.method` — u8.saturating_sub(self, rhs: u8) -> u8

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.saturating_sub.method.slime` |

### `library.builtin.u16.saturating_sub.method` — u16.saturating_sub(self, rhs: u16) -> u16

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.saturating_sub.method.slime` |

### `library.builtin.u32.saturating_sub.method` — u32.saturating_sub(self, rhs: u32) -> u32

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.saturating_sub.method.slime` |

### `library.builtin.u64.saturating_sub.method` — u64.saturating_sub(self, rhs: u64) -> u64

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.saturating_sub.method.slime` |

### `library.builtin.usize.saturating_sub.method` — usize.saturating_sub(self, rhs: usize) -> usize

Saturating subtraction clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.saturating_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.saturating_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.saturating_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.saturating_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.saturating_sub.method.slime` |

### `library.builtin.i8.saturating_mul.method` — i8.saturating_mul(self, rhs: i8) -> i8

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.saturating_mul.method.slime` |

### `library.builtin.i16.saturating_mul.method` — i16.saturating_mul(self, rhs: i16) -> i16

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.saturating_mul.method.slime` |

### `library.builtin.i32.saturating_mul.method` — i32.saturating_mul(self, rhs: i32) -> i32

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.saturating_mul.method.slime` |

### `library.builtin.i64.saturating_mul.method` — i64.saturating_mul(self, rhs: i64) -> i64

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.saturating_mul.method.slime` |

### `library.builtin.isize.saturating_mul.method` — isize.saturating_mul(self, rhs: isize) -> isize

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.saturating_mul.method.slime` |

### `library.builtin.u8.saturating_mul.method` — u8.saturating_mul(self, rhs: u8) -> u8

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.saturating_mul.method.slime` |

### `library.builtin.u16.saturating_mul.method` — u16.saturating_mul(self, rhs: u16) -> u16

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.saturating_mul.method.slime` |

### `library.builtin.u32.saturating_mul.method` — u32.saturating_mul(self, rhs: u32) -> u32

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.saturating_mul.method.slime` |

### `library.builtin.u64.saturating_mul.method` — u64.saturating_mul(self, rhs: u64) -> u64

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.saturating_mul.method.slime` |

### `library.builtin.usize.saturating_mul.method` — usize.saturating_mul(self, rhs: usize) -> usize

Saturating multiplication clamped to type bounds.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.saturating_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.saturating_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.saturating_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.saturating_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.saturating_mul.method.slime` |

### `library.builtin.i8.checked_add.method` — i8.checked_add(self, rhs: i8) -> Option<i8>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.checked_add.method.slime` |

### `library.builtin.i16.checked_add.method` — i16.checked_add(self, rhs: i16) -> Option<i16>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.checked_add.method.slime` |

### `library.builtin.i32.checked_add.method` — i32.checked_add(self, rhs: i32) -> Option<i32>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.checked_add.method.slime` |

### `library.builtin.i64.checked_add.method` — i64.checked_add(self, rhs: i64) -> Option<i64>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.checked_add.method.slime` |

### `library.builtin.isize.checked_add.method` — isize.checked_add(self, rhs: isize) -> Option<isize>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.checked_add.method.slime` |

### `library.builtin.u8.checked_add.method` — u8.checked_add(self, rhs: u8) -> Option<u8>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.checked_add.method.slime` |

### `library.builtin.u16.checked_add.method` — u16.checked_add(self, rhs: u16) -> Option<u16>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.checked_add.method.slime` |

### `library.builtin.u32.checked_add.method` — u32.checked_add(self, rhs: u32) -> Option<u32>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.checked_add.method.slime` |

### `library.builtin.u64.checked_add.method` — u64.checked_add(self, rhs: u64) -> Option<u64>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.checked_add.method.slime` |

### `library.builtin.usize.checked_add.method` — usize.checked_add(self, rhs: usize) -> Option<usize>

Checked addition returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.checked_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.checked_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.checked_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.checked_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.checked_add.method.slime` |

### `library.builtin.i8.checked_sub.method` — i8.checked_sub(self, rhs: i8) -> Option<i8>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.checked_sub.method.slime` |

### `library.builtin.i16.checked_sub.method` — i16.checked_sub(self, rhs: i16) -> Option<i16>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.checked_sub.method.slime` |

### `library.builtin.i32.checked_sub.method` — i32.checked_sub(self, rhs: i32) -> Option<i32>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.checked_sub.method.slime` |

### `library.builtin.i64.checked_sub.method` — i64.checked_sub(self, rhs: i64) -> Option<i64>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.checked_sub.method.slime` |

### `library.builtin.isize.checked_sub.method` — isize.checked_sub(self, rhs: isize) -> Option<isize>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.checked_sub.method.slime` |

### `library.builtin.u8.checked_sub.method` — u8.checked_sub(self, rhs: u8) -> Option<u8>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.checked_sub.method.slime` |

### `library.builtin.u16.checked_sub.method` — u16.checked_sub(self, rhs: u16) -> Option<u16>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.checked_sub.method.slime` |

### `library.builtin.u32.checked_sub.method` — u32.checked_sub(self, rhs: u32) -> Option<u32>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.checked_sub.method.slime` |

### `library.builtin.u64.checked_sub.method` — u64.checked_sub(self, rhs: u64) -> Option<u64>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.checked_sub.method.slime` |

### `library.builtin.usize.checked_sub.method` — usize.checked_sub(self, rhs: usize) -> Option<usize>

Checked subtraction returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.checked_sub.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.checked_sub.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.checked_sub.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.checked_sub.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.checked_sub.method.slime` |

### `library.builtin.i8.checked_mul.method` — i8.checked_mul(self, rhs: i8) -> Option<i8>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.checked_mul.method.slime` |

### `library.builtin.i16.checked_mul.method` — i16.checked_mul(self, rhs: i16) -> Option<i16>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.checked_mul.method.slime` |

### `library.builtin.i32.checked_mul.method` — i32.checked_mul(self, rhs: i32) -> Option<i32>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.checked_mul.method.slime` |

### `library.builtin.i64.checked_mul.method` — i64.checked_mul(self, rhs: i64) -> Option<i64>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.checked_mul.method.slime` |

### `library.builtin.isize.checked_mul.method` — isize.checked_mul(self, rhs: isize) -> Option<isize>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.checked_mul.method.slime` |

### `library.builtin.u8.checked_mul.method` — u8.checked_mul(self, rhs: u8) -> Option<u8>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.checked_mul.method.slime` |

### `library.builtin.u16.checked_mul.method` — u16.checked_mul(self, rhs: u16) -> Option<u16>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.checked_mul.method.slime` |

### `library.builtin.u32.checked_mul.method` — u32.checked_mul(self, rhs: u32) -> Option<u32>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.checked_mul.method.slime` |

### `library.builtin.u64.checked_mul.method` — u64.checked_mul(self, rhs: u64) -> Option<u64>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.checked_mul.method.slime` |

### `library.builtin.usize.checked_mul.method` — usize.checked_mul(self, rhs: usize) -> Option<usize>

Checked multiplication returning None on overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.checked_mul.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.checked_mul.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.checked_mul.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.checked_mul.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.checked_mul.method.slime` |

### `library.builtin.i8.checked_div.method` — i8.checked_div(self, rhs: i8) -> Option<i8>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.checked_div.method.slime` |

### `library.builtin.i16.checked_div.method` — i16.checked_div(self, rhs: i16) -> Option<i16>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.checked_div.method.slime` |

### `library.builtin.i32.checked_div.method` — i32.checked_div(self, rhs: i32) -> Option<i32>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.checked_div.method.slime` |

### `library.builtin.i64.checked_div.method` — i64.checked_div(self, rhs: i64) -> Option<i64>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.checked_div.method.slime` |

### `library.builtin.isize.checked_div.method` — isize.checked_div(self, rhs: isize) -> Option<isize>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.checked_div.method.slime` |

### `library.builtin.u8.checked_div.method` — u8.checked_div(self, rhs: u8) -> Option<u8>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.checked_div.method.slime` |

### `library.builtin.u16.checked_div.method` — u16.checked_div(self, rhs: u16) -> Option<u16>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.checked_div.method.slime` |

### `library.builtin.u32.checked_div.method` — u32.checked_div(self, rhs: u32) -> Option<u32>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.checked_div.method.slime` |

### `library.builtin.u64.checked_div.method` — u64.checked_div(self, rhs: u64) -> Option<u64>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.checked_div.method.slime` |

### `library.builtin.usize.checked_div.method` — usize.checked_div(self, rhs: usize) -> Option<usize>

Checked division returning None on divide-by-zero or overflow.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.checked_div.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.checked_div.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.checked_div.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.checked_div.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.checked_div.method.slime` |

### `library.builtin.i8.checked_rem.method` — i8.checked_rem(self, rhs: i8) -> Option<i8>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.checked_rem.method.slime` |

### `library.builtin.i16.checked_rem.method` — i16.checked_rem(self, rhs: i16) -> Option<i16>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.checked_rem.method.slime` |

### `library.builtin.i32.checked_rem.method` — i32.checked_rem(self, rhs: i32) -> Option<i32>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.checked_rem.method.slime` |

### `library.builtin.i64.checked_rem.method` — i64.checked_rem(self, rhs: i64) -> Option<i64>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.checked_rem.method.slime` |

### `library.builtin.isize.checked_rem.method` — isize.checked_rem(self, rhs: isize) -> Option<isize>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.checked_rem.method.slime` |

### `library.builtin.u8.checked_rem.method` — u8.checked_rem(self, rhs: u8) -> Option<u8>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.checked_rem.method.slime` |

### `library.builtin.u16.checked_rem.method` — u16.checked_rem(self, rhs: u16) -> Option<u16>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.checked_rem.method.slime` |

### `library.builtin.u32.checked_rem.method` — u32.checked_rem(self, rhs: u32) -> Option<u32>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.checked_rem.method.slime` |

### `library.builtin.u64.checked_rem.method` — u64.checked_rem(self, rhs: u64) -> Option<u64>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.checked_rem.method.slime` |

### `library.builtin.usize.checked_rem.method` — usize.checked_rem(self, rhs: usize) -> Option<usize>

Checked remainder returning None on divide-by-zero.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.checked_rem.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.checked_rem.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.checked_rem.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.checked_rem.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.checked_rem.method.slime` |

### `library.builtin.i8.pow.method` — i8.pow(self, exp: u32) -> i8

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.pow.method.slime` |

### `library.builtin.i16.pow.method` — i16.pow(self, exp: u32) -> i16

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.pow.method.slime` |

### `library.builtin.i32.pow.method` — i32.pow(self, exp: u32) -> i32

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.pow.method.slime` |

### `library.builtin.i64.pow.method` — i64.pow(self, exp: u32) -> i64

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.pow.method.slime` |

### `library.builtin.isize.pow.method` — isize.pow(self, exp: u32) -> isize

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.pow.method.slime` |

### `library.builtin.u8.pow.method` — u8.pow(self, exp: u32) -> u8

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.pow.method.slime` |

### `library.builtin.u16.pow.method` — u16.pow(self, exp: u32) -> u16

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.pow.method.slime` |

### `library.builtin.u32.pow.method` — u32.pow(self, exp: u32) -> u32

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.pow.method.slime` |

### `library.builtin.u64.pow.method` — u64.pow(self, exp: u32) -> u64

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.pow.method.slime` |

### `library.builtin.usize.pow.method` — usize.pow(self, exp: u32) -> usize

Raises integer self to power exp with checked multiplication.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.pow.method.slime` |

### `library.builtin.i8.count_ones.method` — i8.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.count_ones.method.slime` |

### `library.builtin.i16.count_ones.method` — i16.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.count_ones.method.slime` |

### `library.builtin.i32.count_ones.method` — i32.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.count_ones.method.slime` |

### `library.builtin.i64.count_ones.method` — i64.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.count_ones.method.slime` |

### `library.builtin.isize.count_ones.method` — isize.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.count_ones.method.slime` |

### `library.builtin.u8.count_ones.method` — u8.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.count_ones.method.slime` |

### `library.builtin.u16.count_ones.method` — u16.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.count_ones.method.slime` |

### `library.builtin.u32.count_ones.method` — u32.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.count_ones.method.slime` |

### `library.builtin.u64.count_ones.method` — u64.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.count_ones.method.slime` |

### `library.builtin.usize.count_ones.method` — usize.count_ones(self) -> u32

Counts set bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.count_ones.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.count_ones.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.count_ones.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.count_ones.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.count_ones.method.slime` |

### `library.builtin.i8.leading_zeros.method` — i8.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.leading_zeros.method.slime` |

### `library.builtin.i16.leading_zeros.method` — i16.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.leading_zeros.method.slime` |

### `library.builtin.i32.leading_zeros.method` — i32.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.leading_zeros.method.slime` |

### `library.builtin.i64.leading_zeros.method` — i64.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.leading_zeros.method.slime` |

### `library.builtin.isize.leading_zeros.method` — isize.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.leading_zeros.method.slime` |

### `library.builtin.u8.leading_zeros.method` — u8.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.leading_zeros.method.slime` |

### `library.builtin.u16.leading_zeros.method` — u16.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.leading_zeros.method.slime` |

### `library.builtin.u32.leading_zeros.method` — u32.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.leading_zeros.method.slime` |

### `library.builtin.u64.leading_zeros.method` — u64.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.leading_zeros.method.slime` |

### `library.builtin.usize.leading_zeros.method` — usize.leading_zeros(self) -> u32

Counts leading zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.leading_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.leading_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.leading_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.leading_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.leading_zeros.method.slime` |

### `library.builtin.i8.trailing_zeros.method` — i8.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.trailing_zeros.method.slime` |

### `library.builtin.i16.trailing_zeros.method` — i16.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.trailing_zeros.method.slime` |

### `library.builtin.i32.trailing_zeros.method` — i32.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.trailing_zeros.method.slime` |

### `library.builtin.i64.trailing_zeros.method` — i64.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.trailing_zeros.method.slime` |

### `library.builtin.isize.trailing_zeros.method` — isize.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.trailing_zeros.method.slime` |

### `library.builtin.u8.trailing_zeros.method` — u8.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.trailing_zeros.method.slime` |

### `library.builtin.u16.trailing_zeros.method` — u16.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.trailing_zeros.method.slime` |

### `library.builtin.u32.trailing_zeros.method` — u32.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.trailing_zeros.method.slime` |

### `library.builtin.u64.trailing_zeros.method` — u64.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.trailing_zeros.method.slime` |

### `library.builtin.usize.trailing_zeros.method` — usize.trailing_zeros(self) -> u32

Counts trailing zero bits.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.trailing_zeros.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.trailing_zeros.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.trailing_zeros.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.trailing_zeros.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.trailing_zeros.method.slime` |

### `library.builtin.i8.rotate_left.method` — i8.rotate_left(self, bits: u32) -> i8

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.rotate_left.method.slime` |

### `library.builtin.i16.rotate_left.method` — i16.rotate_left(self, bits: u32) -> i16

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.rotate_left.method.slime` |

### `library.builtin.i32.rotate_left.method` — i32.rotate_left(self, bits: u32) -> i32

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.rotate_left.method.slime` |

### `library.builtin.i64.rotate_left.method` — i64.rotate_left(self, bits: u32) -> i64

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.rotate_left.method.slime` |

### `library.builtin.isize.rotate_left.method` — isize.rotate_left(self, bits: u32) -> isize

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.rotate_left.method.slime` |

### `library.builtin.u8.rotate_left.method` — u8.rotate_left(self, bits: u32) -> u8

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.rotate_left.method.slime` |

### `library.builtin.u16.rotate_left.method` — u16.rotate_left(self, bits: u32) -> u16

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.rotate_left.method.slime` |

### `library.builtin.u32.rotate_left.method` — u32.rotate_left(self, bits: u32) -> u32

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.rotate_left.method.slime` |

### `library.builtin.u64.rotate_left.method` — u64.rotate_left(self, bits: u32) -> u64

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.rotate_left.method.slime` |

### `library.builtin.usize.rotate_left.method` — usize.rotate_left(self, bits: u32) -> usize

Bitwise left rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.rotate_left.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.rotate_left.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.rotate_left.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.rotate_left.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.rotate_left.method.slime` |

### `library.builtin.i8.rotate_right.method` — i8.rotate_right(self, bits: u32) -> i8

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.rotate_right.method.slime` |

### `library.builtin.i16.rotate_right.method` — i16.rotate_right(self, bits: u32) -> i16

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.rotate_right.method.slime` |

### `library.builtin.i32.rotate_right.method` — i32.rotate_right(self, bits: u32) -> i32

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.rotate_right.method.slime` |

### `library.builtin.i64.rotate_right.method` — i64.rotate_right(self, bits: u32) -> i64

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.rotate_right.method.slime` |

### `library.builtin.isize.rotate_right.method` — isize.rotate_right(self, bits: u32) -> isize

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.rotate_right.method.slime` |

### `library.builtin.u8.rotate_right.method` — u8.rotate_right(self, bits: u32) -> u8

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.rotate_right.method.slime` |

### `library.builtin.u16.rotate_right.method` — u16.rotate_right(self, bits: u32) -> u16

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.rotate_right.method.slime` |

### `library.builtin.u32.rotate_right.method` — u32.rotate_right(self, bits: u32) -> u32

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.rotate_right.method.slime` |

### `library.builtin.u64.rotate_right.method` — u64.rotate_right(self, bits: u32) -> u64

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.rotate_right.method.slime` |

### `library.builtin.usize.rotate_right.method` — usize.rotate_right(self, bits: u32) -> usize

Bitwise right rotation.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.rotate_right.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.rotate_right.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.rotate_right.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.rotate_right.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.rotate_right.method.slime` |

### `library.builtin.i8.to_i8.method` — i8.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_i8.method.slime` |

### `library.builtin.i16.to_i8.method` — i16.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_i8.method.slime` |

### `library.builtin.i32.to_i8.method` — i32.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_i8.method.slime` |

### `library.builtin.i64.to_i8.method` — i64.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_i8.method.slime` |

### `library.builtin.isize.to_i8.method` — isize.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_i8.method.slime` |

### `library.builtin.u8.to_i8.method` — u8.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_i8.method.slime` |

### `library.builtin.u16.to_i8.method` — u16.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_i8.method.slime` |

### `library.builtin.u32.to_i8.method` — u32.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_i8.method.slime` |

### `library.builtin.u64.to_i8.method` — u64.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_i8.method.slime` |

### `library.builtin.usize.to_i8.method` — usize.to_i8(self) -> i8

Checked cast to i8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_i8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_i8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_i8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_i8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_i8.method.slime` |

### `library.builtin.i8.to_i16.method` — i8.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_i16.method.slime` |

### `library.builtin.i16.to_i16.method` — i16.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_i16.method.slime` |

### `library.builtin.i32.to_i16.method` — i32.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_i16.method.slime` |

### `library.builtin.i64.to_i16.method` — i64.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_i16.method.slime` |

### `library.builtin.isize.to_i16.method` — isize.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_i16.method.slime` |

### `library.builtin.u8.to_i16.method` — u8.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_i16.method.slime` |

### `library.builtin.u16.to_i16.method` — u16.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_i16.method.slime` |

### `library.builtin.u32.to_i16.method` — u32.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_i16.method.slime` |

### `library.builtin.u64.to_i16.method` — u64.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_i16.method.slime` |

### `library.builtin.usize.to_i16.method` — usize.to_i16(self) -> i16

Checked cast to i16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_i16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_i16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_i16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_i16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_i16.method.slime` |

### `library.builtin.i8.to_i32.method` — i8.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_i32.method.slime` |

### `library.builtin.i16.to_i32.method` — i16.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_i32.method.slime` |

### `library.builtin.i32.to_i32.method` — i32.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_i32.method.slime` |

### `library.builtin.i64.to_i32.method` — i64.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_i32.method.slime` |

### `library.builtin.isize.to_i32.method` — isize.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_i32.method.slime` |

### `library.builtin.u8.to_i32.method` — u8.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_i32.method.slime` |

### `library.builtin.u16.to_i32.method` — u16.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_i32.method.slime` |

### `library.builtin.u32.to_i32.method` — u32.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_i32.method.slime` |

### `library.builtin.u64.to_i32.method` — u64.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_i32.method.slime` |

### `library.builtin.usize.to_i32.method` — usize.to_i32(self) -> i32

Checked cast to i32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_i32.method.slime` |

### `library.builtin.i8.to_i64.method` — i8.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_i64.method.slime` |

### `library.builtin.i16.to_i64.method` — i16.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_i64.method.slime` |

### `library.builtin.i32.to_i64.method` — i32.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_i64.method.slime` |

### `library.builtin.i64.to_i64.method` — i64.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_i64.method.slime` |

### `library.builtin.isize.to_i64.method` — isize.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_i64.method.slime` |

### `library.builtin.u8.to_i64.method` — u8.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_i64.method.slime` |

### `library.builtin.u16.to_i64.method` — u16.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_i64.method.slime` |

### `library.builtin.u32.to_i64.method` — u32.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_i64.method.slime` |

### `library.builtin.u64.to_i64.method` — u64.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_i64.method.slime` |

### `library.builtin.usize.to_i64.method` — usize.to_i64(self) -> i64

Checked cast to i64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_i64.method.slime` |

### `library.builtin.i8.to_isize.method` — i8.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_isize.method.slime` |

### `library.builtin.i16.to_isize.method` — i16.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_isize.method.slime` |

### `library.builtin.i32.to_isize.method` — i32.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_isize.method.slime` |

### `library.builtin.i64.to_isize.method` — i64.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_isize.method.slime` |

### `library.builtin.isize.to_isize.method` — isize.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_isize.method.slime` |

### `library.builtin.u8.to_isize.method` — u8.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_isize.method.slime` |

### `library.builtin.u16.to_isize.method` — u16.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_isize.method.slime` |

### `library.builtin.u32.to_isize.method` — u32.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_isize.method.slime` |

### `library.builtin.u64.to_isize.method` — u64.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_isize.method.slime` |

### `library.builtin.usize.to_isize.method` — usize.to_isize(self) -> isize

Checked cast to isize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_isize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_isize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_isize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_isize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_isize.method.slime` |

### `library.builtin.i8.to_u8.method` — i8.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_u8.method.slime` |

### `library.builtin.i16.to_u8.method` — i16.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_u8.method.slime` |

### `library.builtin.i32.to_u8.method` — i32.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_u8.method.slime` |

### `library.builtin.i64.to_u8.method` — i64.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_u8.method.slime` |

### `library.builtin.isize.to_u8.method` — isize.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_u8.method.slime` |

### `library.builtin.u8.to_u8.method` — u8.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_u8.method.slime` |

### `library.builtin.u16.to_u8.method` — u16.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_u8.method.slime` |

### `library.builtin.u32.to_u8.method` — u32.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_u8.method.slime` |

### `library.builtin.u64.to_u8.method` — u64.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_u8.method.slime` |

### `library.builtin.usize.to_u8.method` — usize.to_u8(self) -> u8

Checked cast to u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_u8.method.slime` |

### `library.builtin.i8.to_u16.method` — i8.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_u16.method.slime` |

### `library.builtin.i16.to_u16.method` — i16.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_u16.method.slime` |

### `library.builtin.i32.to_u16.method` — i32.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_u16.method.slime` |

### `library.builtin.i64.to_u16.method` — i64.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_u16.method.slime` |

### `library.builtin.isize.to_u16.method` — isize.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_u16.method.slime` |

### `library.builtin.u8.to_u16.method` — u8.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_u16.method.slime` |

### `library.builtin.u16.to_u16.method` — u16.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_u16.method.slime` |

### `library.builtin.u32.to_u16.method` — u32.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_u16.method.slime` |

### `library.builtin.u64.to_u16.method` — u64.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_u16.method.slime` |

### `library.builtin.usize.to_u16.method` — usize.to_u16(self) -> u16

Checked cast to u16.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_u16.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_u16.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_u16.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_u16.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_u16.method.slime` |

### `library.builtin.i8.to_u32.method` — i8.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_u32.method.slime` |

### `library.builtin.i16.to_u32.method` — i16.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_u32.method.slime` |

### `library.builtin.i32.to_u32.method` — i32.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_u32.method.slime` |

### `library.builtin.i64.to_u32.method` — i64.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_u32.method.slime` |

### `library.builtin.isize.to_u32.method` — isize.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_u32.method.slime` |

### `library.builtin.u8.to_u32.method` — u8.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_u32.method.slime` |

### `library.builtin.u16.to_u32.method` — u16.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_u32.method.slime` |

### `library.builtin.u32.to_u32.method` — u32.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_u32.method.slime` |

### `library.builtin.u64.to_u32.method` — u64.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_u32.method.slime` |

### `library.builtin.usize.to_u32.method` — usize.to_u32(self) -> u32

Checked cast to u32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_u32.method.slime` |

### `library.builtin.i8.to_u64.method` — i8.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_u64.method.slime` |

### `library.builtin.i16.to_u64.method` — i16.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_u64.method.slime` |

### `library.builtin.i32.to_u64.method` — i32.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_u64.method.slime` |

### `library.builtin.i64.to_u64.method` — i64.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_u64.method.slime` |

### `library.builtin.isize.to_u64.method` — isize.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_u64.method.slime` |

### `library.builtin.u8.to_u64.method` — u8.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_u64.method.slime` |

### `library.builtin.u16.to_u64.method` — u16.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_u64.method.slime` |

### `library.builtin.u32.to_u64.method` — u32.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_u64.method.slime` |

### `library.builtin.u64.to_u64.method` — u64.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_u64.method.slime` |

### `library.builtin.usize.to_u64.method` — usize.to_u64(self) -> u64

Checked cast to u64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_u64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_u64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_u64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_u64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_u64.method.slime` |

### `library.builtin.i8.to_usize.method` — i8.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.to_usize.method.slime` |

### `library.builtin.i16.to_usize.method` — i16.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.to_usize.method.slime` |

### `library.builtin.i32.to_usize.method` — i32.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_usize.method.slime` |

### `library.builtin.i64.to_usize.method` — i64.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_usize.method.slime` |

### `library.builtin.isize.to_usize.method` — isize.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.to_usize.method.slime` |

### `library.builtin.u8.to_usize.method` — u8.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.to_usize.method.slime` |

### `library.builtin.u16.to_usize.method` — u16.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.to_usize.method.slime` |

### `library.builtin.u32.to_usize.method` — u32.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_usize.method.slime` |

### `library.builtin.u64.to_usize.method` — u64.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_usize.method.slime` |

### `library.builtin.usize.to_usize.method` — usize.to_usize(self) -> usize

Checked cast to usize.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.to_usize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.to_usize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.to_usize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.to_usize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.to_usize.method.slime` |

### `library.builtin.i32.to_f32.method` — i32.to_f32(self) -> f32

Converts integer to f32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_f32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_f32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_f32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_f32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_f32.method.slime` |

### `library.builtin.i64.to_f32.method` — i64.to_f32(self) -> f32

Converts integer to f32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_f32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_f32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_f32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_f32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_f32.method.slime` |

### `library.builtin.u32.to_f32.method` — u32.to_f32(self) -> f32

Converts integer to f32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_f32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_f32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_f32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_f32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_f32.method.slime` |

### `library.builtin.u64.to_f32.method` — u64.to_f32(self) -> f32

Converts integer to f32.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_f32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_f32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_f32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_f32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_f32.method.slime` |

### `library.builtin.i32.to_f64.method` — i32.to_f64(self) -> f64

Converts integer to f64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.to_f64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.to_f64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.to_f64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.to_f64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.to_f64.method.slime` |

### `library.builtin.i64.to_f64.method` — i64.to_f64(self) -> f64

Converts integer to f64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.to_f64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.to_f64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.to_f64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.to_f64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.to_f64.method.slime` |

### `library.builtin.u32.to_f64.method` — u32.to_f64(self) -> f64

Converts integer to f64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.to_f64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.to_f64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.to_f64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.to_f64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.to_f64.method.slime` |

### `library.builtin.u64.to_f64.method` — u64.to_f64(self) -> f64

Converts integer to f64.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.to_f64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.to_f64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.to_f64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.to_f64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.to_f64.method.slime` |

### `library.builtin.i8.clamp_u8.method` — i8.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.clamp_u8.method.slime` |

### `library.builtin.i16.clamp_u8.method` — i16.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.clamp_u8.method.slime` |

### `library.builtin.i32.clamp_u8.method` — i32.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.clamp_u8.method.slime` |

### `library.builtin.i64.clamp_u8.method` — i64.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.clamp_u8.method.slime` |

### `library.builtin.isize.clamp_u8.method` — isize.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.clamp_u8.method.slime` |

### `library.builtin.u8.clamp_u8.method` — u8.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.clamp_u8.method.slime` |

### `library.builtin.u16.clamp_u8.method` — u16.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.clamp_u8.method.slime` |

### `library.builtin.u32.clamp_u8.method` — u32.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.clamp_u8.method.slime` |

### `library.builtin.u64.clamp_u8.method` — u64.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.clamp_u8.method.slime` |

### `library.builtin.usize.clamp_u8.method` — usize.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.clamp_u8.method.slime` |

### `library.builtin.f32.clamp_u8.method` — f32.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.clamp_u8.method.slime` |

### `library.builtin.f64.clamp_u8.method` — f64.clamp_u8(self) -> u8

Clamps numeric value to [0, 255] as u8.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.clamp_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.clamp_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.clamp_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.clamp_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.clamp_u8.method.slime` |

### `library.builtin.i8.wrap_u8.method` — i8.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i8.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i8.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i8.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i8.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i8.wrap_u8.method.slime` |

### `library.builtin.i16.wrap_u8.method` — i16.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i16.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i16.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i16.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i16.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i16.wrap_u8.method.slime` |

### `library.builtin.i32.wrap_u8.method` — i32.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i32.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i32.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i32.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i32.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i32.wrap_u8.method.slime` |

### `library.builtin.i64.wrap_u8.method` — i64.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.i64.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__i64.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__i64.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__i64.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__i64.wrap_u8.method.slime` |

### `library.builtin.isize.wrap_u8.method` — isize.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.isize.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__isize.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__isize.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__isize.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__isize.wrap_u8.method.slime` |

### `library.builtin.u8.wrap_u8.method` — u8.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u8.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u8.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u8.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u8.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u8.wrap_u8.method.slime` |

### `library.builtin.u16.wrap_u8.method` — u16.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u16.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u16.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u16.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u16.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u16.wrap_u8.method.slime` |

### `library.builtin.u32.wrap_u8.method` — u32.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u32.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u32.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u32.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u32.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u32.wrap_u8.method.slime` |

### `library.builtin.u64.wrap_u8.method` — u64.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.u64.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__u64.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__u64.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__u64.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__u64.wrap_u8.method.slime` |

### `library.builtin.usize.wrap_u8.method` — usize.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.3`.
Contract: `contracts/v007_ops.toml#builtins.usize.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__usize.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__usize.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__usize.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__usize.wrap_u8.method.slime` |

### `library.builtin.f32.wrap_u8.method` — f32.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.wrap_u8.method.slime` |

### `library.builtin.f64.wrap_u8.method` — f64.wrap_u8(self) -> u8

Wraps numeric value modulo 256 as u8.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.wrap_u8.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.wrap_u8.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.wrap_u8.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.wrap_u8.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.wrap_u8.method.slime` |

### `library.builtin.f32.abs.method` — f32.abs(self) -> f32

Returns the absolute value.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.abs.method.slime` |

### `library.builtin.f64.abs.method` — f64.abs(self) -> f64

Returns the absolute value.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.abs.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.abs.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.abs.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.abs.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.abs.method.slime` |

### `library.builtin.f32.min.method` — f32.min(self, other: f32) -> f32

Returns the smaller float.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.min.method.slime` |

### `library.builtin.f64.min.method` — f64.min(self, other: f64) -> f64

Returns the smaller float.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.min.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.min.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.min.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.min.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.min.method.slime` |

### `library.builtin.f32.max.method` — f32.max(self, other: f32) -> f32

Returns the larger float.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.max.method.slime` |

### `library.builtin.f64.max.method` — f64.max(self, other: f64) -> f64

Returns the larger float.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.max.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.max.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.max.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.max.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.max.method.slime` |

### `library.builtin.f32.clamp.method` — f32.clamp(self, lo: f32, hi: f32) -> f32

Clamps float to [lo, hi].

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.clamp.method.slime` |

### `library.builtin.f64.clamp.method` — f64.clamp(self, lo: f64, hi: f64) -> f64

Clamps float to [lo, hi].

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.clamp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.clamp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.clamp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.clamp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.clamp.method.slime` |

### `library.builtin.f32.sqrt.method` — f32.sqrt(self) -> f32

Square root.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.sqrt.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.sqrt.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.sqrt.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.sqrt.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.sqrt.method.slime` |

### `library.builtin.f64.sqrt.method` — f64.sqrt(self) -> f64

Square root.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.sqrt.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.sqrt.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.sqrt.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.sqrt.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.sqrt.method.slime` |

### `library.builtin.f32.floor.method` — f32.floor(self) -> f32

Rounds down toward negative infinity.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.floor.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.floor.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.floor.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.floor.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.floor.method.slime` |

### `library.builtin.f64.floor.method` — f64.floor(self) -> f64

Rounds down toward negative infinity.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.floor.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.floor.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.floor.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.floor.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.floor.method.slime` |

### `library.builtin.f32.ceil.method` — f32.ceil(self) -> f32

Rounds up toward positive infinity.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.ceil.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.ceil.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.ceil.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.ceil.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.ceil.method.slime` |

### `library.builtin.f64.ceil.method` — f64.ceil(self) -> f64

Rounds up toward positive infinity.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.ceil.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.ceil.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.ceil.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.ceil.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.ceil.method.slime` |

### `library.builtin.f32.round.method` — f32.round(self) -> f32

Rounds to nearest integer.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.round.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.round.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.round.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.round.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.round.method.slime` |

### `library.builtin.f64.round.method` — f64.round(self) -> f64

Rounds to nearest integer.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.round.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.round.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.round.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.round.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.round.method.slime` |

### `library.builtin.f32.round_i32.method` — f32.round_i32(self) -> i32

Rounds to nearest i32 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.round_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.round_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.round_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.round_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.round_i32.method.slime` |

### `library.builtin.f64.round_i32.method` — f64.round_i32(self) -> i32

Rounds to nearest i32 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.round_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.round_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.round_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.round_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.round_i32.method.slime` |

### `library.builtin.f32.trunc_i32.method` — f32.trunc_i32(self) -> i32

Truncates toward zero into i32 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.trunc_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.trunc_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.trunc_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.trunc_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.trunc_i32.method.slime` |

### `library.builtin.f64.trunc_i32.method` — f64.trunc_i32(self) -> i32

Truncates toward zero into i32 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.trunc_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.trunc_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.trunc_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.trunc_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.trunc_i32.method.slime` |

### `library.builtin.f32.ceil_i32.method` — f32.ceil_i32(self) -> i32

Ceils toward positive infinity into i32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.ceil_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.ceil_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.ceil_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.ceil_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.ceil_i32.method.slime` |

### `library.builtin.f64.ceil_i32.method` — f64.ceil_i32(self) -> i32

Ceils toward positive infinity into i32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.ceil_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.ceil_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.ceil_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.ceil_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.ceil_i32.method.slime` |

### `library.builtin.f32.floor_i32.method` — f32.floor_i32(self) -> i32

Floors toward negative infinity into i32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.floor_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.floor_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.floor_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.floor_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.floor_i32.method.slime` |

### `library.builtin.f64.floor_i32.method` — f64.floor_i32(self) -> i32

Floors toward negative infinity into i32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.floor_i32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.floor_i32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.floor_i32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.floor_i32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.floor_i32.method.slime` |

### `library.builtin.f32.asin.method` — f32.asin(self) -> f32

Inverse sine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.asin.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.asin.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.asin.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.asin.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.asin.method.slime` |

### `library.builtin.f64.asin.method` — f64.asin(self) -> f64

Inverse sine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.asin.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.asin.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.asin.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.asin.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.asin.method.slime` |

### `library.builtin.f32.acos.method` — f32.acos(self) -> f32

Inverse cosine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.acos.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.acos.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.acos.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.acos.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.acos.method.slime` |

### `library.builtin.f64.acos.method` — f64.acos(self) -> f64

Inverse cosine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.acos.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.acos.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.acos.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.acos.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.acos.method.slime` |

### `library.builtin.f32.atan.method` — f32.atan(self) -> f32

Inverse tangent in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.atan.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.atan.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.atan.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.atan.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.atan.method.slime` |

### `library.builtin.f64.atan.method` — f64.atan(self) -> f64

Inverse tangent in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.atan.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.atan.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.atan.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.atan.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.atan.method.slime` |

### `library.builtin.f32.atan2.method` — f32.atan2(self, x: f32) -> f32

Four-quadrant inverse tangent atan2(self, x).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.atan2.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.atan2.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.atan2.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.atan2.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.atan2.method.slime` |

### `library.builtin.f64.atan2.method` — f64.atan2(self, x: f64) -> f64

Four-quadrant inverse tangent atan2(self, x).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.atan2.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.atan2.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.atan2.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.atan2.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.atan2.method.slime` |

### `library.builtin.f32.hypot.method` — f32.hypot(self, y: f32) -> f32

Overflow-safe Euclidean norm sqrt(self^2 + y^2).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.hypot.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.hypot.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.hypot.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.hypot.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.hypot.method.slime` |

### `library.builtin.f64.hypot.method` — f64.hypot(self, y: f64) -> f64

Overflow-safe Euclidean norm sqrt(self^2 + y^2).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.hypot.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.hypot.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.hypot.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.hypot.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.hypot.method.slime` |

### `library.builtin.f32.fract.method` — f32.fract(self) -> f32

Fractional part self - floor(self).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.fract.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.fract.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.fract.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.fract.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.fract.method.slime` |

### `library.builtin.f64.fract.method` — f64.fract(self) -> f64

Fractional part self - floor(self).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.fract.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.fract.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.fract.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.fract.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.fract.method.slime` |

### `library.builtin.f32.trunc_i64.method` — f32.trunc_i64(self) -> i64

Truncates toward zero into i64 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.trunc_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.trunc_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.trunc_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.trunc_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.trunc_i64.method.slime` |

### `library.builtin.f64.trunc_i64.method` — f64.trunc_i64(self) -> i64

Truncates toward zero into i64 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.trunc_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.trunc_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.trunc_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.trunc_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.trunc_i64.method.slime` |

### `library.builtin.f32.to_i64.method` — f32.to_i64(self) -> i64

Truncates toward zero into i64 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.to_i64.method.slime` |

### `library.builtin.f64.to_i64.method` — f64.to_i64(self) -> i64

Truncates toward zero into i64 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.to_i64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.to_i64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.to_i64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.to_i64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.to_i64.method.slime` |

### `library.builtin.f32.to_u32.method` — f32.to_u32(self) -> u32

Truncates toward zero into u32 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.to_u32.method.slime` |

### `library.builtin.f64.to_u32.method` — f64.to_u32(self) -> u32

Truncates toward zero into u32 with range checking.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.to_u32.method.slime` |

### `library.builtin.f32.to_f32.method` — f32.to_f32(self) -> f32

Converts float to f32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.to_f32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.to_f32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.to_f32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.to_f32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.to_f32.method.slime` |

### `library.builtin.f64.to_f32.method` — f64.to_f32(self) -> f32

Converts float to f32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.to_f32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.to_f32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.to_f32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.to_f32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.to_f32.method.slime` |

### `library.builtin.f32.to_f64.method` — f32.to_f64(self) -> f64

Converts float to f64.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.to_f64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.to_f64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.to_f64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.to_f64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.to_f64.method.slime` |

### `library.builtin.f64.to_f64.method` — f64.to_f64(self) -> f64

Converts float to f64.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.to_f64.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.to_f64.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.to_f64.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.to_f64.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.to_f64.method.slime` |

### `library.builtin.f32.sin.method` — f32.sin(self) -> f32

Sine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.sin.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.sin.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.sin.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.sin.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.sin.method.slime` |

### `library.builtin.f64.sin.method` — f64.sin(self) -> f64

Sine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.sin.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.sin.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.sin.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.sin.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.sin.method.slime` |

### `library.builtin.f32.cos.method` — f32.cos(self) -> f32

Cosine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.cos.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.cos.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.cos.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.cos.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.cos.method.slime` |

### `library.builtin.f64.cos.method` — f64.cos(self) -> f64

Cosine in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.cos.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.cos.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.cos.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.cos.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.cos.method.slime` |

### `library.builtin.f32.tan.method` — f32.tan(self) -> f32

Tangent in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.tan.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.tan.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.tan.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.tan.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.tan.method.slime` |

### `library.builtin.f64.tan.method` — f64.tan(self) -> f64

Tangent in radians.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.tan.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.tan.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.tan.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.tan.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.tan.method.slime` |

### `library.builtin.f32.exp.method` — f32.exp(self) -> f32

Natural exponential e^x.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.exp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.exp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.exp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.exp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.exp.method.slime` |

### `library.builtin.f64.exp.method` — f64.exp(self) -> f64

Natural exponential e^x.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.exp.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.exp.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.exp.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.exp.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.exp.method.slime` |

### `library.builtin.f32.log.method` — f32.log(self) -> f32

Natural logarithm ln(x).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.log.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.log.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.log.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.log.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.log.method.slime` |

### `library.builtin.f64.log.method` — f64.log(self) -> f64

Natural logarithm ln(x).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.log.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.log.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.log.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.log.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.log.method.slime` |

### `library.builtin.f32.log2.method` — f32.log2(self) -> f32

Base-2 logarithm.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.log2.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.log2.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.log2.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.log2.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.log2.method.slime` |

### `library.builtin.f64.log2.method` — f64.log2(self) -> f64

Base-2 logarithm.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.log2.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.log2.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.log2.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.log2.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.log2.method.slime` |

### `library.builtin.f32.pow.method` — f32.pow(self, exp: f32) -> f32

Raises self to power exp.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.pow.method.slime` |

### `library.builtin.f64.pow.method` — f64.pow(self, exp: f64) -> f64

Raises self to power exp.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.pow.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.pow.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.pow.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.pow.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.pow.method.slime` |

### `library.builtin.f32.to_bits.method` — f32.to_bits(self) -> u32

Reinterprets f32 bits as u32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.to_bits.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.to_bits.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.to_bits.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.to_bits.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.to_bits.method.slime` |

### `library.builtin.f64.to_bits.method` — f64.to_bits(self) -> u64

Reinterprets f64 bits as u64.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.to_bits.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.to_bits.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.to_bits.method.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.to_bits.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.to_bits.method.slime` |

### `library.builtin.f32.from_bits.static` — f32.from_bits(bits: u32) -> f32

Reinterprets u32 bits as f32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f32.from_bits.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f32.from_bits.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__f32.from_bits.static.slime` |
| native | `works` | `conformance/cases/library/builtin__f32.from_bits.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f32.from_bits.static.slime` |

### `library.builtin.f64.from_bits.static` — f64.from_bits(bits: u64) -> f64

Reinterprets u64 bits as f64.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.f64.from_bits.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__f64.from_bits.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__f64.from_bits.static.slime` |
| native | `works` | `conformance/cases/library/builtin__f64.from_bits.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__f64.from_bits.static.slime` |

### `library.builtin.bool.to_u32.method` — bool.to_u32(self) -> u32

Converts false to 0u32 and true to 1u32.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.bool.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__bool.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__bool.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__bool.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__bool.to_u32.method.slime` |

### `library.builtin.char.to_u32.method` — char.to_u32(self) -> u32

Returns the Unicode scalar code point.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.char.to_u32.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__char.to_u32.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__char.to_u32.method.slime` |
| native | `works` | `conformance/cases/library/builtin__char.to_u32.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__char.to_u32.method.slime` |

### `library.builtin.vec2.len.method` — vec2.len(self) -> f32

Euclidean length.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec2.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec2.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec2.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec2.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec2.len.method.slime` |

### `library.builtin.vec2.length.method` — vec2.length(self) -> f32

Euclidean length (alias for len).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec2.length.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec2.length.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec2.length.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec2.length.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec2.length.method.slime` |

### `library.builtin.vec3.length.method` — vec3.length(self) -> f32

Euclidean length (alias for len).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec3.length.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec3.length.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec3.length.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec3.length.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec3.length.method.slime` |

### `library.builtin.vec4.length.method` — vec4.length(self) -> f32

Euclidean length (alias for len).

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec4.length.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec4.length.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec4.length.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec4.length.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec4.length.method.slime` |

### `library.builtin.vec2.distance.method` — vec2.distance(self, other: vec2) -> f32

Euclidean distance between self and other.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec2.distance.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec2.distance.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec2.distance.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec2.distance.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec2.distance.method.slime` |

### `library.builtin.vec3.distance.method` — vec3.distance(self, other: vec3) -> f32

Euclidean distance between self and other.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec3.distance.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec3.distance.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec3.distance.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec3.distance.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec3.distance.method.slime` |

### `library.builtin.vec4.distance.method` — vec4.distance(self, other: vec4) -> f32

Euclidean distance between self and other.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec4.distance.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec4.distance.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec4.distance.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec4.distance.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec4.distance.method.slime` |

### `library.builtin.vec3.len.method` — vec3.len(self) -> f32

Euclidean length.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec3.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec3.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec3.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec3.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec3.len.method.slime` |

### `library.builtin.vec4.len.method` — vec4.len(self) -> f32

Euclidean length.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec4.len.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec4.len.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec4.len.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec4.len.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec4.len.method.slime` |

### `library.builtin.vec2.len_sq.method` — vec2.len_sq(self) -> f32

Squared Euclidean length.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec2.len_sq.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec2.len_sq.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec2.len_sq.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec2.len_sq.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec2.len_sq.method.slime` |

### `library.builtin.vec3.len_sq.method` — vec3.len_sq(self) -> f32

Squared Euclidean length.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec3.len_sq.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec3.len_sq.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec3.len_sq.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec3.len_sq.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec3.len_sq.method.slime` |

### `library.builtin.vec4.len_sq.method` — vec4.len_sq(self) -> f32

Squared Euclidean length.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec4.len_sq.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec4.len_sq.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec4.len_sq.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec4.len_sq.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec4.len_sq.method.slime` |

### `library.builtin.vec2.dot.method` — vec2.dot(self, other: vec2) -> f32

Dot product.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec2.dot.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec2.dot.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec2.dot.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec2.dot.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec2.dot.method.slime` |

### `library.builtin.vec3.dot.method` — vec3.dot(self, other: vec3) -> f32

Dot product.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec3.dot.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec3.dot.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec3.dot.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec3.dot.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec3.dot.method.slime` |

### `library.builtin.vec4.dot.method` — vec4.dot(self, other: vec4) -> f32

Dot product.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec4.dot.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec4.dot.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec4.dot.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec4.dot.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec4.dot.method.slime` |

### `library.builtin.vec2.normalize.method` — vec2.normalize(self) -> vec2

Returns a unit-length vector in the same direction.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec2.normalize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec2.normalize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec2.normalize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec2.normalize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec2.normalize.method.slime` |

### `library.builtin.vec3.normalize.method` — vec3.normalize(self) -> vec3

Returns a unit-length vector in the same direction.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec3.normalize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec3.normalize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec3.normalize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec3.normalize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec3.normalize.method.slime` |

### `library.builtin.vec4.normalize.method` — vec4.normalize(self) -> vec4

Returns a unit-length vector in the same direction.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.vec4.normalize.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__vec4.normalize.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__vec4.normalize.method.slime` |
| native | `works` | `conformance/cases/library/builtin__vec4.normalize.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__vec4.normalize.method.slime` |

### `library.builtin.mat2.identity.static` — mat2.identity() -> mat2

Constructs an identity matrix.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.mat2.identity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__mat2.identity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__mat2.identity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__mat2.identity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__mat2.identity.static.slime` |

### `library.builtin.mat3.identity.static` — mat3.identity() -> mat3

Constructs an identity matrix.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.mat3.identity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__mat3.identity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__mat3.identity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__mat3.identity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__mat3.identity.static.slime` |

### `library.builtin.mat4.identity.static` — mat4.identity() -> mat4

Constructs an identity matrix.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.mat4.identity.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__mat4.identity.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__mat4.identity.static.slime` |
| native | `works` | `conformance/cases/library/builtin__mat4.identity.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__mat4.identity.static.slime` |

### `library.builtin.mat2.from_cols.static` — mat2.from_cols(cols...) -> mat2

Constructs a matrix from column vectors.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.mat2.from_cols.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__mat2.from_cols.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__mat2.from_cols.static.slime` |
| native | `works` | `conformance/cases/library/builtin__mat2.from_cols.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__mat2.from_cols.static.slime` |

### `library.builtin.mat3.from_cols.static` — mat3.from_cols(cols...) -> mat3

Constructs a matrix from column vectors.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.mat3.from_cols.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__mat3.from_cols.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__mat3.from_cols.static.slime` |
| native | `works` | `conformance/cases/library/builtin__mat3.from_cols.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__mat3.from_cols.static.slime` |

### `library.builtin.mat4.from_cols.static` — mat4.from_cols(cols...) -> mat4

Constructs a matrix from column vectors.

Spec: `01#3.1`.
Contract: `contracts/v007_ops.toml#builtins.mat4.from_cols.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__mat4.from_cols.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__mat4.from_cols.static.slime` |
| native | `works` | `conformance/cases/library/builtin__mat4.from_cols.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__mat4.from_cols.static.slime` |

### `library.builtin.Range.step_by.method` — Range<T>.step_by(self, step: T) -> Range<T>

Steps through the range by stride.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Range.step_by.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Range.step_by.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Range.step_by.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Range.step_by.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Range.step_by.method.slime` |

### `library.builtin.Range.rev.method` — Range<T>.rev(self) -> Range<T>

Reverses iteration order over the range.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.Range.rev.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Range.rev.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Range.rev.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Range.rev.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Range.rev.method.slime` |

### `library.builtin.Iter.filter.method` — Iter<T>.filter(self, pred: Fn(T) -> bool) -> Iter<T>

Keeps elements matching pred.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.filter.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.filter.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.filter.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.filter.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.filter.method.slime` |

### `library.builtin.Iter.map.method` — Iter<T>.map(self, f: Fn(T) -> U) -> Iter<U>

Transforms each element with f.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.map.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.map.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.map.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.map.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.map.method.slime` |

### `library.builtin.Iter.fold.method` — Iter<T>.fold(self, init: U, f: Fn(U, T) -> U) -> U

Reduces elements from left to right starting at init.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.fold.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.fold.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.fold.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.fold.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.fold.method.slime` |

### `library.builtin.Iter.sum.method` — Iter<T>.sum(self) -> T

Sums all numeric elements.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.sum.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.sum.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.sum.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.sum.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.sum.method.slime` |

### `library.builtin.Iter.count.method` — Iter<T>.count(self) -> usize

Counts yielded elements.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.count.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.count.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.count.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.count.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.count.method.slime` |

### `library.builtin.Iter.any.method` — Iter<T>.any(self, pred: Fn(T) -> bool) -> bool

Returns true if any element satisfies pred.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.any.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.any.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.any.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.any.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.any.method.slime` |

### `library.builtin.Iter.all.method` — Iter<T>.all(self, pred: Fn(T) -> bool) -> bool

Returns true if every element satisfies pred.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.all.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.all.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.all.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.all.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.all.method.slime` |

### `library.builtin.Iter.enumerate.method` — Iter<T>.enumerate(self) -> Iter<(usize, T)>

Pairs each yielded element with its zero-based index.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.enumerate.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.enumerate.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.enumerate.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.enumerate.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.enumerate.method.slime` |

### `library.builtin.Iter.zip.method` — Iter<T>.zip(self, other: Iter<U>) -> Iter<(T, U)>

Pairs elements from two iterators until either ends.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.zip.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.zip.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.zip.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.zip.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.zip.method.slime` |

### `library.builtin.Iter.skip.method` — Iter<T>.skip(self, count: usize) -> Iter<T>

Skips the first count elements.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.skip.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.skip.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.skip.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.skip.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.skip.method.slime` |

### `library.builtin.Iter.take.method` — Iter<T>.take(self, count: usize) -> Iter<T>

Yields at most the first count elements.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.take.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.take.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.take.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.take.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.take.method.slime` |

### `library.builtin.Iter.rev.method` — Iter<T>.rev(self) -> Iter<T>

Yields elements in reverse order.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.rev.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.rev.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.rev.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.rev.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.rev.method.slime` |

### `library.builtin.Iter.chain.method` — Iter<T>.chain(self, other: Iter<T>) -> Iter<T>

Yields all elements of self followed by all elements of other.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.chain.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.chain.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.chain.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.chain.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.chain.method.slime` |

### `library.builtin.Iter.flat_map.method` — Iter<T>.flat_map(self, f: Fn(T) -> Seq<U>) -> Iter<U>

Maps each element to a sequence or Option and flattens the results.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.flat_map.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.flat_map.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.flat_map.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.flat_map.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.flat_map.method.slime` |

### `library.builtin.Iter.find.method` — Iter<T>.find(self, pred: Fn(T) -> bool) -> Option<T>

Returns the first element matching pred.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.find.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.find.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.find.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.find.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.find.method.slime` |

### `library.builtin.Iter.collect.method` — Iter<T>.collect(self) -> Vec<T> | Map<K, V> | Set<T> | String

Materializes yielded elements into a Vec, Map, Set, or String.

Spec: `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Iter.collect.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Iter.collect.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Iter.collect.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Iter.collect.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Iter.collect.method.slime` |

### `library.builtin.AtomicU64.new.static` — AtomicU64.new(value: u64) -> AtomicU64

Creates an atomic u64.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicU64.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicU64.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicU64.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicU64.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicU64.new.static.slime` |

### `library.builtin.AtomicU64.load.method` — AtomicU64.load(self) -> u64

Atomically loads the value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicU64.load.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicU64.load.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicU64.load.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicU64.load.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicU64.load.method.slime` |

### `library.builtin.AtomicU64.store.method` — AtomicU64.store(self, value: u64)

Atomically stores value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicU64.store.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicU64.store.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicU64.store.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicU64.store.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicU64.store.method.slime` |

### `library.builtin.AtomicU64.fetch_add.method` — AtomicU64.fetch_add(self, delta: u64) -> u64

Atomically adds delta and returns the previous value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicU64.fetch_add.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicU64.fetch_add.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicU64.fetch_add.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicU64.fetch_add.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicU64.fetch_add.method.slime` |

### `library.builtin.AtomicU64.compare_exchange.method` — AtomicU64.compare_exchange(self, expected: u64, desired: u64) -> u64

Atomically replaces expected with desired; returns observed value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicU64.compare_exchange.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicU64.compare_exchange.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicU64.compare_exchange.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicU64.compare_exchange.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicU64.compare_exchange.method.slime` |

### `library.builtin.AtomicBool.new.static` — AtomicBool.new(value: bool) -> AtomicBool

Creates an atomic bool.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicBool.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicBool.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicBool.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicBool.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicBool.new.static.slime` |

### `library.builtin.AtomicBool.load.method` — AtomicBool.load(self) -> bool

Atomically loads the boolean.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicBool.load.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicBool.load.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicBool.load.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicBool.load.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicBool.load.method.slime` |

### `library.builtin.AtomicBool.store.method` — AtomicBool.store(self, value: bool)

Atomically stores value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicBool.store.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicBool.store.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicBool.store.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicBool.store.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicBool.store.method.slime` |

### `library.builtin.AtomicBool.swap.method` — AtomicBool.swap(self, value: bool) -> bool

Atomically swaps value and returns the previous value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.AtomicBool.swap.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__AtomicBool.swap.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__AtomicBool.swap.method.slime` |
| native | `works` | `conformance/cases/library/builtin__AtomicBool.swap.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__AtomicBool.swap.method.slime` |

### `library.builtin.Lock.new.static` — Lock.new<T: Send>(value: T) -> Lock<T>

Wraps a Send value in a mutex.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Lock.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Lock.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Lock.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Lock.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Lock.new.static.slime` |

### `library.builtin.Lock.with.method` — Lock<T>.with(self, body: Fn(mut T) -> i64) -> i64

Runs body with exclusive access to the locked value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Lock.with.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Lock.with.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Lock.with.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Lock.with.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Lock.with.method.slime` |

### `library.builtin.Shared.new.static` — Shared.new<T>(value: T) -> Shared<T>

Allocates an atomically reference-counted acyclic value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Shared.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Shared.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Shared.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Shared.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Shared.new.static.slime` |

### `library.builtin.Shared.clone.method` — Shared<T>.clone(self) -> Shared<T>

Increments the refcount and returns a handle to the same value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Shared.clone.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Shared.clone.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Shared.clone.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Shared.clone.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Shared.clone.method.slime` |

### `library.builtin.Shared.get.method` — Shared<T>.get(self) -> T

Reads the shared value.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Shared.get.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Shared.get.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Shared.get.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Shared.get.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Shared.get.method.slime` |

### `library.builtin.Shared.ref_count.method` — Shared<T>.ref_count(self) -> u64

Returns the current reference count.

Spec: `02#6`, `01#3.4`.
Contract: `contracts/v007_ops.toml#builtins.Shared.ref_count.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Shared.ref_count.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Shared.ref_count.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Shared.ref_count.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Shared.ref_count.method.slime` |

### `library.builtin.Secret.new.static` — Secret.new<T>(value: T) -> Secret<T>

Wraps a sensitive value so it cannot be accidentally logged.

Spec: `04#4.1`.
Contract: `contracts/v007_ops.toml#builtins.Secret.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Secret.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__Secret.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__Secret.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Secret.new.static.slime` |

### `library.builtin.Secret.expose_secret.method` — Secret<T>.expose_secret(self) -> T

Unwraps a Secret<T> value. The result remains sensitive. Only declassify a constant-time verdict before branching or asserting.

Spec: `04#4.1`.
Contract: `contracts/v007_ops.toml#builtins.Secret.expose_secret.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Secret.expose_secret.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Secret.expose_secret.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Secret.expose_secret.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Secret.expose_secret.method.slime` |

### `library.builtin.SockAddr.loopback.static` — SockAddr.loopback(port: u32) -> SockAddr

Constructs an IPv4 loopback socket address.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.SockAddr.loopback.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__SockAddr.loopback.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__SockAddr.loopback.static.slime` |
| native | `works` | `conformance/cases/library/builtin__SockAddr.loopback.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__SockAddr.loopback.static.slime` |

### `library.builtin.SockAddr.new.static` — SockAddr.new(ip: u32, port: u32) -> SockAddr

Constructs an IPv4 socket address.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.SockAddr.new.static`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__SockAddr.new.static.slime` |
| jit | `works` | `conformance/cases/library/builtin__SockAddr.new.static.slime` |
| native | `works` | `conformance/cases/library/builtin__SockAddr.new.static.slime` |
| wasm | `works` | `conformance/cases/library/builtin__SockAddr.new.static.slime` |

### `library.builtin.SockAddr.ip.method` — SockAddr.ip(self) -> u32

Returns the IPv4 address bits.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.SockAddr.ip.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__SockAddr.ip.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__SockAddr.ip.method.slime` |
| native | `works` | `conformance/cases/library/builtin__SockAddr.ip.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__SockAddr.ip.method.slime` |

### `library.builtin.SockAddr.port.method` — SockAddr.port(self) -> u32

Returns the TCP/UDP port number.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.SockAddr.port.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__SockAddr.port.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__SockAddr.port.method.slime` |
| native | `works` | `conformance/cases/library/builtin__SockAddr.port.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__SockAddr.port.method.slime` |

### `library.builtin.FsMeta.path_hash.method` — FsMeta.path_hash(self) -> u64

Returns the hashed file path.

Spec: `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#builtins.FsMeta.path_hash.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__FsMeta.path_hash.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__FsMeta.path_hash.method.slime` |
| native | `works` | `conformance/cases/library/builtin__FsMeta.path_hash.method.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__FsMeta.path_hash.method.slime` |

### `library.builtin.FsMeta.dev_inode.method` — FsMeta.dev_inode(self) -> u64

Returns the device/inode identifier.

Spec: `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#builtins.FsMeta.dev_inode.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__FsMeta.dev_inode.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__FsMeta.dev_inode.method.slime` |
| native | `works` | `conformance/cases/library/builtin__FsMeta.dev_inode.method.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__FsMeta.dev_inode.method.slime` |

### `library.builtin.FsMeta.size.method` — FsMeta.size(self) -> u64

Returns the file size in bytes.

Spec: `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#builtins.FsMeta.size.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__FsMeta.size.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__FsMeta.size.method.slime` |
| native | `works` | `conformance/cases/library/builtin__FsMeta.size.method.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__FsMeta.size.method.slime` |

### `library.builtin.FsMeta.mtime_ns.method` — FsMeta.mtime_ns(self) -> u64

Returns the modification timestamp in nanoseconds.

Spec: `04#rooted-files-in-0-0-8`.
Contract: `contracts/v007_ops.toml#builtins.FsMeta.mtime_ns.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__FsMeta.mtime_ns.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__FsMeta.mtime_ns.method.slime` |
| native | `works` | `conformance/cases/library/builtin__FsMeta.mtime_ns.method.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__FsMeta.mtime_ns.method.slime` |

### `library.builtin.Net.tcp_listen_addr.cap` — Net.tcp_listen_addr(addr: str) -> Result<TcpListener, IoError>

Binds a TCP listener to an IP:port string permitted by listen grants.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Net.tcp_listen_addr.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Net.tcp_listen_addr.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Net.tcp_listen_addr.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Net.tcp_listen_addr.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Net.tcp_listen_addr.cap.slime` |

### `library.builtin.Net.resolve_host.cap` — Net.resolve_host(host: str) -> Result<SockAddr, IoError>

Resolves a granted hostname or loopback literal once to an IPv4 SockAddr with port 0.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Net.resolve_host.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Net.resolve_host.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Net.resolve_host.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Net.resolve_host.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Net.resolve_host.cap.slime` |

### `library.builtin.Net.tcp_connect_host.cap` — Net.tcp_connect_host(host: str, port: u32, deadline_ns: u64) -> Result<TcpStream, IoError>

Resolves a granted hostname once, blocks private/non-global IPs, and connects directly to a validated IP.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Net.tcp_connect_host.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Net.tcp_connect_host.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Net.tcp_connect_host.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Net.tcp_connect_host.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Net.tcp_connect_host.cap.slime` |

### `library.builtin.Net.tcp_connect_host_phased.cap` — Net.tcp_connect_host_phased(host: str, port: u32, dns_deadline_ns: u64, connect_timeout_ns: u64) -> Result<TcpStream, IoError>

Resolves a granted hostname under dns_deadline_ns, blocks private/non-global IPs, then connects with a fresh relative connect_timeout_ns budget.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Net.tcp_connect_host_phased.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Net.tcp_connect_host_phased.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Net.tcp_connect_host_phased.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Net.tcp_connect_host_phased.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Net.tcp_connect_host_phased.cap.slime` |

### `library.builtin.TcpStream.peer_addr.handle` — TcpStream.peer_addr(self) -> Result<SockAddr, IoError>

Returns the remote peer address of a connected TCP stream.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.TcpStream.peer_addr.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__TcpStream.peer_addr.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__TcpStream.peer_addr.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TcpStream.peer_addr.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TcpStream.peer_addr.handle.slime` |

### `library.builtin.Net.wait.cap` — Net.wait(listener: TcpListener, conns: Vec<TcpStream>, replies: Chan<T>, deadline_ns: u64) -> WaitEvent<T>

Sleeps until a connection arrives, a tracked socket is ready, a channel message arrives, or deadline_ns expires.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Net.wait.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Net.wait.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Net.wait.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Net.wait.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Net.wait.cap.slime` |

### `library.builtin.Db.canon_json.cap` — Db.canon_json(json: str) -> Result<String, DbError>

Canonicalizes a JSON string for deterministic storage.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Db.canon_json.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Db.canon_json.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Db.canon_json.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Db.canon_json.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Db.canon_json.cap.slime` |

### `library.builtin.Db.barrier.cap` — Db.barrier(label: str) -> Result<(), DbError>

Inserts a durability barrier label.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Db.barrier.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Db.barrier.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Db.barrier.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Db.barrier.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Db.barrier.cap.slime` |

### `library.builtin.DbConn.last_error_detail.handle` — DbConn.last_error_detail(self) -> String

Returns the last SQLite error message.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DbConn.last_error_detail.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DbConn.last_error_detail.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DbConn.last_error_detail.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DbConn.last_error_detail.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DbConn.last_error_detail.handle.slime` |

### `library.builtin.Console.eprintln.cap` — Console.eprintln(text: str)

Writes a line to stderr.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Console.eprintln.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Console.eprintln.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Console.eprintln.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Console.eprintln.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Console.eprintln.cap.slime` |

### `library.builtin.Process.arg_count.cap` — Process.arg_count() -> u32

Returns the CLI argument count.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.arg_count.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.arg_count.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.arg_count.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.arg_count.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.arg_count.cap.slime` |

### `library.builtin.Process.arg.cap` — Process.arg(index: u32) -> String

Returns the CLI argument at index.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.arg.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.arg.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.arg.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.arg.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.arg.cap.slime` |

### `library.builtin.Process.env.cap` — Process.env(name: str) -> Option<String>

Reads an environment variable if present.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.env.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.env.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.env.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.env.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.env.cap.slime` |

### `library.builtin.Process.current_dir.cap` — Process.current_dir() -> Option<String>

Returns the process working directory.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.current_dir.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.current_dir.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.current_dir.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.current_dir.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.current_dir.cap.slime` |

### `library.builtin.Process.install_shutdown_signals.cap` — Process.install_shutdown_signals()

Installs SIGINT/SIGTERM/SIGHUP/console-close cooperative lifecycle handlers.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.install_shutdown_signals.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.install_shutdown_signals.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.install_shutdown_signals.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.install_shutdown_signals.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.install_shutdown_signals.cap.slime` |

### `library.builtin.Process.shutdown_requested.cap` — Process.shutdown_requested() -> bool

Returns true after a shutdown signal is received.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.shutdown_requested.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.shutdown_requested.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.shutdown_requested.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.shutdown_requested.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.shutdown_requested.cap.slime` |

### `library.builtin.Process.stdin_readline.cap` — Process.stdin_readline() -> Option<String>

Reads one line from stdin or None on EOF.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.stdin_readline.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.stdin_readline.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.stdin_readline.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.stdin_readline.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.stdin_readline.cap.slime` |

### `library.builtin.Process.exit.cap` — Process.exit(code: i32)

Terminates the process with exit code.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Process.exit.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_5` | `conformance/cases/library/builtin__Process.exit.cap.slime` |
| jit | `refused:TRAP_5` | `conformance/cases/library/builtin__Process.exit.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.exit.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.exit.cap.slime` |

### `library.builtin.Http.parse_request.cap` — Http.parse_request(raw: [u8], max_headers: u32, max_header_bytes: u32, max_body_bytes: u32) -> Result<HttpReq, i32>

Parses an HTTP/1.1 request into a linear HttpReq handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Http.parse_request.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Http.parse_request.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Http.parse_request.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Http.parse_request.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Http.parse_request.cap.slime` |

### `library.builtin.Http.parse_response.cap` — Http.parse_response(raw: [u8], max_headers: u32, max_header_bytes: u32, max_body_bytes: u32) -> Result<HttpReq, i32>

Parses an HTTP/1.1 response into a linear HttpReq handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Http.parse_response.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Http.parse_response.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Http.parse_response.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Http.parse_response.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Http.parse_response.cap.slime` |

### `library.builtin.Http.parse_response_eof.cap` — Http.parse_response_eof(raw: [u8], max_headers: u32, max_header_bytes: u32, max_body_bytes: u32) -> Result<HttpReq, i32>

Parses an HTTP/1.1 response at connection EOF, accepting close-delimited bodies while rejecting truncated Content-Length or chunked bodies.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Http.parse_response_eof.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Http.parse_response_eof.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Http.parse_response_eof.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Http.parse_response_eof.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Http.parse_response_eof.cap.slime` |

### `library.builtin.Http.encode_response.cap` — Http.encode_response(status: u32, reason: str, content_type: str, extra_headers: str, body: [u8], keep_alive: bool) -> Result<Vec<u8>, i32>

Encodes an HTTP/1.1 response into raw bytes.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Http.encode_response.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Http.encode_response.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Http.encode_response.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Http.encode_response.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Http.encode_response.cap.slime` |

### `library.builtin.HttpReq.status.handle` — HttpReq.status(self) -> u32

Returns the HTTP response status code (0 for parsed requests).

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.status.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.status.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.status.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.status.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.status.handle.slime` |

### `library.builtin.HttpReq.method.handle` — HttpReq.method(self) -> String

Returns the HTTP request method.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.method.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.method.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.method.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.method.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.method.handle.slime` |

### `library.builtin.HttpReq.path.handle` — HttpReq.path(self) -> String

Returns the HTTP request target path.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.path.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.path.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.path.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.path.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.path.handle.slime` |

### `library.builtin.HttpReq.header.handle` — HttpReq.header(self, name: str) -> Option<String>

Looks up a request header case-insensitively.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.header.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.header.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.header.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.header.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.header.handle.slime` |

### `library.builtin.HttpReq.body.handle` — HttpReq.body(self) -> Vec<u8>

Returns the decoded request body bytes.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.body.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.body.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.body.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.body.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.body.handle.slime` |

### `library.builtin.HttpReq.content_length.handle` — HttpReq.content_length(self) -> u64

Returns Content-Length.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.content_length.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.content_length.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.content_length.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.content_length.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.content_length.handle.slime` |

### `library.builtin.HttpReq.consumed.handle` — HttpReq.consumed(self) -> u64

Returns total bytes consumed from input buffer.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.consumed.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.consumed.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.consumed.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.consumed.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.consumed.handle.slime` |

### `library.builtin.HttpReq.body_offset.handle` — HttpReq.body_offset(self) -> u64

Returns byte offset where body starts.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.body_offset.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.body_offset.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.body_offset.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.body_offset.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.body_offset.handle.slime` |

### `library.builtin.HttpReq.keep_alive.handle` — HttpReq.keep_alive(self) -> bool

Returns whether the connection requests keep-alive.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.keep_alive.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.keep_alive.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.keep_alive.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.keep_alive.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.keep_alive.handle.slime` |

### `library.builtin.HttpReq.chunked.handle` — HttpReq.chunked(self) -> bool

Returns whether Transfer-Encoding is chunked.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.chunked.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.chunked.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.chunked.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.chunked.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.chunked.handle.slime` |

### `library.builtin.HttpReq.free.handle` — HttpReq.free(take self) -> Result<(), i32>

Frees the HTTP request handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.HttpReq.free.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__HttpReq.free.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__HttpReq.free.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__HttpReq.free.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__HttpReq.free.handle.slime` |

### `library.builtin.Ws.accept_key.cap` — Ws.accept_key(client_key: str) -> Result<String, i32>

Computes the RFC 6455 Sec-WebSocket-Accept value.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Ws.accept_key.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.accept_key.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.accept_key.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Ws.accept_key.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.accept_key.cap.slime` |

### `library.builtin.Ws.server_upgrade.cap` — Ws.server_upgrade(raw: [u8], max_header_bytes: u32) -> Result<Vec<u8>, i32>

Validates a client upgrade request and builds a 101 response.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Ws.server_upgrade.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.server_upgrade.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.server_upgrade.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Ws.server_upgrade.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.server_upgrade.cap.slime` |

### `library.builtin.Ws.verify_client_upgrade.cap` — Ws.verify_client_upgrade(raw: [u8], key: str, max_header_bytes: u32) -> Result<u64, i32>

Validates a server 101 upgrade response.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Ws.verify_client_upgrade.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.verify_client_upgrade.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.verify_client_upgrade.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Ws.verify_client_upgrade.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.verify_client_upgrade.cap.slime` |

### `library.builtin.Ws.encode_frame.cap` — Ws.encode_frame(fin: bool, opcode: u32, payload: [u8], mask: bool, mask_key: u32) -> Result<Vec<u8>, i32>

Encodes an RFC 6455 frame.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Ws.encode_frame.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.encode_frame.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.encode_frame.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Ws.encode_frame.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.encode_frame.cap.slime` |

### `library.builtin.Ws.decode_frame.cap` — Ws.decode_frame(raw: [u8], expect_masked: bool, max_payload: u32) -> Result<WsFrame, i32>

Decodes an RFC 6455 frame into a linear WsFrame handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Ws.decode_frame.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.decode_frame.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.decode_frame.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Ws.decode_frame.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.decode_frame.cap.slime` |

### `library.builtin.Ws.session_open.cap` — Ws.session_open(role: u32, max_payload: u32) -> Result<WsSession, i32>

Opens a linear WebSocket session handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Ws.session_open.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.session_open.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.session_open.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Ws.session_open.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Ws.session_open.cap.slime` |

### `library.builtin.WsSession.close_frame.handle` — WsSession.close_frame(self, code: u32) -> Result<Vec<u8>, i32>

Encodes a close frame for the session.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsSession.close_frame.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsSession.close_frame.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsSession.close_frame.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsSession.close_frame.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsSession.close_frame.handle.slime` |

### `library.builtin.WsSession.close.handle` — WsSession.close(take self) -> Result<(), i32>

Closes and frees the WebSocket session.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsSession.close.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsSession.close.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsSession.close.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsSession.close.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsSession.close.handle.slime` |

### `library.builtin.WsFrame.fin.handle` — WsFrame.fin(self) -> bool

Returns the frame FIN bit.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsFrame.fin.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.fin.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.fin.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsFrame.fin.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.fin.handle.slime` |

### `library.builtin.WsFrame.opcode.handle` — WsFrame.opcode(self) -> u32

Returns the frame opcode.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsFrame.opcode.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.opcode.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.opcode.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsFrame.opcode.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.opcode.handle.slime` |

### `library.builtin.WsFrame.close_code.handle` — WsFrame.close_code(self) -> u32

Returns the WebSocket close code when applicable.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsFrame.close_code.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.close_code.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.close_code.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsFrame.close_code.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.close_code.handle.slime` |

### `library.builtin.WsFrame.consumed.handle` — WsFrame.consumed(self) -> u64

Returns bytes consumed to decode this frame.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsFrame.consumed.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.consumed.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.consumed.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsFrame.consumed.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.consumed.handle.slime` |

### `library.builtin.WsFrame.payload.handle` — WsFrame.payload(self) -> Vec<u8>

Returns the frame payload bytes.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsFrame.payload.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.payload.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.payload.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsFrame.payload.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.payload.handle.slime` |

### `library.builtin.WsFrame.free.handle` — WsFrame.free(take self) -> Result<(), i32>

Frees the WsFrame handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.WsFrame.free.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.free.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.free.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__WsFrame.free.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__WsFrame.free.handle.slime` |

### `library.builtin.Tls.server_ctx.cap` — Tls.server_ctx(cert_path: str, key_path: str, min_version: u32, alpn: str) -> Result<TlsServerCtx, i32>

Creates a TLS server context handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Tls.server_ctx.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Tls.server_ctx.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Tls.server_ctx.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Tls.server_ctx.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Tls.server_ctx.cap.slime` |

### `library.builtin.Tls.client_ctx.cap` — Tls.client_ctx(ca_path: str, verify: bool, min_version: u32, alpn: str) -> Result<TlsClientCtx, i32>

Creates a TLS client context handle.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.Tls.client_ctx.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Tls.client_ctx.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Tls.client_ctx.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Tls.client_ctx.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Tls.client_ctx.cap.slime` |

### `library.builtin.TlsServerCtx.rotate.handle` — TlsServerCtx.rotate(mut self, cert_path: str, key_path: str) -> Result<(), i32>

Atomically rotates server certificate and key.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsServerCtx.rotate.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.rotate.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.rotate.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsServerCtx.rotate.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.rotate.handle.slime` |

### `library.builtin.TlsServerCtx.epoch.handle` — TlsServerCtx.epoch(self) -> u64

Returns the certificate rotation epoch.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsServerCtx.epoch.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.epoch.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.epoch.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsServerCtx.epoch.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.epoch.handle.slime` |

### `library.builtin.TlsServerCtx.accept.handle` — TlsServerCtx.accept(self, take stream: TcpStream, timeout_ms: u32) -> Result<TlsStream, i32>

Performs a server TLS handshake over a TcpStream.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsServerCtx.accept.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.accept.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.accept.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsServerCtx.accept.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.accept.handle.slime` |

### `library.builtin.TlsServerCtx.free.handle` — TlsServerCtx.free(take self) -> Result<(), i32>

Frees the TLS server context.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsServerCtx.free.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.free.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.free.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsServerCtx.free.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsServerCtx.free.handle.slime` |

### `library.builtin.TlsClientCtx.connect.handle` — TlsClientCtx.connect(self, take stream: TcpStream, host: str, timeout_ms: u32) -> Result<TlsStream, i32>

Performs a client TLS handshake with SNI and hostname verification.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsClientCtx.connect.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsClientCtx.connect.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsClientCtx.connect.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsClientCtx.connect.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsClientCtx.connect.handle.slime` |

### `library.builtin.TlsClientCtx.free.handle` — TlsClientCtx.free(take self) -> Result<(), i32>

Frees the TLS client context.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsClientCtx.free.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsClientCtx.free.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsClientCtx.free.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsClientCtx.free.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsClientCtx.free.handle.slime` |

### `library.builtin.TlsStream.read.handle` — TlsStream.read(mut self, mut buf: [u8]) -> Result<usize, i32>

Reads decrypted bytes from a TLS stream.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.read.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.read.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.read.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.read.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.read.handle.slime` |

### `library.builtin.TlsStream.write.handle` — TlsStream.write(mut self, data: [u8]) -> Result<usize, i32>

Writes encrypted bytes to a TLS stream.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.write.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.write.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.write.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.write.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.write.handle.slime` |

### `library.builtin.TlsStream.set_timeout.handle` — TlsStream.set_timeout(mut self, read_ms: u32, write_ms: u32) -> Result<(), i32>

Sets per-operation socket read and write timeouts (in milliseconds; 0 clears) on the underlying TLS socket.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.set_timeout.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.set_timeout.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.set_timeout.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.set_timeout.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.set_timeout.handle.slime` |

### `library.builtin.TlsStream.shutdown.handle` — TlsStream.shutdown(mut self) -> Result<(), i32>

Sends TLS close_notify.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.shutdown.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.shutdown.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.shutdown.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.shutdown.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.shutdown.handle.slime` |

### `library.builtin.TlsStream.close.handle` — TlsStream.close(take self) -> Result<(), i32>

Closes and frees the TLS stream.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.close.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.close.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.close.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.close.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.close.handle.slime` |

### `library.builtin.TlsStream.version.handle` — TlsStream.version(self) -> u32

Returns the negotiated TLS protocol version code.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.version.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.version.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.version.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.version.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.version.handle.slime` |

### `library.builtin.TlsStream.alpn.handle` — TlsStream.alpn(self) -> String

Returns the negotiated ALPN protocol string.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.alpn.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.alpn.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.alpn.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.alpn.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.alpn.handle.slime` |

### `library.builtin.TlsStream.poll_ready.handle` — TlsStream.poll_ready(mut self, interest: u32, deadline_ns: u64) -> Result<u32, i32>

Polls a TLS stream for buffered or socket readiness (1 read, 2 write, 4 error, 8 hup), returning -6 on timeout and draining TLS 1.3 post-handshake messages without false readiness.

Spec: `05#3`.
Contract: `contracts/v007_ops.toml#builtins.TlsStream.poll_ready.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.poll_ready.handle.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.poll_ready.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__TlsStream.poll_ready.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__TlsStream.poll_ready.handle.slime` |

### `library.builtin.DesktopWindow.close.handle` — DesktopWindow.close(take self) -> Result<(), IoError>

Closes and frees the desktop window handle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.close.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.close.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.close.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.close.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.close.handle.slime` |

### `library.builtin.DesktopWindow.next_event.handle` — DesktopWindow.next_event(mut self, timeout_ms: i32) -> Result<u32, IoError>

Waits up to timeout_ms for the next desktop event and returns its event kind code.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.next_event.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.next_event.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.next_event.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.next_event.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.next_event.handle.slime` |

### `library.builtin.DesktopWindow.event_u32.handle` — DesktopWindow.event_u32(self, field: u32) -> u32

Reads an integer field from the last event returned by next_event.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.event_u32.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.event_u32.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.event_u32.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.event_u32.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.event_u32.handle.slime` |

### `library.builtin.DesktopWindow.event_f32.handle` — DesktopWindow.event_f32(self, field: u32) -> f32

Reads a float field from the last event returned by next_event.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.event_f32.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.event_f32.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.event_f32.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.event_f32.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.event_f32.handle.slime` |

### `library.builtin.DesktopWindow.event_text.handle` — DesktopWindow.event_text(self) -> String

Reads the UTF-8 text payload (typed text, IME preedit, drop path) of the last event.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.event_text.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.event_text.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.event_text.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.event_text.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.event_text.handle.slime` |

### `library.builtin.DesktopWindow.get_size.handle` — DesktopWindow.get_size(self) -> Result<u64, IoError>

Returns logical window size packed as (width << 32) | height.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.get_size.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.get_size.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.get_size.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.get_size.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.get_size.handle.slime` |

### `library.builtin.DesktopWindow.begin_frame.handle` — DesktopWindow.begin_frame(mut self) -> Result<u64, IoError>

Begins a frame and returns elapsed monotonic nanoseconds.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.begin_frame.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.begin_frame.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.begin_frame.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.begin_frame.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.begin_frame.handle.slime` |

### `library.builtin.DesktopWindow.end_frame.handle` — DesktopWindow.end_frame(mut self) -> Result<(), IoError>

Presents the current frame with refresh-rate pacing.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.end_frame.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.end_frame.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.end_frame.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.end_frame.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.end_frame.handle.slime` |

### `library.builtin.DesktopWindow.clipboard_get.handle` — DesktopWindow.clipboard_get(self) -> Result<String, IoError>

Reads UTF-8 text from the clipboard.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.clipboard_get.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.clipboard_get.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.clipboard_get.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.clipboard_get.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.clipboard_get.handle.slime` |

### `library.builtin.DesktopWindow.clipboard_set.handle` — DesktopWindow.clipboard_set(mut self, text: str) -> Result<(), IoError>

Writes UTF-8 text to the clipboard.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.clipboard_set.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.clipboard_set.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.clipboard_set.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.clipboard_set.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.clipboard_set.handle.slime` |

### `library.builtin.PickedFile.display_name.handle` — PickedFile.display_name(self) -> Result<String, IoError>

Returns the basename display name of a granted PickedFile handle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.PickedFile.display_name.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__PickedFile.display_name.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__PickedFile.display_name.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__PickedFile.display_name.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__PickedFile.display_name.handle.slime` |

### `library.builtin.DesktopWindow.open_file_dialog.handle` — DesktopWindow.open_file_dialog(mut self, default_name: str, filter: str) -> Result<PickedFile, IoError>

Shows a native open-file dialog returning a capability handle scoped strictly to the picked file.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.open_file_dialog.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.open_file_dialog.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.open_file_dialog.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.open_file_dialog.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.open_file_dialog.handle.slime` |

### `library.builtin.DesktopWindow.save_file_dialog.handle` — DesktopWindow.save_file_dialog(mut self, default_name: str, filter: str) -> Result<PickedFile, IoError>

Shows a native save-file dialog returning a capability handle scoped strictly to the picked file.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.save_file_dialog.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.save_file_dialog.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.save_file_dialog.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.save_file_dialog.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.save_file_dialog.handle.slime` |

### `library.builtin.DesktopWindow.clear_color.handle` — DesktopWindow.clear_color(mut self, color: u32) -> Result<(), IoError>

Clears the window framebuffer to RGBA8888 color.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.clear_color.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.clear_color.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.clear_color.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.clear_color.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.clear_color.handle.slime` |

### `library.builtin.DesktopWindow.fill_rect.handle` — DesktopWindow.fill_rect(mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) -> Result<(), IoError>

Draws a filled (optionally rounded) rectangle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.fill_rect.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.fill_rect.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.fill_rect.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.fill_rect.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.fill_rect.handle.slime` |

### `library.builtin.DesktopWindow.stroke_rect.handle` — DesktopWindow.stroke_rect(mut self, x: f32, y: f32, w: f32, h: f32, thickness: f32, radius: f32, color: u32) -> Result<(), IoError>

Draws a stroked rectangle outline.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.stroke_rect.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.stroke_rect.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.stroke_rect.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.stroke_rect.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.stroke_rect.handle.slime` |

### `library.builtin.DesktopWindow.draw_line.handle` — DesktopWindow.draw_line(mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, color: u32) -> Result<(), IoError>

Draws a line segment.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.draw_line.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.draw_line.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.draw_line.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.draw_line.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.draw_line.handle.slime` |

### `library.builtin.DesktopWindow.fill_circle.handle` — DesktopWindow.fill_circle(mut self, cx: f32, cy: f32, radius: f32, color: u32) -> Result<(), IoError>

Draws a filled circle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.fill_circle.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.fill_circle.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.fill_circle.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.fill_circle.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.fill_circle.handle.slime` |

### `library.builtin.DesktopWindow.push_clip.handle` — DesktopWindow.push_clip(mut self, x: f32, y: f32, w: f32, h: f32) -> Result<(), IoError>

Pushes a clipping rectangle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.push_clip.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.push_clip.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.push_clip.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.push_clip.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.push_clip.handle.slime` |

### `library.builtin.DesktopWindow.pop_clip.handle` — DesktopWindow.pop_clip(mut self) -> Result<(), IoError>

Pops the most recent clipping rectangle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.pop_clip.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.pop_clip.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.pop_clip.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.pop_clip.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.pop_clip.handle.slime` |

### `library.builtin.DesktopWindow.draw_text.handle` — DesktopWindow.draw_text(mut self, text: str, x: f32, y: f32, font_px: f32, color: u32, flags: u32) -> Result<(), IoError>

Draws shaped UTF-8 text (including RTL, CJK, and emoji) at logical coordinates.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.draw_text.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.draw_text.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.draw_text.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.draw_text.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.draw_text.handle.slime` |

### `library.builtin.DesktopWindow.text_width.handle` — DesktopWindow.text_width(self, text: str, font_px: f32, flags: u32) -> f32

Measures one line in logical pixels using the same font and flags as draw_text. Virtual screens without fonts use an estimate.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.text_width.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.text_width.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.text_width.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.text_width.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.text_width.handle.slime` |

### `library.builtin.DesktopWindow.text_input_start.handle` — DesktopWindow.text_input_start(mut self, x: f32, y: f32, w: f32, h: f32) -> Result<(), IoError>

Enables OS IME text input positioned at the active text box rectangle.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.text_input_start.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.text_input_start.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.text_input_start.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.text_input_start.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.text_input_start.handle.slime` |

### `library.builtin.DesktopWindow.text_input_stop.handle` — DesktopWindow.text_input_stop(mut self) -> Result<(), IoError>

Disables OS IME text input.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.text_input_stop.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.text_input_stop.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.text_input_stop.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.text_input_stop.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.text_input_stop.handle.slime` |

### `library.builtin.DesktopWindow.a11y_begin.handle` — DesktopWindow.a11y_begin(mut self)

Clears the staged accessibility tree for the current frame.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.a11y_begin.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_begin.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_begin.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_begin.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.a11y_begin.handle.slime` |

### `library.builtin.DesktopWindow.a11y_push.handle` — DesktopWindow.a11y_push(mut self, id: u64, parent_id: u64, role: u32, flags: u32, name: str, value: str, x: f32, y: f32, w: f32, h: f32, sel_start: i32, sel_end: i32)

Appends one named accessibility node to the staged frame tree.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.a11y_push.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_push.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_push.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_push.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.a11y_push.handle.slime` |

### `library.builtin.DesktopWindow.a11y_commit.handle` — DesktopWindow.a11y_commit(mut self, focus_id: u64) -> Result<(), IoError>

Commits the staged accessibility tree to the platform screen reader hook.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.a11y_commit.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_commit.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_commit.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.a11y_commit.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.a11y_commit.handle.slime` |

### `library.builtin.DesktopWindow.menu_begin.handle` — DesktopWindow.menu_begin(mut self)

Clears the staged native menu bar items.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.menu_begin.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_begin.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_begin.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_begin.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.menu_begin.handle.slime` |

### `library.builtin.DesktopWindow.menu_push.handle` — DesktopWindow.menu_push(mut self, id: u64, parent_id: u64, label: str, shortcut: str, flags: u32)

Appends one menu bar item to the staged native menu.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.menu_push.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_push.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_push.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_push.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.menu_push.handle.slime` |

### `library.builtin.DesktopWindow.menu_commit.handle` — DesktopWindow.menu_commit(mut self) -> Result<(), IoError>

Commits the staged menu bar to the platform menu hook (NSMenu on macOS).

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.DesktopWindow.menu_commit.handle`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_commit.handle.slime` |
| jit | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_commit.handle.slime` |
| native | `works` | `conformance/cases/library/builtin__DesktopWindow.menu_commit.handle.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__DesktopWindow.menu_commit.handle.slime` |

### `library.builtin.Gpu.draw_instanced.cap` — Gpu.draw_instanced(vert, frag, instances, uniforms)

Queues an instanced render pass draw.

Spec: `03#1`, `03#2`.
Contract: `contracts/v007_ops.toml#builtins.Gpu.draw_instanced.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.draw_instanced.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.draw_instanced.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.draw_instanced.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.draw_instanced.cap.slime` |

### `library.builtin.Gpu.dispatch.cap` — Gpu.dispatch(kernel, grid, args...)

Dispatches a @gpu(compute) kernel.

Spec: `03#1`, `03#2`.
Contract: `contracts/v007_ops.toml#builtins.Gpu.dispatch.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.dispatch.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.dispatch.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.dispatch.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.dispatch.cap.slime` |

### `library.builtin.Gpu.workgroup_barrier.cap` — Gpu.workgroup_barrier()

Synchronizes workgroup threads inside @gpu(compute).

Spec: `03#1`, `03#2`.
Contract: `contracts/v007_ops.toml#builtins.Gpu.workgroup_barrier.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0331` | `conformance/cases/library/builtin__Gpu.workgroup_barrier.cap.slime` |
| jit | `refused:E0331` | `conformance/cases/library/builtin__Gpu.workgroup_barrier.cap.slime` |
| native | `refused:E0331` | `conformance/cases/library/builtin__Gpu.workgroup_barrier.cap.slime` |
| wasm | `refused:E0331` | `conformance/cases/library/builtin__Gpu.workgroup_barrier.cap.slime` |

### `library.builtin.Gpu.readback.cap` — Gpu.readback(buf)

Reads a GPU buffer back to host memory.

Spec: `03#1`, `03#2`.
Contract: `contracts/v007_ops.toml#builtins.Gpu.readback.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.readback.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.readback.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.readback.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.readback.cap.slime` |

### `library.builtin.Gpu.map_read.cap` — Gpu.map_read(buf)

Maps a GPU buffer for host readback.

Spec: `03#1`, `03#2`.
Contract: `contracts/v007_ops.toml#builtins.Gpu.map_read.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.map_read.cap.slime` |
| jit | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.map_read.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.map_read.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Gpu.map_read.cap.slime` |

### `library.builtin.Gpu.storage_barrier.cap` — Gpu.storage_barrier()

Orders storage buffer writes inside @gpu(compute).

Spec: `03#1`, `03#2`.
Contract: `contracts/v007_ops.toml#builtins.Gpu.storage_barrier.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `refused:E0331` | `conformance/cases/library/builtin__Gpu.storage_barrier.cap.slime` |
| jit | `refused:E0331` | `conformance/cases/library/builtin__Gpu.storage_barrier.cap.slime` |
| native | `refused:E0331` | `conformance/cases/library/builtin__Gpu.storage_barrier.cap.slime` |
| wasm | `refused:E0331` | `conformance/cases/library/builtin__Gpu.storage_barrier.cap.slime` |

### `library.builtin.Input.pressed.cap` — Input.pressed(key) -> bool

Returns true on the frame a key was pressed.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Input.pressed.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Input.pressed.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Input.pressed.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Input.pressed.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Input.pressed.cap.slime` |

### `library.builtin.Input.held.cap` — Input.held(key) -> bool

Returns true while a key is held.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Input.held.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Input.held.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Input.held.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Input.held.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Input.held.cap.slime` |

### `library.builtin.Input.released.cap` — Input.released(key) -> bool

Returns true on the frame a key was released.

Spec: `04#1`.
Contract: `contracts/v007_ops.toml#builtins.Input.released.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Input.released.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Input.released.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Input.released.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Input.released.cap.slime` |

### `library.builtin.builtin.abs.free` — abs(x: Num) -> Num

Absolute value of a scalar or vector.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.abs.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.abs.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.abs.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.abs.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.abs.free.slime` |

### `library.builtin.builtin.min.free` — min(a: Num, b: Num) -> Num

Minimum of two matching values.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.min.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.min.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.min.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.min.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.min.free.slime` |

### `library.builtin.builtin.max.free` — max(a: Num, b: Num) -> Num

Maximum of two matching values.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.max.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.max.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.max.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.max.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.max.free.slime` |

### `library.builtin.builtin.clamp.free` — clamp(x: Num, lo: Num, hi: Num) -> Num

Clamps x to [lo, hi].

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.clamp.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.clamp.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.clamp.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.clamp.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.clamp.free.slime` |

### `library.builtin.builtin.lerp.free` — lerp(a: Float, b: Float, t: Float) -> Float

Linear interpolation between a and b.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.lerp.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.lerp.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.lerp.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.lerp.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.lerp.free.slime` |

### `library.builtin.builtin.sqrt.free` — sqrt(x: Float) -> Float

Square root.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.sqrt.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.sqrt.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.sqrt.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.sqrt.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.sqrt.free.slime` |

### `library.builtin.builtin.sin.free` — sin(x: Float) -> Float

Sine in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.sin.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.sin.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.sin.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.sin.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.sin.free.slime` |

### `library.builtin.builtin.cos.free` — cos(x: Float) -> Float

Cosine in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.cos.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.cos.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.cos.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.cos.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.cos.free.slime` |

### `library.builtin.builtin.tan.free` — tan(x: Float) -> Float

Tangent in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.tan.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.tan.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.tan.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.tan.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.tan.free.slime` |

### `library.builtin.builtin.asin.free` — asin(x: Float) -> Float

Arcsine in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.asin.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.asin.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.asin.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.asin.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.asin.free.slime` |

### `library.builtin.builtin.acos.free` — acos(x: Float) -> Float

Arccosine in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.acos.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.acos.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.acos.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.acos.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.acos.free.slime` |

### `library.builtin.builtin.atan2.free` — atan2(y: Float, x: Float) -> Float

Two-argument arctangent in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.atan2.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.atan2.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.atan2.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.atan2.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.atan2.free.slime` |

### `library.builtin.builtin.exp.free` — exp(x: Float) -> Float

Natural exponential e^x.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.exp.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.exp.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.exp.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.exp.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.exp.free.slime` |

### `library.builtin.builtin.exp2.free` — exp2(x: Float) -> Float

Base-2 exponential 2^x.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.exp2.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.exp2.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.exp2.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.exp2.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.exp2.free.slime` |

### `library.builtin.builtin.log.free` — log(x: Float) -> Float

Natural logarithm.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.log.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.log.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.log.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.log.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.log.free.slime` |

### `library.builtin.builtin.log2.free` — log2(x: Float) -> Float

Base-2 logarithm.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.log2.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.log2.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.log2.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.log2.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.log2.free.slime` |

### `library.builtin.builtin.pow.free` — pow(x: Float, y: Float) -> Float

Raises x to power y.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.pow.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.pow.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.pow.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.pow.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.pow.free.slime` |

### `library.builtin.builtin.floor.free` — floor(x: Float) -> Float

Floors x toward negative infinity.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.floor.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.floor.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.floor.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.floor.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.floor.free.slime` |

### `library.builtin.builtin.ceil.free` — ceil(x: Float) -> Float

Ceils x toward positive infinity.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.ceil.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.ceil.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.ceil.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.ceil.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.ceil.free.slime` |

### `library.builtin.builtin.round.free` — round(x: Float) -> Float

Rounds to nearest integer.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.round.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.round.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.round.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.round.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.round.free.slime` |

### `library.builtin.builtin.fract.free` — fract(x: Float) -> Float

Fractional part x - floor(x).

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.fract.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.fract.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.fract.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.fract.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.fract.free.slime` |

### `library.builtin.builtin.sign.free` — sign(x: Float) -> Float

Returns -1, 0, or 1.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.sign.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.sign.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.sign.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.sign.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.sign.free.slime` |

### `library.builtin.builtin.dot.free` — dot(a: vecN, b: vecN) -> f32

Vector dot product.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.dot.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.dot.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.dot.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.dot.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.dot.free.slime` |

### `library.builtin.builtin.cross.free` — cross(a: vec3, b: vec3) -> vec3

3D vector cross product.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.cross.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.cross.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.cross.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.cross.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.cross.free.slime` |

### `library.builtin.builtin.normalize.free` — normalize(v: vecN) -> vecN

Unit-length vector in the same direction.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.normalize.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.normalize.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.normalize.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.normalize.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.normalize.free.slime` |

### `library.builtin.builtin.length.free` — length(v: vecN) -> f32

Euclidean length of a float vector.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.length.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.length.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.length.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.length.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.length.free.slime` |

### `library.builtin.builtin.distance.free` — distance(a: vecN, b: vecN) -> f32

Euclidean distance between two matching float vectors.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.distance.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.distance.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.distance.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.distance.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.distance.free.slime` |

### `library.builtin.builtin.atan.free` — atan(x: Float) -> Float

Inverse tangent in radians.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.atan.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.atan.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.atan.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.atan.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.atan.free.slime` |

### `library.builtin.builtin.hypot.free` — hypot(x: Float, y: Float) -> Float

Overflow-safe Euclidean norm sqrt(x^2 + y^2).

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.hypot.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.hypot.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.hypot.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.hypot.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.hypot.free.slime` |

### `library.builtin.builtin.print.free` — print(value)

Writes value to stdout without newline.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.print.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.print.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.print.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.print.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.print.free.slime` |

### `library.builtin.builtin.println.free` — println(value?)

Writes value and newline to stdout.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.println.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.println.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.println.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.println.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.println.free.slime` |

### `library.builtin.builtin.dbg.free` — dbg(value: T) -> T

Logs value to stderr and returns it.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.dbg.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.dbg.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.dbg.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.dbg.free.slime` |
| wasm | `refused:E_RELEASE_DEV_CAP` | `conformance/cases/library/builtin__builtin.dbg.free.slime` |

### `library.builtin.builtin.fmt_into.free` — fmt_into(mut buf: [u8], text: str) -> Result<str, FmtError>

Formats text into a caller-provided byte slice without allocating.

Spec: `01#3.2`.
Contract: `contracts/v007_ops.toml#builtins.builtin.fmt_into.free`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__builtin.fmt_into.free.slime` |
| jit | `works` | `conformance/cases/library/builtin__builtin.fmt_into.free.slime` |
| native | `works` | `conformance/cases/library/builtin__builtin.fmt_into.free.slime` |
| wasm | `works` | `conformance/cases/library/builtin__builtin.fmt_into.free.slime` |

### `library.builtin.Array.sort_by_key.method` — Array.sort_by_key(mut self, key: Fn(T) -> K)

Stably sorts elements in place using an orderable key closure.

Spec: `01#3.2`, `06#2`.
Contract: `contracts/v007_ops.toml#builtins.Array.sort_by_key.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Array.sort_by_key.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Array.sort_by_key.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Array.sort_by_key.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Array.sort_by_key.method.slime` |

### `library.builtin.Audio.buffered.cap` — Audio.buffered() -> u64

Returns the number of queued audio capture samples.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Audio.buffered.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Audio.buffered.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Audio.buffered.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.buffered.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.buffered.cap.slime` |

### `library.builtin.Audio.next_sample.cap` — Audio.next_sample() -> f32

Pops the next captured audio sample (or 0.0 when empty).

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Audio.next_sample.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Audio.next_sample.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Audio.next_sample.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.next_sample.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.next_sample.cap.slime` |

### `library.builtin.Audio.push_sample.cap` — Audio.push_sample(sample: f32)

Queues one deterministic audio capture sample.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Audio.push_sample.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Audio.push_sample.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Audio.push_sample.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.push_sample.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.push_sample.cap.slime` |

### `library.builtin.Audio.sample_rate.cap` — Audio.sample_rate() -> u32

Returns the audio capture sample rate in Hz.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Audio.sample_rate.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Audio.sample_rate.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Audio.sample_rate.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.sample_rate.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Audio.sample_rate.cap.slime` |

### `library.builtin.Process.child_kill.cap` — Process.child_kill(scope: u64, child: u64, grace_ms: u64) -> Result<(), IoError>

Terminates a scoped child process tree within grace_ms.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_kill.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_kill.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_kill.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_kill.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_kill.cap.slime` |

### `library.builtin.Process.child_scope_close.cap` — Process.child_scope_close(scope: u64, grace_ms: u64) -> Result<(), IoError>

Terminates all remaining children in the scope and releases its handle.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_scope_close.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_scope_close.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_scope_close.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_scope_close.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_scope_close.cap.slime` |

### `library.builtin.Process.child_scope_open.cap` — Process.child_scope_open() -> Result<u64, IoError>

Opens a child process scope that terminates all descendants on close or parent death.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_scope_open.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_scope_open.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_scope_open.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_scope_open.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_scope_open.cap.slime` |

### `library.builtin.Process.child_spawn.cap` — Process.child_spawn(scope: u64, cmd: str, args_nul: [u8]) -> Result<u64, IoError>

Spawns a child process bound to the given scope handle.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_spawn.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_spawn.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_spawn.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_spawn.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_spawn.cap.slime` |

### `library.builtin.Process.child_wait.cap` — Process.child_wait(scope: u64, child: u64, timeout_ms: u64) -> Result<i32, IoError>

Waits up to timeout_ms for a scoped child process to exit.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_wait.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_wait.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_wait.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_wait.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_wait.cap.slime` |

### `library.builtin.Process.child_pipe_exit_code.cap` — Process.child_pipe_exit_code(pipe: u64) -> i32

Returns the exit code (or 128 + signal) from a completed piped child result handle.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_pipe_exit_code.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_pipe_exit_code.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_pipe_exit_code.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_pipe_exit_code.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_pipe_exit_code.cap.slime` |

### `library.builtin.Process.child_pipe_free.cap` — Process.child_pipe_free(pipe: u64) -> Result<(), IoError>

Releases captured buffers belonging to a piped child result handle.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_pipe_free.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_pipe_free.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_pipe_free.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_pipe_free.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_pipe_free.cap.slime` |

### `library.builtin.Process.child_pipe_stderr.cap` — Process.child_pipe_stderr(pipe: u64) -> String

Copies captured stderr bytes from a completed piped child result handle into an owned String.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_pipe_stderr.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_pipe_stderr.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_pipe_stderr.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_pipe_stderr.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_pipe_stderr.cap.slime` |

### `library.builtin.Process.child_pipe_stdout.cap` — Process.child_pipe_stdout(pipe: u64) -> String

Copies captured stdout bytes from a completed piped child result handle into an owned String.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_pipe_stdout.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_pipe_stdout.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_pipe_stdout.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_pipe_stdout.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_pipe_stdout.cap.slime` |

### `library.builtin.Process.child_run_piped.cap` — Process.child_run_piped(scope: u64, cmd: str, args_nul: [u8], stdin: [u8], timeout_ms: u64, max_bytes: u64) -> Result<u64, IoError>

Runs a scoped child process with concurrent deadlock-free stdin/stdout/stderr pipes, timeout, and output cap (POSIX native; Windows native returns NotSupported (10)).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.child_run_piped.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.child_run_piped.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.child_run_piped.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.child_run_piped.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.child_run_piped.cap.slime` |

### `library.builtin.Process.install_signals.cap` — Process.install_signals(opts: u32)

Installs typed signal and console-close handlers with option flags (1 = HUP closes console).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.install_signals.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.install_signals.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.install_signals.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.install_signals.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.install_signals.cap.slime` |

### `library.builtin.Process.mark_stopped.cap` — Process.mark_stopped(reason: u32, exit_code: i32, timed_out: bool, completed: u64, cancelled: u64)

Records final shutdown status and unblocks console-close waiters.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.mark_stopped.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.mark_stopped.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.mark_stopped.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.mark_stopped.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.mark_stopped.cap.slime` |

### `library.builtin.Process.poll_signal.cap` — Process.poll_signal() -> u32

Pops the next unconsumed typed signal code (0=none, 1=interrupt, 2=terminate, 3=reload, 4=console_close).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.poll_signal.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.poll_signal.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.poll_signal.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.poll_signal.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.poll_signal.cap.slime` |

### `library.builtin.Process.set_shutdown_phase.cap` — Process.set_shutdown_phase(phase: u32)

Sets the current shutdown lifecycle phase discriminant (0..=5).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.set_shutdown_phase.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.set_shutdown_phase.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.set_shutdown_phase.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.set_shutdown_phase.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.set_shutdown_phase.cap.slime` |

### `library.builtin.Process.shutdown_count.cap` — Process.shutdown_count() -> u32

Returns total shutdown-triggering signals received (excludes non-fatal reloads).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.shutdown_count.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.shutdown_count.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.shutdown_count.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.shutdown_count.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.shutdown_count.cap.slime` |

### `library.builtin.Process.shutdown_escalated.cap` — Process.shutdown_escalated() -> bool

Returns true after a second shutdown signal escalated drain to cancel.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.shutdown_escalated.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.shutdown_escalated.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.shutdown_escalated.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.shutdown_escalated.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.shutdown_escalated.cap.slime` |

### `library.builtin.Process.shutdown_phase.cap` — Process.shutdown_phase() -> u32

Returns the current shutdown lifecycle phase discriminant (0..=5).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.shutdown_phase.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.shutdown_phase.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.shutdown_phase.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.shutdown_phase.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.shutdown_phase.cap.slime` |

### `library.builtin.Process.shutdown_reason.cap` — Process.shutdown_reason() -> u32

Returns the canonical exit reason discriminant (0..=9).

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.shutdown_reason.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.shutdown_reason.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.shutdown_reason.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.shutdown_reason.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.shutdown_reason.cap.slime` |

### `library.builtin.Process.signal_count.cap` — Process.signal_count(sig: u32) -> u32

Returns total deliveries of the given signal kind.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.signal_count.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.signal_count.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.signal_count.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.signal_count.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.signal_count.cap.slime` |

### `library.builtin.Process.wait_signal.cap` — Process.wait_signal(timeout_ms: u64) -> u32

Waits up to timeout_ms for a typed signal notice.

Spec: `04#runtime-grants`, `06#4`.
Contract: `contracts/v007_ops.toml#builtins.Process.wait_signal.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Process.wait_signal.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Process.wait_signal.cap.slime` |
| native | `works` | `conformance/cases/library/builtin__Process.wait_signal.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Process.wait_signal.cap.slime` |

### `library.builtin.Slice.sort_by_key.method` — Slice.sort_by_key(mut self, key: Fn(T) -> K)

Stably sorts elements in place using an orderable key closure.

Spec: `01#3.2`, `06#2`.
Contract: `contracts/v007_ops.toml#builtins.Slice.sort_by_key.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Slice.sort_by_key.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Slice.sort_by_key.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Slice.sort_by_key.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Slice.sort_by_key.method.slime` |

### `library.builtin.Vec.sort_by_key.method` — Vec<T>.sort_by_key(mut self, key: Fn(T) -> K)

Stably sorts elements in place using an orderable key closure.

Spec: `01#3.2`, `06#2`.
Contract: `contracts/v007_ops.toml#builtins.Vec.sort_by_key.method`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Vec.sort_by_key.method.slime` |
| jit | `works` | `conformance/cases/library/builtin__Vec.sort_by_key.method.slime` |
| native | `works` | `conformance/cases/library/builtin__Vec.sort_by_key.method.slime` |
| wasm | `works` | `conformance/cases/library/builtin__Vec.sort_by_key.method.slime` |

### `library.builtin.Window.close.cap` — Window.close()

Closes the virtual window.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Window.close.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Window.close.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Window.close.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.close.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.close.cap.slime` |

### `library.builtin.Window.height.cap` — Window.height() -> u32

Returns the active virtual window height in pixels.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Window.height.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Window.height.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Window.height.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.height.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.height.cap.slime` |

### `library.builtin.Window.is_open.cap` — Window.is_open() -> bool

Returns true while the virtual window is open.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Window.is_open.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Window.is_open.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Window.is_open.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.is_open.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.is_open.cap.slime` |

### `library.builtin.Window.open.cap` — Window.open(width: u32, height: u32)

Opens or resizes the virtual window.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Window.open.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Window.open.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Window.open.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.open.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.open.cap.slime` |

### `library.builtin.Window.width.cap` — Window.width() -> u32

Returns the active virtual window width in pixels.

Spec: `04#runtime-grants`.
Contract: `contracts/v007_ops.toml#builtins.Window.width.cap`.

| Backend | Status | Program |
| --- | --- | --- |
| vm | `works` | `conformance/cases/library/builtin__Window.width.cap.slime` |
| jit | `works` | `conformance/cases/library/builtin__Window.width.cap.slime` |
| native | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.width.cap.slime` |
| wasm | `refused:TRAP_14` | `conformance/cases/library/builtin__Window.width.cap.slime` |

## Recorded gaps

Cells where `slime check` passes but building or running the program fails.

| Row | Backend | Observed | Owner | Reason |
| --- | --- | --- | --- | --- |
| `library.op.708` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns IoError.Cancelled; needs replay fixture to exercise PickedFile |
| `library.op.709` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns IoError.Cancelled; needs replay fixture to exercise PickedFile |
| `library.op.710` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns IoError.Cancelled; needs replay fixture to exercise PickedFile |
| `library.op.711` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns IoError.Cancelled; needs replay fixture to exercise PickedFile |
| `library.op.712` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns IoError.Cancelled; needs replay fixture to exercise PickedFile |
