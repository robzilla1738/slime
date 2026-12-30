# 04 · Compile-time reflection

- Contract: `slime.reflect`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (descriptor emitter) → **B** `sides/b.mjs` (comptime query evaluator)
- Unblocks: H08, L08; `comptime for` over `T.fields` / `T.variants` with bounded fuel

## Types

- `TypeDesc` is one of:
  - `StructDesc { kind:"struct", name, fields: FieldDesc[] }`
  - `EnumDesc { kind:"enum", name, variants: VariantDesc[] }`
- `FieldDesc { name, ty, offset: u32, visibility:"pub"|"private" }`. Fields stay in declaration order; offsets are byte offsets and strictly increase; field names are unique.
- `VariantDesc { name, tag: u32, payload: string[] }`. Variants stay in declaration order and tags are dense `0..n-1` (`tag` equals the variant's index). Names are unique.
- `ty` and payload entries are non-empty type strings using the same canonical type grammar as contract 03.
- `ReflectionRequest { type, query:"fields"|"variants", fuel_limit: u32 }` (`fuel_limit` defaults to 1024 if omitted from input; the effective limit is `min(fuel_limit, 1024)`).
- `ReflectionResult { type, query, kind:"struct"|"enum", count, fuel_used, limit, items[] }` is Side B's result (`$defs.result`). `items` are the field descriptors (for `fields`) or variant descriptors (for `variants`) in declaration order; `count = fuel_used = items.length`; `limit` is the effective limit.
- Wire payload: `{ package, types: TypeDesc[] (sorted by name, unique), request }`.

Invariants:

1. One type per name in a descriptor table; sorted by name (`E_REFLECT_STRUCTURE`).
2. `query:"fields"` requires a struct and returns its fields in declaration order; `query:"variants"` requires an enum and returns variants in declaration order. Wrong kind fails with `E_REFLECT_KIND`.
3. The checker's inherited reflection fuel cap is 1024; a descriptor with more than 1024 fields/variants and a query whose count exceeds the effective limit fail with `E_REFLECT_FUEL` and visit only up to the limit.
4. An unknown requested type fails with `E_REFLECT_UNKNOWN_TYPE`.

### Side A input

Input is `{package, types: TypeDesc[], request:{type, query, fuel_limit?}}`; `fuel_limit` defaults to 1024. Side A validates descriptors (unique type names, unique field/variant names, strictly increasing offsets, dense variant tags, at most 1024 fields/variants per type), preserves field/variant order, sorts types by name, and emits wire. Bad input fails `E_REFLECT_STRUCTURE`; fuel over the hard cap fails `E_REFLECT_FUEL`.

## Example

`demo` declares `Point { x: f32 @0 pub, y: f32 @4 pub, tag: u32 @8 private }` and `Shape { Dot, Circle(f32), Rect(f32, f32) }`. The request asks for `Point.fields` with fuel limit 1024. Side B returns:

```json
{
  "type": "Point",
  "query": "fields",
  "kind": "struct",
  "count": 3,
  "fuel_used": 3,
  "limit": 1024,
  "items": [
    {"name": "x", "ty": "f32", "offset": 0, "visibility": "pub"},
    {"name": "y", "ty": "f32", "offset": 4, "visibility": "pub"},
    {"name": "tag", "ty": "u32", "offset": 8, "visibility": "private"}
  ]
}
```

## Tiny stub

- `sides/a.py` validates the declaration table (unique type names, fields, dense variant tags, 1024 cap), sorts types by name, preserves field/variant declaration order and emits the canonical request with default fuel applied.
- `sides/b.mjs` re-validates the descriptor table and request, enforces the fuel limit and kind rule, and answers with the ordered items.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Query `variants` on a struct → `E_REFLECT_KIND`; request `fuel_limit: 2` → `E_REFLECT_FUEL`; rename `Point` in the table → `E_REFLECT_UNKNOWN_TYPE`.
- Duplicate field name / non-dense variant tag / non-increasing field offsets from input → `E_REFLECT_STRUCTURE`.
