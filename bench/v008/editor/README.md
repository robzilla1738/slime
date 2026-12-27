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

## Try the source jumps

In a trusted workspace with the development CLI on your path, run **Slime: Review Package or File Changes** from the command palette. Select a baseline and a candidate (`.slime` or `slime.toml`), then a `.case` file. Search by call, provider, consumer, effect or changed record. Select a line to reveal its source. The jump lands on the first token of the declaration, which can be an attribute. Choose **Open full JSON report** to inspect all observations.

The file labels are logical package paths. The extension matches their suffix and SHA-256 against workspace documents. It asks you to choose between identical copies or locate a dependency outside the workspace. It checks the actual text again before navigating. Edited documents and invalid UTF-8 offsets cannot send the cursor to a stale location. Saving an edit to another input can still invalidate the analysis. Run the comparison again after edits. Earlier CLI versions without source SHA-256 can only display the JSON.

To run a real extension-host check, provide a local VS Code compatible executable and a development CLI. The script starts an isolated editor profile with a generated copy of Slime Importer. It tests activation and actual selections on the caller and changed record. Interactive file dialogs and accessibility still require a user trial.

```fish
bash bench/v008/editor/host.sh /path/to/editor target/debug/slime
```
