# Change-report parity

From the checkout, run a quick comparison with an existing compiler.

```sh
node bench/v008/editor/parity.mjs target/debug/slime 12
```

Use `1000` for 1,000 single-file edits and 1,000 generated package edits. Both modes also inspect a Dispatch incident and compare isolated copies of Slime Importer. These are compiler and extension adapter checks. They don't launch a graphical editor.

The importer experiment reorders `Order.id` and `Order.cents` in its real `order_policy` dependency. The importer remains byte-identical. Named field access preserves the watched results, while the layout change still reaches `apply_row` and `run_section6_fixture`. The harness checks the complete JSON result through the CLI, the editor adapter and a persistent MCP session. It also checks CLI exit status and MCP error state.

## Reading a report

`slime diff BASE CANDIDATE --case FILE --json` includes `impact.abi_consumers.before` and `.after` for the compiled native package graphs.

- `packages` gives the package name, version and source SHA-256 for each side. A single file lacks package ownership and reports `state: unknown`.
- `direct_calls` connects a consumer's source location to its provider's declaration. `parameters` and `returns` are MIR types within that snapshot. Use `signature_records` for record names, including nested members, and `changed_records` to look up corresponding shapes in `impact.layout_changes`.
- `changed_layout_users` identifies functions with an imported changed record in local, parameter or return types. It can include functions that never call a provider function.
- `state: ran` describes static analysis. `unresolved` counts indirect calls and missing ownership information. Runtime execution of individual edges and consumers outside the graph remain unknown. Repeated record names can overestimate impact. The conservative affected list and `can_skip_tests: false` still apply.

The generated checks include a same-named function in an unused dependency, scalar and record-returning calls, a typed consumer without a direct call, renamed provider files, and edits where only an unrelated local layout changes. A dependency declaration alone must never appear as evidence of a call.
