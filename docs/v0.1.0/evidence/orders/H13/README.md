# H13 · Split the command line tool

Author `birch`. Base `v0.1.0/integration`. Work started at accepted R19
`4cc90f0be8d6851fd5decbd9e62a69d388bea7fd`; after reviewer return, accepted
R19 `277f87ad33db70de63874a77c860d5663b1f65c0` was merged; after the ledger
reopen, newest accepted R19 `3d0dca12b504af23994f5f674a8b4f2900856fd9` was
merged in `36a16dba`. Work branch
`v0.1.0/work/H13-split-the-command-line-tool`.

Code commits: `20b85eef` (declarative command folders, generated registry,
help/agent-tool rendering, goldens), `e366d872` (merge of accepted R19
`4cc90f0b` into the work branch), `9d1f8959` (asset-size fixture path after
the split), `87e58b95` (test-only registry/folder coverage assertion),
`bd593ea4` (merge of accepted R19 `277f87ad`), `7dee3fe3` (review fixes:
ported the two missing `args.rs` tests and removed trailing blank lines at
EOF flagged by `git diff --check`), `dba03fcc` (record the restored test
count), `36a16dba` (merge of accepted R19 `3d0dca12`). This evidence file is
the last commit on top of `36a16dba`.

Machine: macOS 27.3.1 (26C91), Darwin arm64 (Apple silicon), 18 logical CPU
cores. Tool versions: rustc 1.100.1, cargo 1.100.1, Homebrew clang/LLVM
23.1.8, Node 26.15.1, Python 3.15.3, Git 2.56.1. Every Rust command below ran
with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`; no guarded check or
test was skipped or weakened.

## Deliverable

- Every CLI command now lives in its own folder under
  `crates/slime-cli/src/commands/<name>/mod.rs` and exports one
  `COMMAND: CommandSpec` declaration with its `name`, `about`, help blocks,
  `options`, `json` output contract, optional agent tool (name, description,
  schema arguments, handler) and `run` handler.
- `crates/slime-cli/build.rs` scans `src/commands/*/mod.rs` and generates the
  module list and `COMMANDS` registry in `OUT_DIR`. Adding a command means
  adding one new folder (and its golden folder); no existing file changes.
- `crates/slime-cli/src/cli.rs` renders the top-level help, per-command usage,
  MCP schemas and the MCP `tools/list` entries from the same declarations.
  `mcp.rs` no longer has a hand-maintained `TOOLS` table; `tools/call`
  dispatches through the declared handler.
- `crates/slime-cli/src/args.rs` (2211 lines) and the 4126-line
  `src/commands.rs` were removed. Implementations for `new`, `check`, `fmt`,
  `run`, `test`, `build`, `size`, `inspect`, `query`, `dev` and `lsp` moved
  into their command folders; shared compiler helpers live in
  `src/commands/shared.rs`. The other command folders own their declaration
  and dispatch to the existing feature module.
- `crates/slime-cli/tests/cli_command_goldens.rs` plus
  `crates/slime-cli/tests/golden/` preserve help and output goldens for all
  37 commands: `help.txt` per command, `json.txt` for JSON/protocol commands
  or `output.txt` for the four text-only commands, with `args` and fixtures
  reproducing each invocation. Timing fields (`elapsed_ms`, `init_ms`) are
  normalized to `0` in golden comparison so the files stay valid JSON; line
  endings and platform path separators are normalized for cross-platform
  runs; every other byte is compared exactly.
- `crates/slime-cli/tests/asset_size.rs` only updates its fixture path from
  the deleted `src/commands.rs` to `src/commands/shared.rs`; the byte-budget
  assertions are unchanged.
- The two tests that lived in the deleted `args.rs` were ported into
  `crates/slime-cli/src/commands/run/mod.rs`: the parser/help/example
  consistency check (`run_help_lists_and_demonstrates_every_parsed_option`)
  and the filesystem read-only grant reset check
  (`grant_fs_resets_read_only_for_subsequent_grant`). Their assertions are
  preserved against `parse_run` and `cli::usage_for`.

## Before and after proof

The goldens were captured with the baseline release binary built from
`4cc90f0b` (`H13-base-4cc9-slime`,
SHA-256 `0fe022f796ae3f6ae3fa4f4d2963ba65515d1ffd3c571ce4d9aadce738a1d5b7`),
then the refactored branch binary was checked against them.

```sh
git fetch origin
git merge --no-edit origin/v0.1.0/integration
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --release -p slime-cli
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test cli_command_goldens
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --bin slime cli::tests
```

Results: both golden tests pass (`every_command_has_golden_help_and_output`,
`global_help_and_version_match_goldens`, 2/2); the declaration consistency
and dispatch tests pass (2/2 new tests plus the existing `v05_cli` test in
the same filter). A separate alternating run of the baseline and refactored
release binaries over every golden invocation matched 37/37 commands before
and 37/37 after, with identical stdout and exit status; global `--help` and
`--version` goldens are byte-identical to the baseline help/module output.

Targeted CLI integration suites on the merged branch:

```sh
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked \
  -p slime-cli --test cli_e2e --test map_explain_e2e --test v05_cli_unify_e2e \
  --test behavior_diff --test replay_helpers --test agent_kit_e2e \
  --test contracts_v007_sync --test upgrade --test explain_codegen_e2e \
  --test city_diagnostics --test cli_command_goldens
```

Results: all passed (cli_e2e 18/18, map_explain_e2e 3/3, v05_cli_unify_e2e
1/1, behavior_diff 12/12, replay_helpers 16/16, agent_kit_e2e 1/1,
contracts_v007_sync 4/4, upgrade 1/1, explain_codegen_e2e 5/5,
city_diagnostics 3/3, cli_command_goldens 2/2).

Workspace checks:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
node tools/validate_editor.mjs
SLIME_ENFORCE_TIMING=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --workspace --no-fail-fast
```

Results: workspace strict Clippy passed; docs codeblock check passed (71
blocks verified); editor validation passed. The full workspace test run
(`cargo test --locked --workspace --no-fail-fast`) ran 326 test targets:
325 passed (1,579 tests passed, 10 ignored) and the only failure was
`slime-cli --test asset_size`, whose fixture still pointed at the deleted
`src/commands.rs` in that already-compiled binary. After the fixture path
fix in `9d1f8959`, the targeted rerun passed 1/1; no other workspace test
failed.

### Adding a command changes no existing file (plugin control)

A temporary command folder was created without editing any existing file:

```sh
mkdir -p crates/slime-cli/src/commands/h13_probe
cat > crates/slime-cli/src/commands/h13_probe/mod.rs <<'EOF'
use crate::cli::*;
pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: "h13-probe",
    about: "Temporary plugin-control command",
    help: &[HelpBlock { order: 999, text: "  h13-probe [name]                               Temporary plugin-control command" }],
    options: &[],
    json: JsonSpec::None,
    agent: None,
    run,
};
pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    println!("probe:{}", args.join(","));
    Ok(0)
}
EOF
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked -p slime-cli
./target/debug/slime --help | grep -n "h13-probe"
./target/debug/slime h13-probe --help
./target/debug/slime h13-probe alpha beta
```

Results: help gained `h13-probe [name]`; `slime h13-probe --help` printed the
declared block; `slime h13-probe alpha beta` printed `probe:alpha,beta`;
the `git status --porcelain` comparison before and after showed only the new
untracked folder and no changed existing file. Deleting the folder and
rebuilding removed the command from help and made `slime h13-probe alpha
beta` fail with exit 2 and `error: unknown subcommand h13-probe (run slime --help)`
(failing control); the earlier invocation printed
`probe:alpha,beta` with exit 0 (passing control). Incremental build cost was
27.3 s to add and 24.6 s to remove under shared-host load (4.7 s / 5.2 s in
the first window).

### Size and speed against the accepted base

```sh
BASE=/path/to/accepted-base-slime
python3 docs/v0.1.0/evidence/orders/H13/perf_check.py "$BASE" target/release/slime
```

(On this run the baseline binary path was outside the repository; its
SHA-256 and size are recorded above and below.)

| Measurement | Base `4cc90f0b` | New branch | Delta |
| --- | ---: | ---: | ---: |
| CLI binary bytes | 26,521,184 | 26,540,912 | +19,728 (+0.0744%) |
| hello `check` min (9 alternating runs) | 4.03 ms | 4.08 ms | +1.19% |
| dispatch `check` min | 14.08 ms | 14.10 ms | +0.15% |
| shop `check` min | 18.40 ms | 18.32 ms | -0.42% |
| order_service `check` min | 21.89 ms | 21.95 ms | +0.27% |

All check latencies are within the 2% guard and the binary growth is within
the 1% guard in that quiet alternating window. Later reruns while other
agents ran builds/tests (load average 31-53 on the 18-core host) showed
scheduling noise in both directions; the deterministic binary size stayed
identical and CI's quiet-machine perf gate remains the qualification run.
New release binary SHA-256:
`75da7f17f340ee19693e16598a0a2e0647318f78f86de87f49198e0f76792419`.

## Reviewer return fixes

Reviewer `hazel` returned the submitted `c7a440ef` with two blockers, both
fixed in `7dee3fe3`:

1. The deletion of `args.rs` removed two tests. Both are restored as
   meaningful tests in `crates/slime-cli/src/commands/run/mod.rs`:
   `run_help_lists_and_demonstrates_every_parsed_option` discovers literal
   flags from the current `parse_run`, compares them to
   `cli::usage_for("run")`, and parses every documented example with
   `parse_run`; `grant_fs_resets_read_only_for_subsequent_grant` asserts that
   a later `--grant-fs` resets read-only and that `--grant-fs-ro` applies
   only to the preceding grant.
2. `git diff --check` flagged trailing blank lines at EOF in 10 new command
   files; those files now end with exactly one newline.

The crate now has 436 `#[test]` functions (432 at base plus our 4 new tests),
restoring the two lost tests while keeping the new coverage.

Verification on `7dee3fe3`:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --bin slime cli::tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --bin slime commands::run::tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test cli_command_goldens
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test asset_size
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --workspace --all-targets -- -D warnings
git diff --check origin/v0.1.0/integration...HEAD
```

Results: `cli::tests` 3/3 passed, `commands::run::tests` 2/2 passed,
`cli_command_goldens` 2/2 passed, `asset_size` 1/1 passed, workspace strict
Clippy passed, and `git diff --check` exited 0. The review-fix commit changes
only tests and trailing whitespace, so the earlier size/speed measurements
from the same CLI source remain applicable.

## Base refresh after R19 qualification reopen

After the ledger reopen, `3d0dca12b504af23994f5f674a8b4f2900856fd9` was merged
normally into the H13 branch (`36a16dba`), with no conflicts and no changes to
`crates/slime-cli` from the base merge. Focused verification was rerun on the
merged branch:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --test cli_command_goldens
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --bin slime cli::tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-cli --bin slime commands::run::tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --workspace --all-targets -- -D warnings
git diff --check 3d0dca12b504af23994f5f674a8b4f2900856fd9...HEAD
```

Results: `cli_command_goldens` 2/2 passed, `cli::tests` 3/3 passed,
`commands::run::tests` 2/2 passed, workspace strict Clippy passed, and
`git diff --check` exited 0.

## Scorecard rows

- **A01 (Correctness):** 37/37 command help and output goldens match the
  accepted base binary; targeted CLI suites pass; strict workspace Clippy,
  docs-codeblock check and editor validation pass. No test was skipped,
  weakened, or deleted: the two tests from deleted `args.rs` are ported into
  `commands/run/mod.rs` and pass 2/2, and the relocated asset-size fixture
  keeps its original assertions. Workspace test result: 325/326 targets
  passed; the only failure was the stale asset-size fixture path, fixed in
  `9d1f8959` and verified by its passing 1/1 rerun. No other workspace test
  failed.
- **A23 (First-use success):** the CLI now has a single generated source of
  truth for command names, options, help and the MCP agent tool list, all 37
  commands have golden help/output, and a new command needs only a new folder
  (proved by the plugin control). This advances the discoverability and
  toolchain-step prerequisites for A23; the 20-person first-time-developer
  study and offline browser-export proof are external checks not conducted by
  H13 and remain open.

## Remaining risks and open checks

- Independent review from a clean clone is still required, including a new
  command addition attack and a new golden-output case.
- Cross-platform golden comparison is written with line-ending and path
  separator normalization but was executed locally on macOS only; hosted
  Linux/Windows CI must confirm it.
- The pre-existing `bench/v008/ci/test_audit.py` failure (`unreviewed provider
  inventory or workflow`, 4 errors) reproduced unchanged on the older base
  `4cc90f0b`; after absorbing accepted R19 `3d0dca12` it passes 8/8, so it is
  not an open risk from H13 either.
- `bash tools/ci.sh` was not run as one aggregate command locally; its main
  relevant components were run separately above (workspace tests, strict
  Clippy, docs codeblock check, editor validation). The aggregate gate and
  hosted Linux/Windows runs remain open checks for CI and the reviewer.
