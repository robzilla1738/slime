# Slime CI planning

`slime ci --plan --base <rev> --json` produces a read-only prediction. Run it in a Git checkout of the merge candidate. Pass the exact verified comparison commit. Keep the full CI matrix running during evaluation.

The MCP tool `slime_ci_plan` accepts a `base` revision and returns the same JSON prediction from the server’s working tree. It runs no jobs.

```fish
slime ci --plan --base HEAD~1 --json
slime ci --plan --base HEAD
```

The first command compares the parent with the checked-out commit. The second previews local edits. The planner unions the committed diff with modified, staged and untracked non-ignored paths. A rename contributes both names, and a deletion contributes its old name. It uses the explicit comparison endpoints, including a checked-out merge result. It never fetches missing history. A dirty preview identifies HEAD and the path set only. Never use it as a cache key or an immutable revision.

### Replaying a change

For experiments, supply a second endpoint with `--shadow-tip`. The planner compares two committed trees and evaluates those paths against the **current** policy, Cargo workspace and Slime dependencies. It excludes staged, unstaged and untracked paths. Repeat `--assume-changed` to add paths from experiments in isolated source copies. The flag requires `--shadow-tip`.

```fish
slime ci --plan --base HEAD~2 --shadow-tip HEAD~1 --json
slime ci --plan --base HEAD --shadow-tip HEAD --assume-changed apps/slime_shop/payments/src/lib.slime --json
```

These projections identify themselves with `historical_projection: true`, `dirty: null` and an explicit `assumed_changed` list. They cannot establish which checks passed at an earlier revision. Reject projections as inputs to any live scheduling decision.

## Declaring jobs

Place `slime-ci.toml` at the Git root. This is the policy vocabulary for schema version 1.

```toml
version = 1
full = ["tools/", "runtime/"]

[jobs.compiler]
paths = ["compiler/"]

[jobs.library]
packages = ["packages/pricing"]
needs = ["compiler"]

[jobs.web]
paths = ["web/"]
needs = ["library"]

[jobs.native]
paths = ["native/"]
needs = ["library"]

[jobs.docs]
paths = ["docs/"]
needs = ["compiler"]
```

Paths are case-sensitive repository-relative names. End directories with a slash. Use one-line arrays and literal paths. A dot matches the entire repository. Job names are stable check IDs. The file contains no commands. The runner owns the commands and all permissions.

- `paths` identifies direct inputs, including assets, scripts, generated-output consumers and host code. A change to any listed input selects that job.
- `packages` lists Slime package directories. The resolver walks both native and web package graphs and includes each dependency directory. Both private implementation edits and public changes count. Declare every binding and integration consumer with `needs`.
- `cargo = ["my-crate"]` selects a Rust package and its transitive local workspace inputs using `cargo metadata --locked --offline --no-deps --format-version 1`. The wildcard `cargo = ["*"]` selects every workspace package. Declare standalone workspaces, shared generators, build inputs outside the crate and platform scripts separately.
- `needs` contributes two kinds of work. First, changing a producer selects all downstream consumers. Second, each selected job gains all its execution prerequisites. A docs edit schedules the compiler prerequisite without scheduling its unrelated consumers. A private pricing edit schedules both hosts and their prerequisites.

The [repository policy](../slime-ci.toml) maps logical checks to [CI](../.github/workflows/ci.yml) and [the integration suite](../tools/ci.sh). Linux integration groups the existing shell, Node, native and runtime checks. Shop recovery and site checks are separate logical obligations. Keep both independent platform builds whenever WebAssembly determinism is required. Logical checks can share a provider job. A provider must run the entire containing job if it cannot split checks reliably.

## Consuming the plan

`base` and `candidate` are the resolved commit IDs when available. `changed`, `required`, `jobs`, `needs` and `reasons` use deterministic ordering. Run prerequisites before dependents. A reason identifies a matching path, changed producer or required prerequisite. These are predictions. The CLI never reports a test as passed.

**A full plan takes precedence over every list.** If `full` is true, run the provider's complete trusted suite, even when the candidate policy is missing, invalid or contains fewer jobs. Treat malformed JSON, process failure, a mismatched candidate, an unknown version or a missing plan the same way. No job may infer that an empty array is permission to skip. Inspect `fallback_reasons` for missing Git history, unclassified paths, invalid graphs or shared inputs. Workflows, the policy, package manifests, build.rs, toolchain pins and lockfiles require full coverage.

Version 1 always emits `shadow_only: true` and `summary_required: true`. A successful planner exit means it emitted a plan, including a possible full fallback. The provider must independently run an unconditional summary that rejects any missing, failed or cancelled required result. No workflow or shared cache is enabled by this command.

## Qualification

Run the focused integration checks and the real repository policy test.

```fish
cargo test --locked -p slime-cli --test ci_plan
cargo test --locked -p slime-cli --bin slime ci::tests
```

These checks cover a failing Slime customer, package and Cargo dependencies, mixed edits, a synthetic merge, moved and missing inputs, projection isolation, fallback handling, and selected repository paths.

### Local shadow campaign

**Keep every provider job running.** The [recorded run](../bench/v06/ci/apple-m5-max.jsonl) met the local sample sizes in the [roadmap](v0.6-roadmap.md#correctness-gates). The planner selected 1,511 of 1,600 possible logical checks across 100 repository diffs. Only 89 checks (5.6%) were candidates for omission. Checks cost different amounts and share provider jobs, so this result gives no estimate of time or money saved.

| Evidence | Result |
| --- | --- |
| Consecutive first-parent diffs ending at `97d9aeb78ffc47c645c399db48c790488e6fe694` | 100 diffs with 93 distinct path sets. 84 touched multiple paths and 47 touched multiple top-level areas |
| Merge candidates | 43 merges, including 36 whose resulting tree differed from a secondary parent's tree |
| Historical projections | Zero missing obligations in the [independent minimum checklist](../bench/v06/ci/obligations.mjs) |
| All 16 checks selected | 86 of 100. Shared inputs forced 47 full plans and unclassified paths forced five. Dependency expansion selected all checks on 34 more |
| Planted failures | 20 distinct dependency changes, zero missed failing customers, zero full plans. The other customer passed all 20 times |
| Independent detections | All 20 C probes failed at the expected assertion. The VM suites detected 18 faults. They missed HTTP 202 on a fresh checkout and a retry with a different SKU |

The [driver](../bench/v06/ci/shadow.mjs) checks the planner's paths against a separate `git diff-tree` enumeration. It compares required checks with a manually reviewed table that reads neither the policy nor the planner's graph. The sample is compiler-heavy, with 82 diffs touching `crates/`. This part of the campaign assesses path and dependency coverage. It does not rerun historical workflows or infer historical test failures.

For the [20 controls](../bench/v06/ci/controls.mjs), the driver starts with a clean passing baseline, then changes one dependency in each fresh copy. Three mutations affect the Shop catalog, seven affect payments and ten affect order policy. Every case runs both full application VM suites with zero test reuse, rebuilds both static libraries and links and runs independent [Shop](../bench/v06/ci/shop.c) and [Importer](../bench/v06/ci/importer.c) clients before asking the planner what to run. Removing the failing customer from a prediction must make the comparison report a miss. These clients exercise generated C APIs on one macOS ARM64 machine. Recovery, network service and cross-platform checks were evaluated as scheduling obligations only.

Reproduce from the repository root with Git history through the anchor and its 100th ancestor, Node 22.13 or newer, Cargo, a C compiler and the normal Slime release build prerequisites. The harness reports its temporary fixture directory on stderr. The JSON Lines file records hashes for the binaries, sources, manifests, harness and policy, followed by each observation and a final summary. Require exit code zero and a summary row. Changes to the graph or customer tests can change the measurements.

```fish
cargo build --locked --release -p slime-cli --bin slime
node bench/v06/ci/shadow.mjs target/release/slime > target/ci-shadow.jsonl
tail -n 1 target/ci-shadow.jsonl
```

Before enabling skips, compare live predictions with **all** actual provider results on the exact merge candidates, validate the unconditional summary, and retain independent full runs. The current planner works at package and declared input granularity. Function-level impact, generated-output provenance and provider qualification remain open.

### Follow-up after adding receipt assertions

The VM suite now verifies a new checkout returns 201 and a retry with a mismatched SKU returns 409 without changing inventory or the ledger. A [second frozen run](../bench/v06/ci/apple-m5-max-shop.jsonl) repeated all 100 comparisons and all 20 injected failures. Both the native clients and VM suites detected 20/20. Selection remained unchanged. The two added assertions were informed by the first campaign, so this is a regression check on known faults.
