# 03 · Trait identity

- Contract: `slime.traits`
- Version: **1**
- Encoding: canonical JSON envelope
- Sides: **A** `sides/a.py` (canonical declarer) → **B** `sides/b.mjs` (coherence + use-site resolver)
- Unblocks: H08, L04; keeps dispatching and monomorphisation keyed on one identity

## Types

Type strings in v1 use a canonical textual grammar: `unit bool i32 i64 u32 u64 f32 f64 string`, `&self`, `&mut self`, `named:Point`, `app:Vec<i32>`, `ref:&:named:Point`, `ref:&mut:i32`, tuples `(i32,string)`, and type parameters. Type parameters are **alpha-normalized** to `$0`, `$1`, ... in declaration order by replacing whole identifier tokens (matching `[A-Za-z_][A-Za-z0-9_]*`) that equal a parameter name. `$n` references are therefore stable across renames.

- `TraitKey { kind:"trait", package, module, name, params: string[], where_clauses: string[], methods: MethodSig[] }`
  - `params` are exactly `$0..$n-1`.
  - `methods` are sorted by name, names unique; each `MethodSig { name, params: string[], ret: string }`.
- `ImplKey { kind:"impl", package, module, trait_id, trait_args: string[], self_type: string, params: string[], where_clauses: string[], methods: MethodSig[] }`
  - `trait_args` are positional and have the same length as the trait's `params`.
  - `methods` are sorted by name and unique.
- `trait_id = "trait:" + sha256(canonical_json(TraitKey))` (lowercase hex).
- `impl_id = "impl:" + sha256(canonical_json(ImplKey))` (lowercase hex).
- Coherence key: `(trait_id, trait_args, self_type)`. Two impls with the same key are rejected (`E_TRAIT_COHERENCE`).
- Method conformance: every trait method survives substituting `$i -> trait_args[i]` and must appear in the impl with exactly the same `params` and `ret`; the impl may not add methods (`E_TRAIT_SIGNATURE`).
- Wire payload: `{ trait: { id, key }, impls: [{ id, key }], query: { trait: {package,module,name}, trait_args, self_type, method } }`. `impls` is sorted by `id`; ids are recomputed by the receiver from the keys.

## Example

Trait `demo::shapes::Render<T>` has one method `show(&self, T) -> string`; two impls target `named:Point` and `named:Line` for `Render<i32>`; query wants `Point.show`.

- `trait_id = trait:d01656e6214e769cb4067c812d09278362a54671cf0469e8fb82297066adb6f8`
- `Point` impl id `impl:8f096d37abe4fa05569ff6f05ed2e887c01f9ad07f64ed9cdbd95fa236785ba5`
- `Line` impl id `impl:3d64757e08ec5ea4247c1647e5c797d7b746beea7a0584e722c728e7f3c0ddf6`

Side B verifies both hashes and coherence, then returns:

```json
{
  "trait_id": "trait:d01656e6214e769cb4067c812d09278362a54671cf0469e8fb82297066adb6f8",
  "impl_id": "impl:8f096d37abe4fa05569ff6f05ed2e887c01f9ad07f64ed9cdbd95fa236785ba5",
  "method": "show",
  "self_type": "named:Point",
  "signature": {"params": ["&self", "i32"], "ret": "string"},
  "resolved_sig": "(&self, i32) -> string",
  "coherent": true
}
```

## Tiny stub

- `sides/a.py` normalizes trait/impl declarations, sorts methods, computes both hashes, rejects duplicate coherence keys and bad parameter counts, and emits the canonical wire message.
- `sides/b.mjs` re-derives both hashes from the canonical keys, checks ordering, coherence and method signatures, resolves the requested impl, and returns the signature.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- Patch an impl id → `E_TRAIT_ID`; patch `query.self_type` to `named:Nope` → `E_TRAIT_UNRESOLVED`; unnormalize a trait param to `T` → `E_TRAIT_STRUCTURE`.
- Duplicate `Point`/`Line` coherence from input → `E_TRAIT_COHERENCE`; wrong `trait_args` count → `E_TRAIT_STRUCTURE`.
