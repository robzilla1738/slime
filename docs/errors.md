# Slime diagnostic index

Use `slime check PATH` for the source location and `slime check PATH --json` for editor integration. Errors in packages refer to the original dependency file. This page covers the codes you are most likely to meet. `slime explain CODE` describes one code and `slime explain --list` lists them all.

| Code | Meaning and action |
|---|---|
| E0202 | A `use` names an unknown module or package. For a file in the same package, declare `mod name` first. For a package, add it to `[dependencies]` in slime.toml. |
| E0203 | The module file is missing, or the module does not export that name. Check the path and spelling. |
| E0210 | The imported name is private, or the same name is declared twice. Use the public entry point, or rename one declaration. |
| E0211 | A name is not in scope, or two imports bring in the same name. Check the spelling, or give the imports distinct aliases. |
| E0221 | A dependency needs a permission your package has not granted, or it calls C. Read the package, then add `capabilities = ["Fs"]` or `allow_trusted = true` to that dependency in slime.toml. The same code reports a `slime.lock` that no longer matches its dependencies. See [permissions](spec/04-capabilities-and-worlds.md). |
| E0301 | The types do not match. The label shows what was expected and what was found. |
| E0310 | Method lookup failed. Check the receiver type and imported traits. |
| E0312 | A match leaves an uncovered case. Add the missing pattern. A guarded arm can fall through. |
| E0314 | A control-flow exit is invalid. A `let … else` failure block must diverge and only a `loop` accepts a value on `break`. |
| E0315 | A public function uses files, the clock or another effect without declaring it. Add the suggested `uses { … }`. |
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

The checker can still miss mistakes. The v0.3 report on [call order](v0.3-open-call-order.md) lists five programs that passed checking at the time and were wrong.

For a runnable example, generate an app with `slime new demo --template app`. In the expression `(a + b) * k`, change `k` to `false`. Run `slime check demo`, inspect the labeled operands, restore `k` and run `slime test demo/main.slime`.
