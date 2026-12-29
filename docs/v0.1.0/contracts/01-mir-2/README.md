# 01 · MIR 2

- Contract: `slime.mir`
- Version: **2** (converter from 1: `convert_v1_to_v2.py`)
- Encoding: canonical JSON on the common envelope from [VERSIONING.md](../VERSIONING.md)
- Sides: **A** `sides/a.py` (tiny lowerer) → **B** `sides/b.mjs` (MIR 2 verifier/evaluator)
- Unblocks: H09, V01; the shared middle form for every backend

## Types

`schema.json` is the normative JSON Schema; its top-level schema is the wire envelope and `$defs.result` is Side B's result.

- `MirModule { name, structs: StructDef[], enums: EnumDef[], func_sigs: FuncSig[], functions: Function[], entry_points: u32[] }`
- `Type`: scalar string (`unit bool i32 i64 u32 u64 f32 f64`) or a tagged compound (`struct`, `enum`, `tuple`, `array`, `table`, `columns`, `columns_view`, `handle`, `ref`, `slice`, `func`). References and slices carry `mutable`.
- `FuncSig { params: Type[], ret: Type }`; a `Function` links its signature with `sig: u32`.
- `Function { id, sig, name, is_pub, capabilities: string[], param_count, locals, blocks, entry_block, ret_ty, span }`. Capability names are the `uses` capabilities of contract 02/10; MIR 2 carries them as strings so lowering never re-parses source.
- `Local { id, name, ty }`; `Place { local, projections: Projection[] }`; `Projection` is `field`, `index`, `deref` or `downcast`.
- `Operand` is `copy`/`move` of a place, a `ConstValue`, or a function reference `{kind:"func", func:u32}`.
- `ConstValue` is tagged (`unit bool i32 i64 u32 u64 f32 f64 vec2..mat4`); floats are `"bits":"0x..."`, never JSON decimals.
- `Rvalue` covers `use`, `binary`, `unary`, `cast`, `borrow`, `static_bytes`, `len`, `read_global`, `aggregate`, `alloc`.
- `Statement` covers `assign`, `write_global`, `drop`, `print`, `assert`, `nop`.
- `Terminator` covers `goto`, `branch`, `call`, `return`, `trap`, `unreachable`. `Span` is `{file, start, end}` with `start <= end`.

Invariants a receiver enforces before use:

1. Dense ids: function id equals its index, local ids are 0..n-1 inside a function, block ids are 0..n-1; `sig` indexes `func_sigs`.
2. `entry_block` exists; every branch/goto/call successor block exists; every `Place.local` exists; projections on scalar locals are rejected.
3. Operand and result types agree: binary operands have the same numeric type (or both bool for `and`/`or`/`eq`), assignment place type equals rvalue type, `assert` condition is `bool`, `return` operand matches `ret_ty`.
4. All schema-defined statement kinds (`assign`, `write_global`, `drop`, `print`, `assert`, `nop`) are valid; unknown kinds/fields are rejected with `E_MIR_STRUCTURE`. Unknown binary ops/terminators likewise fail `E_MIR_STRUCTURE`.
5. Unknown kinds/fields are rejected. Any change to these types bumps `version` and adds a converter; deleted ids are never reused.

### Side A input and result

Side A input is `{module, function:{name, params:[scalar...], ret:scalar, expr:{kind:"add"|"sub"|"mul", lhs:int, rhs:int}}}` with `ret` one of `i32 i64 u32 u64`; anything else fails `E_MIR_LOWER`. It lowers one zero-argument function with locals `r,lhs,rhs`, three assignments and a return.

Side B result (`schema.json` `$defs.result`):

```json
{"verified":true,"module":"demo","entry":"answer","signature":"() -> i32","value":42,"instruction_count":4}
```

- `module` is `payload.name`; `entry` is the first `entry_points` function name.
- `signature` is `(<param Type text joined ", ">) -> <ret Type text>` where a scalar Type is its string and a compound Type is its `kind` string.
- `instruction_count` is the total number of statements plus one terminator per block across all functions.
- `value` is the entry function's return value when `param_count == 0` and the entry block contains only `assign` and `nop` statements and only `use(const/copy)` / integer `binary` `add|sub|mul` expressions with no projections, all representable as a JSON safe integer (`-2^53+1..2^53-1`); otherwise `null`. `nop` has no effect on evaluation.

## Example

Input to Side A (`example.json`):

```json
{"module":"demo","function":{"name":"answer","params":[],"ret":"i32","expr":{"kind":"add","lhs":40,"rhs":2}}}
```

Side A lowers it to one canonical MIR 2 module: three assignments into locals `r`, `lhs`, `rhs` (`lhs = 40`, `rhs = 2`, `r = lhs + rhs`) and `return copy r`. Side B returns the result shown above. An extra schema-valid case replaces the statements with `[lhs = 40, rhs = 2, nop, r = lhs + rhs]` and expects `value:42, instruction_count:5`.

## Tiny stub

- `sides/a.py` accepts the tiny expression input above and lowers one function with synthetic spans. It rejects anything else with `E_MIR_LOWER`.
- `sides/b.mjs` validates the envelope, ids, blocks, types and spans (`E_MIR_LOCAL`, `E_MIR_BLOCK`, `E_MIR_TYPE`, `E_MIR_STRUCTURE`, `E_MIR_FUNC`), structurally validates every schema statement kind, and interprets only a linear entry block of `assign`/`nop` statements as described above (float constants, `div`, projections or non-evaluable statements yield `value:null` rather than rejecting the module). It does not execute calls, tables or aggregates.

## Version 1 → 2 converter

`fixture.v1.json` is the canonical MIR 1 message: bare local ids, `return_local`, no signatures, capabilities or spans. `convert_v1_to_v2.py` expands bare locals to `Place`, adds `func_sigs`, `capabilities: []`, synthetic spans and `sig: 0`, and emits canonical v2 wire. It validates canonical v1 input and rejects a non-v1 envelope with `E_CONTRACT_VERSION` (or `E_CONVERT_MALFORMED` for malformed input). The converter is checked by `join.py`.

## Negative controls

- Reject non-canonical JSON, wrong contract/version/encoding (`E_CONTRACT_*`).
- Patch the entry block to `99` → `E_MIR_BLOCK`; patch the return place to local `99` → `E_MIR_LOCAL`; patch a local type to `bool` so the assignment mismatches → `E_MIR_TYPE`.
- Lower an unknown operator from input → `E_MIR_LOWER`.
