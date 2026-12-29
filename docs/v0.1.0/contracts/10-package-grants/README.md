# 10 · Package manifest and grants

- Contract: `slime.package`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (manifest resolver) → **B** `sides/b.mjs` (grant enforcer)
- Unblocks: L01, P01, P02; explicit capability and trusted escalation control at package edges

## Types

- Catalog capabilities (v1): `Fs`, `Net`, `Db`, `Clock`, `Env`, `Input`, `Gpu`, `Random`, `Stdio`.
- `ManifestPackage { name, version:"x.y.z", edition:"0.4"|"0.5", trusted:bool, requires: string[] }` — `requires` is the package's own direct capability set, sorted and unique; `trusted` marks audited foreign code.
- `DepSource { kind:"path"|"vendor"|"git"|"registry", value:string }`.
- `Grant` objects, duplicate-free and sorted by canonical JSON within an edge:
  - `{"capability":"Fs","root":string,"readonly":boolean}` (`root` non-empty)
  - `{"capability":"Net","host":string,"mode":"connect"|"listen","port":1..65535}`
  - `{"capability":"Db","path":string}`
  - `{"capability":"Env","names":[string]}` (sorted unique non-empty names)
  - `{"capability":"Clock"|"Input"|"Gpu"|"Random"|"Stdio"}`
- `Edge { parent, alias, child, source:DepSource, capabilities:string[], grants:Grant[], allow_trusted:boolean }`. `parent` and `child` are package names; `alias` is the dependency key in the parent manifest. In v1 Side A input maps each dependency alias to the package of the same name, so `child == alias` for Side A output; a manually crafted wire may differ, and **edge keys always use `parent + "->" + alias`** (never `child`).
- Wire canonical order: packages sorted by `name`; edges sorted by `(parent, alias)` with unique `(parent, alias)` pairs; `capabilities` sorted unique catalog names; `grants` sorted by canonical JSON and unique; duplicate edge/capability/grant order violations fail `E_PACKAGE_NONCANONICAL`.
- Wire payload: `{ root, packages: ManifestPackage[], edges: Edge[] }`.

### Enforcer rules

1. Validate package/edge shapes, catalog names, semver-like versions, grant shapes and canonical order (`E_PACKAGE_STRUCTURE`, `E_PACKAGE_CAPABILITY_UNKNOWN`, `E_PACKAGE_GRANT`, `E_PACKAGE_NONCANONICAL`).
2. `root` must name an existing package; every edge's `parent` and `child` must name existing packages (`E_PACKAGE_UNKNOWN`). The **entire** package graph (including packages not reachable from `root`) must be acyclic (`E_PACKAGE_CYCLE`).
3. Define `required(child)` = `child.requires` plus the union of `required(grandchild)` over all outgoing edges of `child`. For **every edge in the payload** (reachable from `root` or not), `granted = set(edge.capabilities) ∪ {g.capability for g in edge.grants}` must contain `required(edge.child)`; otherwise fail `E_PACKAGE_CAPABILITY`.
4. Define `trusted_closure(child)` = `{child}` if `child.trusted` else empty, plus the union of `trusted_closure(grandchild)` over all outgoing edges of `child`. For **every edge** (reachable or not), if `trusted_closure(edge.child)` is non-empty then `edge.allow_trusted` must be true; otherwise fail `E_PACKAGE_TRUSTED`.
5. Side B result (`schema.json` `$defs.result`):
   - `admitted: true`, `root` copied from payload.
   - `closure`: package names reachable from `root` (following all edges), sorted.
   - `edge_grants`: object with one key per edge in the payload, including unreachable edges; key is `parent + "->" + alias`; value is the sorted unique list of granted capabilities (`capabilities` plus grant capabilities).
   - `grants`: every structured grant from every edge, each as `{edge: parent+"->"+alias, grant}`, sorted by `(edge, canonical_json(grant))`.

### Side A input

Input is `{root, packages: {<name>: {version, edition, trusted, requires, dependencies: {<alias>: {source:{kind,value}, capabilities, grants, allow_trusted}}}}}`. Side A validates shapes, catalog names and grant fields, sorts/deduplicates `requires`/`capabilities`/`grants` as canonical wire, sets `child = alias`, sorts packages by name and edges by `(parent, alias)`, and emits the wire. Errors: `E_PACKAGE_STRUCTURE`, `E_PACKAGE_CAPABILITY_UNKNOWN`, `E_PACKAGE_GRANT`.

## Example

Root `app` depends on `files` (structured Fs grant `{root:"/data",readonly:true}`, `allow_trusted:false`) and `metrics` (`capabilities:["Clock"]`, `allow_trusted:true`); `files` depends on `helper` with `capabilities:["Fs"]`. `files` and `helper` require `Fs`; `metrics` is `trusted:true` and requires `Clock`; `app` requires `Clock`. Every edge covers its child's transitive capabilities and trusted closure, so Side B returns:

```json
{
  "admitted": true,
  "root": "app",
  "closure": ["app", "files", "helper", "metrics"],
  "edge_grants": {
    "app->files": ["Fs"],
    "app->metrics": ["Clock"],
    "files->helper": ["Fs"]
  },
  "grants": [
    {"edge": "app->files", "grant": {"capability": "Fs", "readonly": true, "root": "/data"}}
  ]
}
```

An extra wire case changes `app`'s first edge alias to `doc_files` while its child remains `files`; the key is `app->doc_files` (alias), proving the key definition.

## Tiny stub

- `sides/a.py` validates the raw manifest graph, normalizes/sorts packages, requires, edges, capabilities and grants, and emits canonical wire.
- `sides/b.mjs` validates canonical wire, detects cycles across all packages, computes transitive capability and trusted closures, checks **every** edge's grants, and returns the admission summary.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Turn off `allow_trusted` on `app->metrics` → `E_PACKAGE_TRUSTED`; clear the structured grants on `app->files` → `E_PACKAGE_CAPABILITY`; point `files->helper` at a missing package → `E_PACKAGE_UNKNOWN`; make `app->files` point back to `app` → `E_PACKAGE_CYCLE`.
- Add an unreachable package `extra` and edge `extra->helper` with no grants while `helper` requires `Fs` → `E_PACKAGE_CAPABILITY`.
- Unknown capability in `requires` → `E_PACKAGE_CAPABILITY_UNKNOWN`; empty version → `E_PACKAGE_STRUCTURE`; Fs grant with empty root → `E_PACKAGE_GRANT`.
