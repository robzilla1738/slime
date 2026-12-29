# 02 · Effect rows and providers

- Contract: `slime.effects`
- Version: **1** (no converter yet; any change bumps and adds one)
- Encoding: canonical JSON envelope
- Sides: **A** `sides/a.py` (effect row builder / checker) → **B** `sides/b.mjs` (provider resolver)
- Unblocks: H08, L01, L06, S01

## Types

- `EffectAtom { namespace: string, name: string, args: string[] }` — one effect such as `fs.read` or `io.console`; `args` are canonical sorted unique strings (for example a region or binding key).
- `EffectRow { effects: EffectAtom[], open: bool }` — a normalized row. `effects` is sorted by `(namespace, name, args)` with duplicates removed. `open=true` means an unproduced tail row variable remains; a public entry point emits `open=false`.
- `Provider { id, kind: "host"|"pure"|"simulated", target, handles: EffectAtom[], deterministic: bool }`. `handles` is a sorted, deduplicated atom list. Providers in a scope are sorted by `id`; the first provider that handles an atom binds it (later shadowed entries remain in the table for diagnostics).
- `ProviderScope { target, entry, row, providers[] }` — the wire payload. `target` is `native`, `web`, `wasm`, `vm` or `replay`.
- Row algebra: `union` is sorted deduplicated set union; `minus` removes exactly matching atoms; `subsumes(a, b)` holds when every atom of `b` is in `a` and `a.open` is true or both closed. Handler matching is exact on `(namespace, name, args)`.

Invariants:

1. Rows and provider handler lists must be canonical (sorted, no duplicates); receivers reject unordered or duplicate atoms with `E_EFFECT_NONCANONICAL`.
2. Every provider in a scope must name the same `target` as the row request (`E_EFFECT_PROVIDER_TARGET`).
3. A closed row must be fully handled by the provider scope (`E_EFFECT_UNHANDLED`); an open row may return an explicit residual with `complete=false`.
4. All reachable functions from `entry` contribute their declared effects; a call to an unknown function fails at source check (`E_EFFECT_UNKNOWN_CALL`).

## Example

Side A receives a small call graph (`main` declares `io.console` and calls `read_cfg` and `log`; `read_cfg` declares `fs.read`), the entry `main`, target `native`, and two providers `p.fs` and `p.console`.

It emits a closed row with `fs.read` and `io.console`, sorted, plus the two providers. Side B binds each atom to its provider and returns:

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

- `sides/a.py` walks the call graph from `entry`, unions declared atoms, sorts/dedupes the row, validates provider entries sorted by `id`, and emits the scope. It rejects malformed atoms (`E_EFFECT_ATOM`), unknown calls (`E_EFFECT_UNKNOWN_CALL`) and bad providers (`E_EFFECT_PROVIDER`).
- `sides/b.mjs` validates canonical order, target equality and provider shape, matches atoms to the first provider by sorted `id`, and returns bindings plus residual. It rejects missing handlers with `E_EFFECT_UNHANDLED`.

## Negative controls

- Envelope/dialect controls (`E_CONTRACT_*`).
- Rename `p.console`'s handler atom to `io.other` → closed row leaves `io.console` unhandled → `E_EFFECT_UNHANDLED`.
- Make the second row atom a duplicate of the first → `E_EFFECT_NONCANONICAL`.
- Call a missing function from input → `E_EFFECT_UNKNOWN_CALL`; replace a declared atom with `"noseparator"` → `E_EFFECT_ATOM`.
