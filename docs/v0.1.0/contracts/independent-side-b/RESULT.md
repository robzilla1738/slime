# H02 independent Side B verification (aster)

Branch: `v0.1.0/work/H02-independent-side-b` (based on H02 commit `d93ad420d48458ad495df69c2dcfe8c9067b66a2`).

Independence statement: I wrote every `.mjs` file in this directory fresh from each contract's
`README.md`, `schema.json`, `contract.json`, `example.json`, `VERSIONING.md` and `join.py`.
I did not read any contract's `sides/a.py` or `sides/b.mjs`, did not inspect their git history,
and did not read the H02 evidence implementation sections.

## Fresh Side B files

- `01-mir-verify.mjs`
- `02-effects-resolve.mjs`
- `03-traits-resolve.mjs`
- `04-reflection-eval.mjs`
- `05-record-replay.mjs`
- `06-snapshot-restore.mjs`
- `07-kernel-gpu.mjs`
- `08-tasks-machine.mjs`
- `09-diagnostics-render.mjs`
- `10-package-enforce.mjs`
- `11-host-responder.mjs`
- `12-queries-verify.mjs`

## Result

12/12 contracts join on the first join with the independent Side B and all negative controls
pass. No spec ambiguities or author-side/contract bugs were found.

Exact command pattern run from this worktree (one per contract, substituting `<dir>` and `<file>`):

```sh
python3 docs/v0.1.0/contracts/join.py --only <dir> --replace-b docs/v0.1.0/contracts/independent-side-b/<file>
```

Observed per-contract output:

```text
PASS 01-mir-2  slime.mir v2 (json, oneway)  controls=10  first_join=ok
PASS 02-effect-rows  slime.effects v1 (json, oneway)  controls=9  first_join=ok
PASS 03-trait-identity  slime.traits v1 (json, oneway)  controls=9  first_join=ok
PASS 04-comptime-reflection  slime.reflect v1 (json, oneway)  controls=10  first_join=ok
PASS 05-record-format-2  slime.record v2 (binary, oneway)  controls=9  first_join=ok
PASS 06-snapshot-format  slime.snapshot v1 (binary, oneway)  controls=7  first_join=ok
PASS 07-kernel-ir  slime.kernel v1 (json, oneway)  controls=13  first_join=ok
PASS 08-task-runtime  slime.tasks v1 (json, oneway)  controls=11  first_join=ok
PASS 09-diagnostics  slime.diagnostics v1 (json, oneway)  controls=11  first_join=ok
PASS 10-package-grants  slime.package v1 (json, oneway)  controls=13  first_join=ok
PASS 11-platform-host  slime.host v1 (json, handshake)  controls=14  first_join=ok
PASS 12-compiler-queries  slime.queries v1 (json, oneway)  controls=13  first_join=ok
```

Total negative controls rejected: 130. Each run also printed
`PASS 1 selected contract(s); <controls> negative controls rejected;` and exited 0.
