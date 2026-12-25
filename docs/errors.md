# Slime diagnostic index

Use `slime check PATH` for the source location and `slime check PATH --json` for editor integration. Errors in packages refer to the original dependency file.

| Code | Meaning and action |
|---|---|
| E0203 | The module or imported name cannot be resolved. Check its path and the dependency alias in slime.toml. |
| E0210 | The declaration is private. Expose the intended interface or use its public entry point. |
| E0211 | The imported name is ambiguous. Use distinct aliases. |
| E0310 | Method lookup failed. Check the receiver type and imported traits. |
| E0312 | A match leaves an uncovered case. Add the missing pattern. A guarded arm can fall through. |
| E0314 | A control-flow exit is invalid. A `let … else` failure block must diverge and only a `loop` accepts a value on `break`. |
| E0319 | The literal does not fit the chosen integer type. Check the suffix and target pointer width. |
| E0320 | Check the primary label for a pattern incompatible with its input or an array beyond the supported size. See [pattern rules](spec/01-grammar-and-types.md#2-formal-ebnf-grammar). |
| E0323 | The compiler cannot lower this expression. The primary label identifies the unsupported operation. |
| E0404 | A loan conflicts with another access. Check all views of the same storage and whether the compiler can prove the ranges disjoint. |
| E0405 | The operation requires writable storage. Check the owner, the view and the call-site `mut` mode. |
| E0407 | A value was moved or repetition requires copying an owned value. Use it before moving, construct elements separately or use a copyable record when ownership permits. |
| E0408 | The type has infinite inline size or expands its [generic arguments](v0.3-generics.md) without bound. Check the recursive edge and type arguments. |
| E0409 | A borrowed view escapes its storage or remains live across an invalidating operation. Check the lifetime of the owner and its aliases. |
| E0529 | Unsupported shader operation. Check the highlighted expression against the GPU subset. |
| E0610 | Export validation failed. Inspect the public signature for types that cannot cross the ABI. |
| E0611 | The type has no supported public representation. Check [generic export restrictions](v0.3-generics.md) and [C slice layouts](v0.3-native-slice-abi.md). |
| E_ALLOC_IN_NO_ALLOC | The displayed call chain may allocate. Pass preallocated storage or use a bounded operation. |
| E_INDIRECT_IN_NO_ALLOC | An indirect call prevents proving the allocation bound. Use a statically resolved callee. |

At the dev.2 checkpoint, [five known programs](v0.3-open-call-order.md) still pass source checking despite invalid loans, wrong results or failed MIR verification.

For a runnable example, generate an app with `slime new demo --template app`. In the expression `(a + b) * k`, change `k` to `false`. Run `slime check demo`, inspect the labeled operands, restore `k` and run `slime test demo/main.slime`.
