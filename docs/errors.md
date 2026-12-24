# Slime diagnostic index

Use `slime check PATH` for the source location and `slime check PATH --json` for editor integration. Errors in packages refer to the original dependency file.

| Code | Meaning and action |
|---|---|
| E0203 | The module or imported name cannot be resolved. Check its path and the dependency alias in slime.toml. |
| E0210 | The declaration is private. Expose the intended interface or use its public entry point. |
| E0211 | The imported name is ambiguous. Use distinct aliases. |
| E0310 | Method lookup failed. Check the receiver type and imported traits. |
| E0312 | A match leaves an uncovered case. Add the missing pattern. A guarded arm can fall through. |
| E0319 | The literal does not fit the chosen integer type. Check the suffix and target pointer width. |
| E0323 | The compiler cannot lower this expression. The primary label identifies the unsupported operation. |
| E0407 | A value was moved or repetition requires copying an owned value. Use it before moving, construct elements separately or use a copyable record when ownership permits. |
| E0529 | Unsupported shader operation. Check the highlighted expression against the GPU subset. |
| E0610 | Export validation failed. Inspect the public signature for types that cannot cross the ABI. |
| E_ALLOC_IN_NO_ALLOC | The displayed call chain may allocate. Pass preallocated storage or use a bounded operation. |
| E_INDIRECT_IN_NO_ALLOC | An indirect call prevents proving the allocation bound. Use a statically resolved callee. |

For a runnable example, generate an app with `slime new demo --template app`. In the expression `(a + b) * k`, change `k` to `false`. Run `slime check demo`, inspect the labeled operands, restore `k` and run `slime test demo/main.slime`.
