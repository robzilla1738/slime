# 02 · Effect rows and providers

- Contract: `slime.effects`
- Version: **1** (no converter yet; any change bumps and adds one)
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (effect row builder / checker) → **B** `sides/b.mjs` (provider resolver)
- Unblocks: H08, L01, L06, S01

## Types

- `EffectAtom { namespace: string, name: string, args: string[] }` — one effect such as `fs.read` or `io.console`; `args` are canonical sorted unique strings (for example a region or binding key).
- `EffectRow { effects: EffectAtom[], open: bool }` — a normalized row. `effects` is sorted by `(namespace, name, args)` (UTF-8 keys; `args` compared element-wise) with duplicates removed. `open=true` means an unproduced tail row variable remains; a public entry point emits `open=false`.
- `Provider { id, kind: "host"|"pure"|"simulated", target, handles: EffectAtom[], deterministic: bool }`. `handles` is a sorted, deduplicated atom list. Providers in a scope are sorted by `id`; the first provider (sorted by `id`) that handles an atom binds it and later matching providers are ignored for that atom.
- `ProviderScope { target, entry, row, providers[] }` — the wire payload. `target` is `native`, `web`, `wasm`, `vm` or `replay`.
- Row algebra: `union` is sorted deduplicated set union; `minus` removes exactly matching atoms; handler matching is exact on `(namespace, name, args)`. `EffectResolution { entry, complete, residual: EffectAtom[], bindings: {effect: EffectAtom, provider: string}[] }` is Side B's result (`$defs.result`): `bindings` and `residual` follow row order, `complete = residual.length == 0`.

Invariants:

1. Rows and provider handler lists in wire must be canonical (sorted, no duplicates); receivers reject unordered or duplicate atoms with `E_EFFECT_NONCANONICAL`.
2. Every provider in a scope must name the same `target` as the row request (`E_EFFECT_PROVIDER_TARGET`); provider ids must be unique and sorted (`E_EFFECT_PROVIDER` / `E_EFFECT_NONCANONICAL`).
3. A closed row must be fully handled by the provider scope (`E_EFFECT_UNHANDLED`); an open row may return an explicit residual with `complete=false`.
4. All reachable functions from `entry` contribute their declared effects; a call to an unknown function fails at source check (`E_EFFECT_UNKNOWN_CALL`).

### Side A input

Input is `{target, entry, functions: {<name>: {declared: ["namespace.name"...], calls: ["<fn>"...]}}, providers: Provider[]}`. Declared effect strings must have exactly one dot (`E_EFFECT_ATOM`). Side A walks the call graph from `entry`, unions reachable declared atoms, validates providers and emits a sorted/deduplicated canonical scope with `open:false`; bad provider entries fail `E_EFFECT_PROVIDER`, bad input shape `E_EFFECT_INPUT`.

## Example

Side A receives a small call graph (`main` declares `io.console` and calls `read_cfg` and `log`; `read_cfg` declares `fs.read`), entry `main`, target `native`, and providers `p.fs` and `p.console`. It emits a closed row with `fs.read` and `io.console`, sorted, plus the two providers. Side B returns:

```json
{
  "entry": "main",
  "complete": true,
  "residual": [],
  "bindings": [
    {"effect": {"args": [], "name": "read", "namespace": "fs"}, "provider": "p.fs"},
    {"effect": {"args": [], "name": "console", "namespace": "io"}, "provider": "p.console"}
  ]
}
```

## Tiny stub

- `sides/a.py` walks the call graph from `entry`, unions declared atoms, sorts/dedupes the row, validates provider entries sorted by `id`, and emits the scope.
- `sides/b.mjs` validates canonical order, target equality and provider shape (`E_EFFECT_STRUCTURE`, `E_EFFECT_PROVIDER`, `E_EFFECT_NONCANONICAL`), matches atoms to the first provider by sorted `id`, and returns bindings plus residual.

## Negative controls

- Envelope/dialect controls (`E_CONTRACT_*`).
- Rename `p.console`'s handler atom to `io.other` → closed row leaves `io.console` unhandled → `E_EFFECT_UNHANDLED`.
- Make the second row atom a duplicate of the first → `E_EFFECT_NONCANONICAL`.
- Call a missing function from input → `E_EFFECT_UNKNOWN_CALL`; replace a declared atom with `"noseparator"` → `E_EFFECT_ATOM`.
- Provider target differs from scope target → `E_EFFECT_PROVIDER_TARGET`.
