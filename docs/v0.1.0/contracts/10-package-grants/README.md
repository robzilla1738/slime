# 10 · Package manifest and grants

- Contract: `slime.package`
- Version: **1**
- Encoding: canonical JSON envelope
- Sides: **A** `sides/a.py` (manifest resolver) → **B** `sides/b.mjs` (grant enforcer)
- Unblocks: L01, P01, P02; explicit capability and trusted escalation control at package edges

## Types

- Catalog capabilities (v1): `Fs`, `Net`, `Db`, `Clock`, `Env`, `Input`, `Gpu`, `Random`, `Stdio`.
- `ManifestPackage { name, version:"x.y.z", edition:"0.4"|"0.5", trusted:bool, requires: string[] }` — `requires` is the package's own direct capability set, sorted and unique; `trusted` marks audited foreign code.
- `DepSource { kind:"path"|"vendor"|"git"|"registry", value:string }`.
- `Grant` objects, duplicate-free and sorted by canonical JSON within an edge:
  - `{"capability":"Fs","root":string,"readonly":boolean}`
  - `{"capability":"Net","host":string,"mode":"connect"|"listen","port":1..65535}`
  - `{"capability":"Db","path":string}`
  - `{"capability":"Env","names":[string]}` (sorted unique)
  - `{"capability":"Clock"|"Input"|"Gpu"|"Random"|"Stdio"}`
- `Edge { parent, alias, child, source:DepSource, capabilities:string[], grants:Grant[], allow_trusted:boolean }`. `capabilities` is a legacy capability-name grant; structured `grants` also grant their named capability. Edges are sorted by `(parent, alias)`; package names are sorted; one package per name.
- Wire payload: `{ root, packages: ManifestPackage[], edges: Edge[] }`.

Enforcer rules:

1. Validate package/edge shapes, catalog names, semver-like versions, grant shapes and canonical order (`E_PACKAGE_STRUCTURE`, `E_PACKAGE_CAPABILITY_UNKNOWN`, `E_PACKAGE_GRANT`, `E_PACKAGE_NONCANONICAL`).
2. Every edge endpoint and the root must exist (`E_PACKAGE_UNKNOWN`); the reachable graph must be acyclic (`E_PACKAGE_CYCLE`).
3. For every edge `parent -> child`, `granted = set(capabilities) ∪ {g.capability}` must cover the **transitive** capabilities required by `child` and everything under it; otherwise `E_PACKAGE_CAPABILITY`.
4. For every edge, if the trusted closure of `child` (child or any descendant with `trusted:true`) is non-empty, `allow_trusted` must be true; otherwise `E_PACKAGE_TRUSTED`.
5. On success return `{admitted:true, root, closure, edge_grants, grants}` where `closure` is the reachable package list in name order, `edge_grants["p->c"]` is the sorted granted capability set and `grants` lists each structured grant with its edge.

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

## Tiny stub

- `sides/a.py` validates the raw manifest graph, normalizes/sorts packages, requires, edges, capabilities and grants, and emits canonical wire. It rejects unknown capabilities (`E_PACKAGE_CAPABILITY_UNKNOWN`), bad versions (`E_PACKAGE_STRUCTURE`) and malformed/empty grants (`E_PACKAGE_GRANT`).
- `sides/b.mjs` validates canonical wire, finds cycles, computes transitive capability and trusted closures, checks every edge's grants, and returns the admission summary. Missing structural/trusted grants use `E_PACKAGE_CAPABILITY` / `E_PACKAGE_TRUSTED`.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Turn off `allow_trusted` on `app->metrics` → `E_PACKAGE_TRUSTED`; clear the structured grants on `app->files` → `E_PACKAGE_CAPABILITY`; point `files->helper` at a missing package → `E_PACKAGE_UNKNOWN`; make `app->files` point back to `app` → `E_PACKAGE_CYCLE`.
- Unknown capability in `requires` → `E_PACKAGE_CAPABILITY_UNKNOWN`; empty version → `E_PACKAGE_STRUCTURE`; Fs grant with empty root → `E_PACKAGE_GRANT`.
