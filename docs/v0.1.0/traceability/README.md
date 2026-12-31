# Q07 handoff · partial inherited obligation inventory

Paused 2026-12-31 on branch `v0.1.0/work/Q07-reconcile-every-inherited-promise`.
Resume from that branch after claiming Q07. No candidate has been scored and no
release decision has been made.

[The catalog](../../../tools/traceability/catalog.py) reads Git objects pinned
at integration `6788a5b27a52cc5809d277e7c8baacfcb5461771`. Keep that history
available locally. [The issue snapshot](issues.json) records the six GitHub
issues returned by `repo:robzilla1738/slime is:issue` on 2026-12-31 and
73 routed findings. Refresh it against the live issue list before submission.

From the repository root, inspect the register with Python 3 and Git.

```sh
python3 -B -c 'import sys,collections; sys.path.insert(0,"tools/traceability"); import catalog; rows=catalog.build(); print(len(rows),collections.Counter(k.split("/")[0] for k in rows)); print(catalog.digest(catalog.encode(rows)))'
python3 -B -c 'import sys,json; sys.path.insert(0,"tools/traceability"); import catalog; print(json.dumps(catalog.build(),indent=2,sort_keys=True))'
```

The first command produced 2,015 records with SHA-256
`a9bf08f3acc8d54f7eca91e543fb3940fd54503f59a3e494b8534eab895f6bde`.
They include the 28 audited tickets, 177 order dependency records, 427 coverage
entries, 312 historical Windows repairs and 377 capability entries. Categories
overlap. Treat every entry as open. A control points to a starting check.
Earlier passes, repairs, package rehearsals and unavailable targets cannot
stand in for a run on the requested candidate.

## Remaining work

1. Audit the boundaries of the extracted corpus against the original orders,
   handoff notes and prior failures. Check all manually routed issue claims.
   Keep missing original inputs explicit. Do not invent missing case IDs.
2. Add a reproducible candidate report with immutable per-item proof, host
   and prerequisites, control drift detection and visible unresolved reasons.
   Keep declines distinct from pending trials. Keep publication separate from
   packaging checks.
3. Test dropped or changed obligations, stale evidence, duplicate receipts,
   unsupported hosts and attempts to clear many entries with one suite result.
4. Record focused commands and results in the Q07 order evidence page, then
   submit for independent review. No submission or gate changes in this checkpoint.
