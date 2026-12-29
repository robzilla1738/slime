# 12 · Compiler queries

- Contract: `slime.queries`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (incremental query engine stub) → **B** `sides/b.mjs` (independent consumer / LSP verifier)
- Unblocks: H13, B01; one query result and invalidation model for CLI, LSP and incremental builds

## Types

- `Definition { id, signature, body }` — ids unique in a revision and sorted by `id` in wire. `signature_hash = sha256(UTF-8(signature))` lowercase hex and `body_hash = sha256(UTF-8(body))` lowercase hex.
- `TestRef { name, uses: string[] }` — tests sorted by `name`; `uses` sorted unique and referring to definitions of the same revision.
- `Diagnostic { code (^E[0-9]{4}$), severity:"error"|"warning"|"note"|"help", message, def_id }` — `def_id` refers to a definition of the same revision; sorted by `(code, def_id, message, severity)`.
- `Revision { revision:u64, definitions, tests, diagnostics }` — revisions strictly increase.
- `Query { seq:u64, revision, kind:"definition_fingerprints"|"diagnostics"|"affected"|"hover", def_id? }` — `seq` is dense from 1 query order; `def_id` is required for `hover` and absent otherwise.
- `QueryResponse { seq, revision, kind, cache_hit, changed_sigs, changed_bodies, rechecked_defs, result }`.
  - Invalidation of revision `r` is computed against `r-1` when a revision with number `r-1` exists (else against empty): `changed_sigs` lists definition ids whose signature hash changed or that did not exist before; `changed_bodies` ids whose body hash changed or that did not exist before; `rechecked_defs` = sorted unique union.
  - Cache key is `(revision, kind, def_id or "")`; the first query with a key has `cache_hit:false`, an exact repeat has `cache_hit:true`.
  - `definition_fingerprints` result is the sorted array `{id, signature_hash, body_hash}`.
  - `diagnostics` result is the revision's sorted diagnostic array.
  - `affected` result is `{affected_tests:[names]}` where tests whose `uses` intersect `rechecked_defs` are listed sorted.
  - `hover` result is `{id, signature, signature_hash, body_hash}` for `def_id`.
- Wire payload: `{ revisions, queries, responses }` with normalized revisions/queries and Side A answers. Side B re-derives every hash, invalidation list, cache decision and result from the definitions and rejects any disagreement (`E_QUERY_HASH`, `E_QUERY_INVALIDATION`, `E_QUERY_CACHE`, `E_QUERY_DIAGNOSTICS`, `E_QUERY_AFFECTED`, `E_QUERY_STRUCTURE`, `E_QUERY_UNKNOWN_DEF`).
- Side B result (`schema.json` `$defs.result`): `{valid:true, query_count, latest_revision, latest_fingerprints, cache_hit_seqs, changed_bodies_at_latest, latest_affected_tests, latest_diagnostics}` where:
  - `query_count` = number of responses/queries; `latest_revision` = last revision in the sorted revision table;
  - `latest_fingerprints` = fingerprint array computed from the latest revision's definitions;
  - `cache_hit_seqs` = seq numbers of responses with `cache_hit:true`, in order;
  - `changed_bodies_at_latest` = invalidation `changed_bodies` for the latest revision;
  - `latest_affected_tests` = affected test names for the latest revision against its invalidation;
  - `latest_diagnostics` = sorted diagnostics of the latest revision.

### Side A input

Input is `{revisions:[{revision, definitions, tests, diagnostics}], queries:[{seq, revision, kind, def_id?}]}`. Revisions must be strictly increasing positive integers; definitions have unique non-empty ids, unique test names, test uses referencing definitions of the same revision, diagnostics referencing existing definitions and valid codes/severities. Side A normalizes: definitions sorted by id; test `uses` sorted unique then tests sorted by name; diagnostics normalized then sorted by `(code,def_id,message,severity)`; queries must have `seq == index+1`, known kind, known revision, and `def_id` present only for `hover` and existing. It computes fingerprints, invalidation, cache hits and responses, and emits the wire. Errors: `E_QUERY_STRUCTURE`, `E_QUERY_UNKNOWN_DEF`.

## Example

Revision 1 defines `demo::greet` (`fn greet(String) -> String`, body `hello + name`) and `demo::main` (`fn main()`, body `let unused = 1`), with `test_greet` using `greet`, `test_main` using `main`, and warning `E0303` on `main`. Revision 2 changes only `greet`'s body to `hello + name + "!"`.

Queries: v1 fingerprints, v1 diagnostics, v2 fingerprints, v2 affected, v2 hover greet, v2 diagnostics, v2 affected (repeat). Side B verifies every answer and returns:

```json
{
  "valid": true,
  "query_count": 7,
  "latest_revision": 2,
  "latest_fingerprints": [
    {"id": "demo::greet", "signature_hash": "f51049f65d0b3c7ec500346e022bef5e9eed0b70b99c7bc8fbeb3efd8efbc322", "body_hash": "53920b12ebed3abd60db84ead6e342654d87daabcd8601d72ab0508c67fd89ad"},
    {"id": "demo::main", "signature_hash": "635eb842b652ef1ae73abc02ba5b6efdb78044c1181c869feefa9bbce9302e0a", "body_hash": "7124ef435cc9fea1acd3987d4eef0bb8dc4142037c1edf9661f9929bd6c30e60"}
  ],
  "cache_hit_seqs": [7],
  "changed_bodies_at_latest": ["demo::greet"],
  "latest_affected_tests": ["test_greet"],
  "latest_diagnostics": [
    {"code": "E0303", "def_id": "demo::main", "message": "unused local", "severity": "warning"}
  ]
}
```

## Tiny stub

- `sides/a.py` validates revisions/queries/tests, computes SHA-256 fingerprints, diffs each revision against the previous one, serves queries with the exact-key cache, and emits the canonical query log.
- `sides/b.mjs` parses the log, re-validates canonical order and every response independently, then returns the latest summary above.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Body hash tampered in a fingerprint result → `E_QUERY_HASH`; `changed_bodies` dropped on revision 2 → `E_QUERY_INVALIDATION`; repeated affected query marked `cache_hit:false` → `E_QUERY_CACHE`; hover signature altered → `E_QUERY_HASH`; diagnostics result code altered → `E_QUERY_DIAGNOSTICS`.
- Duplicate definition id / duplicate query seq / unknown query kind from input → `E_QUERY_STRUCTURE`; hover on missing definition → `E_QUERY_UNKNOWN_DEF`.
