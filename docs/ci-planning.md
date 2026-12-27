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

## v0.0.8 offline provider audit

**Selection stays advisory.** The [auditor](../bench/v008/ci/audit.py) only reads local files and Git objects. Keep every provider job and every release qualification running. It neither requests provider access nor installs a workflow, changes caches or grants skip permission. The earlier historical replay cannot supply these observations. No qualifying provider campaign ships with this tool.

Use Python 3.11 or later and Git with `--no-lazy-fetch`. Run from the repository root. The [protocol tests](../bench/v008/ci/test_audit.py) use 100 **synthetic** comparisons plus 20 **synthetic** controls. They exercise missed failures, an expired review, mismatched job attempts, unavailable jobs and the full-suite switch. Synthetic data cannot enter the provider CLI.

```fish
python3 -B bench/v008/ci/test_audit.py -v
python3 -B bench/v008/ci/audit.py evidence/manifest.json --manifest-sha256 $reviewed_digest --planner target/release/slime > target/ci-audit.json
python3 -B bench/v008/ci/audit.py evidence/manifest.json --manifest-sha256 $reviewed_digest --planner target/release/slime --force-full > target/ci-disabled.json
```

Exit 0 means the supplied sample was structurally complete and no missed failures were observed in that mode. Exit 1 identifies missed failures. Exit 2 is inconclusive. Never replace a failed normal audit with a forced-full pass. The switch rehearses the projection with all checks retained. It changes no scheduling.

### Evidence handoff

A trusted collector outside the candidate checkout must capture the original clean prediction before any full job finishes. Collect all results, including ordinary failures. Never rerun the planner retrospectively for old outcomes. Freeze a representative sample and runner weights before evaluation. Have an independent reviewer reconcile the complete inventory against provider records, check the policy and job mapping, verify the summary ran unconditionally, and pass the reviewed manifest SHA-256 separately. **A digest from the same untrusted bundle cannot establish provenance.** The auditor cannot verify a provider identity, coverage of the sampling frame or causal independence of mutations from local bytes alone.

Use UTF-8 JSON. All timestamps and elapsed durations use integer milliseconds. Timestamps are Unix time. Hashes are lowercase SHA-256 over exact file bytes unless specified. Git revisions are full 40-character commit IDs. The fixture constructors in the protocol tests illustrate the shape.

- `manifest.json` contains `schema: "slime-ci-shadow/1"`, `kind: "provider"`, `reviewed_ms`, `expires_ms`, `planner_sha256`, `weights` and the chronological `pairs` array. Use positive relative runner-minute weights for `linux`, `macos`, `windows-msvc` and `wasm-determinism` from the reviewed rate sheet. Pin the exact planner binary supplied on the command line.
- Each pair contains `candidate`, `base`, positive integer `run_id` and `attempt`, boolean `release`, `workflow_sha256`, `policy_sha256` and `sha256` of the adjacent `<candidate>.json`. Bind the workflow and policy to the candidate's `.github/workflows/ci.yml` and `slime-ci.toml`. Release rows always retain all jobs. The auditor checks the local Git diff, including both names of a rename. Supply complete local history.
- For at least 20 extra control pairs, add `seed` with `producer`, downstream logical `consumer`, failing provider `job` and `mutation_sha256`. Compute the latter over raw bytes of `git diff --raw -z --no-abbrev --no-renames --no-ext-diff --no-textconv BASE CANDIDATE --`. Each control needs a distinct passing ordinary candidate as its base and a distinct mutation. Verify independently that the change actually caused the specified downstream failure. Controls never contribute to savings.
- Each candidate file repeats the pair identity, release flag, workflow and policy hashes, plus `planner_sha256`. Include the unmodified `plan` from `slime ci --plan --base <base> --json`, `ready_ms` for the common runner-ready origin, `planned_ms` when the Linux prediction finished, `full_suite: true`, `jobs` and `summary`. A missing, dirty or projected plan is ineligible. A valid full fallback is measurable.
- Key `jobs` by all four provider IDs. Each entry repeats `candidate`, `run_id`, `attempt` and supplies `completed: true`, `start_ms`, `end_ms`, `cache_ms` contained within that interval, `result` of `success` or `failure`, and `failed_checks` listing each failing logical ID, empty on success. Never substitute zero for missing cache telemetry. A cancelled, skipped or blocked dependent job leaves an incomplete observation. Do not silently discard such a run or infer its result.
- The independent `summary` repeats the same candidate, run and attempt, with `unconditional: true`, `end_ms` and the aggregate `result`. Require failure if any full job failed. An unclassified provider failure, missing summary or changed job map requires review before the evidence can be used.

### Independent path checks

Pass the full comparison SHA to `--base` when collecting evidence. The auditor
checks `base_requested` as well as the resolved endpoints. It reads manifests
from the candidate Git tree and reconstructs the local dependency graph without
running Cargo or the candidate compiler. It checks direct owners for each
changed path, downstream jobs, and setup prerequisites. This includes local
Cargo build, dev and target dependencies plus the native and web Slime graphs.
The current reader supports explicit workspace members and repository-local
packages. Unsupported or unresolved inputs require full fallback.

The auditor binds the provider map to the workflow digest in
`REVIEWED_WORKFLOW`. Changes to steps under an existing job name still need
review. Check the runner map, dependencies and workload before updating the
digest and running `python3 -B bench/v008/ci/test_audit.py`. Keep prior
observations with their original verifier revision. The synthetic tests cannot
supply provider minutes or authorize a skipped job.

### Reading the projection

A provider job contributes its **entire** duration whenever any mapped check is selected. The cross-host comparison also requires both Linux and macOS. An omitted failing logical check counts as a miss even if another check retained its provider. Unknown inputs and changed shared files require full coverage. Review the conservative `GROUPS` mapping in the auditor whenever workflow steps change, including changes within an existing job ID.

Weighted minutes sum elapsed job minutes multiplied by runner weights. Cache maintenance inside each job is reported separately and already charged. The projection adds the full Linux planning interval once. Wall time runs from readiness until the last job finishes. The projection preserves observed job start offsets and adds the planner delay. Neither calculation measures a skipped run, queue savings, billing rounding, external cache storage or altered contention. Review actual and projected wall medians and p95, fallback fraction, path areas, distinct diffs and the chronological observations. The paired 95% interval resamples ordinary candidate rows, assuming independent changes. Related changes need a separate blocked analysis. Compare the projection with the roadmap's 35% target and 70% stretch goal only after checking representativeness and provenance. Zero misses alone does not qualify an optimization.
