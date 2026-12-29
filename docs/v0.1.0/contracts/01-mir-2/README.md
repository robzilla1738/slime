# 01 · MIR 2

- Contract: `slime.mir`
- Version: **2** (converter from 1: `convert_v1_to_v2.py`)
- Encoding: canonical JSON on the common envelope from [VERSIONING.md](../VERSIONING.md)
- Sides: **A** `sides/a.py` (tiny lowerer) → **B** `sides/b.mjs` (MIR 2 verifier/evaluator)
- Unblocks: H09, V01; the shared middle form for every backend

## Types

`schema.json` is the normative JSON Schema. The short model is:

- `MirModule { name, structs: StructDef[], enums: EnumDef[], func_sigs: FuncSig[], functions: Function[], entry_points: u32[] }`
- `Type`: scalar string (`unit bool i32 i64 u32 u64 f32 f64`) or a tagged compound (`struct`, `enum`, `tuple`, `array`, `table`, `columns`, `columns_view`, `handle`, `ref`, `slice`, `func`). References and slices carry `mutable`.
- `FuncSig { params: Type[], ret: Type }`; a `Function` links its signature with `sig: u32`.
- `Function { id, sig, name, is_pub, capabilities: string[], param_count, locals, blocks, entry_block, ret_ty, span }`. Capability names are the `uses` capabilities of contract 02/10; MIR 2 carries them as strings so lowering never re-parses source.
- `Local { id, name, ty }`; `Place { local, projections: Projection[] }`; `Projection` is `field`, `index`, `deref` or `downcast`.
- `Operand` is `copy`/`move` of a place, a `ConstValue`, or a function reference.
- `ConstValue` is tagged (`unit bool i32 i64 u32 u64 f32 f64 vec2..mat4`); floats are `"bits":"0x..."`, never JSON decimals.
- `Rvalue` covers `use`, `binary`, `unary`, `cast`, `borrow`, `static_bytes`, `len`, `read_global`, `aggregate`, `alloc`.
- `Statement` covers `assign`, `write_global`, `drop`, `print`, `assert`, `nop`.
- `Terminator` covers `goto`, `branch`, `call`, `return`, `trap`, `unreachable`. `Span` is `{file, start, end}` with `start <= end`.

Invariants a receiver enforces before use:

1. Dense ids: function id equals its index, local ids are 0..n-1 inside a function, block ids are 0..n-1.
2. `entry_block` exists; every branch/goto/call successor block exists; every `Place.local` exists.
3. Operand and result types agree: binary arithmetic operands have the same numeric type, assignment place type equals rvalue type, `return` operand matches `ret_ty`.
4. Unknown kinds/fields are rejected. Any change to these types bumps `version` and adds a converter; deleted ids are never reused.

## Example

Input to Side A (`example.json`):

```json
{"module":"demo","function":{"name":"answer","params":[],"ret":"i32","expr":{"kind":"add","lhs":40,"rhs":2}}}
```

Side A lowers it to one canonical MIR 2 module: three assignments into locals `r`, `lhs`, `rhs` (`lhs = 40`, `rhs = 2`, `r = lhs + rhs`) and `return copy r`.

Side B verifies the module and evaluates the entry block, returning:

```json
{"verified":true,"module":"demo","entry":"answer","signature":"() -> i32","value":42,"instruction_count":4}
```

## Tiny stub

- `sides/a.py` accepts the tiny expression input above (`add`/`sub`/`mul` with integer operands) and lowers one function with synthetic spans. It rejects anything else with `E_MIR_LOWER`.
- `sides/b.mjs` validates the envelope, ids, blocks, types and spans (`E_MIR_LOCAL`, `E_MIR_BLOCK`, `E_MIR_TYPE`, `E_MIR_STRUCTURE`), then interprets a single linear entry block of constant/copy/binary statements. It does not execute calls, tables or aggregates.

## Version 1 → 2 converter

`fixture.v1.json` is the canonical MIR 1 message: bare local ids, `return_local`, no signatures, capabilities or spans. `convert_v1_to_v2.py` expands bare locals to `Place`, adds `func_sigs`, `capabilities: []`, synthetic spans and `sig: 0`, and emits canonical v2 wire. The converter is checked by `join.py` and must reject a non-v1 envelope with `E_CONTRACT_VERSION`.

## Negative controls

- Reject non-canonical JSON, wrong contract/version/encoding (`E_CONTRACT_*`).
- Patch the entry block to `99` → `E_MIR_BLOCK`; patch the return place to local `99` → `E_MIR_LOCAL`; patch a local type to `bool` so the assignment mismatches → `E_MIR_TYPE`.
- Lower an unknown operator from input → `E_MIR_LOWER`.
