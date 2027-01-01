# Slime Governance and Lifecycle Policies

## 1. Source edition compatibility

Normative reference: `docs/spec/10-editions-and-compat.md`.

- Editions (`0.4`, `0.5`, `2026`) are tracked **per file** (`slime.toml` `edition = "..."`).
- A single dependency graph may mix editions cleanly: old consumers keep their pinned edition while new consumers adopt newer editions.
- Every breaking syntax/semantic shift requires a safe idempotent rewrite in `slime fix --edition <VER>` previewable via `--plan`.
- Removal of a legacy edition requires at least one full minor release cycle with deprecation warnings before opt-in removal.

## 2. Proposal review (RFC process)

1. Copy `docs/rfcs/TEMPLATE.md` to `docs/rfcs/NNNN-short-title.md`.
2. Specify affected `SL-*` rule IDs (`docs/spec/rules.toml`), Core Slime correspondence (`formal/semantics/CORE-SLIME.md`), capability/unsafe impact, compatibility, rollback, and fail-closed negative tests.
3. Acceptance requires: independent review, passing targeted proof, zero unapproved weakening of guarantees, and spec update in the same merge queue.
4. Small bug fixes, package additions, and internal refactors with zero public contract change skip RFCs.

## 3. Feature experiments

- Unfinished language/runtime experiments must sit behind explicit opt-in flags or `@experimental` gates and emit warnings when enabled.
- Experimental syntax in prose must be labeled **proposed** until merged and verified by `tools/check_docs_codeblocks.sh`.
- Experimental flags may never silently alter default output, ABI layout, or safety checks.

## 4. Regression bisection

Bisect regressions deterministically with portable cases (`.slimerun`, `.slimecase`, or a minimal `.slime` reproducer):

```sh
git bisect start <bad-rev> <good-rev>
git bisect run bash -c '
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo run --locked --offline -p slime-cli --bin slime -- test repro.slime --backend vm
'
git bisect reset
```

Keep each bisect step free of network calls and record the culprit commit hash and minimized regression test in the fix PR.

## 5. Backport policy

- Frozen release lines (`v0.0.9/integration`, `v0.0.10/integration`) are **never modified**.
- Repairs land on `v0.1.0/integration` via normal merges (never squash/force-push).
- Backports to a maintained release branch accept **security, data-loss, and soundness fixes only**; no new features or ABI breaks.

## 6. Package ownership

Every package under `packages/` must declare:
- Minimal `edition` and explicit `capabilities = []` (or justified capability list) in `slime.toml`.
- Zero `unsafe`/`trusted` code unless isolated, documented, and audited.
- Runnable consumer tests under `tests/` passing on VM and JIT (`slime test <pkg>/tests`).
- Named owner(s) and deprecation path before any public API removal.

## 7. Supported versions and stability matrix

Derived strictly from `docs/spec/generated/facts.json` (checked by `tools/y11/verify_y11.py`):

| Surface | Current | Stability tier | Compatibility guarantee |
| --- | --- | --- | --- |
| Compiler & workspace | `0.0.10` | pre-1.0 preview | Edition-gated migrations; `docs/spec/09-abi-and-stability.md` |
| CLI subcommands | `52` | preview | JSON schema versioning on `--json` commands |
| Standard library (`std.*`) | `57` | preview | Additive changes preferred; deprecation before removal |
| Workspace packages | `58` | package-scoped | Consumer tests + `slime.toml` semver |
| Registered targets | `29` | tiered | See `docs/spec/generated/targets.md` |
| Diagnostic catalog | `274` | additive | Stable codes (`E0xxx`, `E_*`); `slime explain` offline |
| Core Slime rules | `11` | normative | `formal/semantics/CORE-SLIME.md` + `docs/spec/rules.toml` |
| Replay / device formats | `SLMRUN02`, `SLMCASE2`, `SLMDEVR1` | versioned | Strict magic + SHA-256 + unknown-key rejection |
| C ABI | `v1` | versioned | Checked layout; `docs/spec/generated/trap-codes-and-abi.md` |

## 8. Incident response

Follow `SECURITY.md` for disclosure discipline (note: private contact address remains an open owner item under `C06`).

1. **Triage & isolate:** capture a minimal reproducible `.slimerun` or `.slimecase` offline; never post live keys or customer data publicly.
2. **Contain:** disable the affected route or flag explicitly (fail closed — never silently fall back).
3. **Fix & prove:** add the failing regression test first, patch the root cause, verify across reachable engines.
4. **Communicate & rollback:** publish exact affected versions, safe workaround, and reversible rollback steps.

## 9. Deprecation diagnostics

- Deprecated APIs emit a warning diagnostic naming the replacement and earliest removal version.
- Where mechanical, provide a safe rewrite in `slime fix --plan`.
- Never silently change the meaning of an existing symbol; add a new symbol (`score_v2`) alongside the old one (`score_v1`) so old and new consumers coexist on one dependency graph (see `tools/y11/sample_ext/dep_graph/`).
