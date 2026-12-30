# 06 · Snapshot format

- Contract: `slime.snapshot`
- Version: **1**
- Encoding: binary frame `SLMSNP01` on the common frame from [VERSIONING.md](../VERSIONING.md); logical envelope uses `"encoding":"binary"`
- Sides: **A** `sides/a.py` (snapshot writer) → **B** `sides/b.mjs` (snapshot restorer)
- Side B result: the decoded logical envelope validated by the top-level `schema.json` (no separate `$defs.result`)
- Unblocks: W01, T01; canonical pointer-free world and SoA table state

## Types

Logical envelope payload: `{ world_type: string, value: Value, tables: TableSnap[] }`.

`Value` is a tagged tree (schema.json is normative):

| kind | logical JSON | binary tag and body |
| --- | --- | --- |
| unit | `{"kind":"unit"}` | `0` |
| bool | `{"kind":"bool","value":true}` | `1` + `u8` (`0`/`1`) |
| i32 | `{"kind":"i32","value":-5}` | `2` + `i32` LE |
| i64 | `{"kind":"i64","value":"-9007199254740993"}` | `3` + `i64` LE (decimal string in JSON: exact) |
| u32 | `{"kind":"u32","value":7}` | `4` + `u32` LE |
| u64 | `{"kind":"u64","value":"18446744073709551615"}` | `5` + `u64` LE (decimal string in JSON: exact) |
| f32 | `{"kind":"f32","bits":"0xbf800000"}` | `6` + `u32` LE bits |
| f64 | `{"kind":"f64","bits":"0x8000000000000000"}` | `7` + `u64` LE bits |
| string | `{"kind":"string","value":"slime"}` | `8` + `u32` byte length + UTF-8 |
| vec2 | `{"kind":"vec2","bits":[...2 × f32 hex...]}` | `9` + 2 × `u32` bits |
| vec3 | `{"kind":"vec3","bits":[...3...]}` | `10` + 3 × `u32` bits |
| vec4 | `{"kind":"vec4","bits":[...4...]}` | `11` + 4 × `u32` bits |
| mat4 | `{"kind":"mat4","bits":[...16...]}` | `12` + 16 × `u32` bits |
| array | `{"kind":"array","items":[Value...]}` | `13` + `u32` count + Values |
| struct | `{"kind":"struct","fields":[{"name","value"},...]}` | `14` + `u32` count + (string name, Value)* |

- `TableSnap { name, columns: ColumnSnap[], generations: u32[], free_list: u32[] }`
- `ColumnSnap { name, ty: "bool"|"i32"|"i64"|"u32"|"u64"|"f32"|"f64", cells: Value[] }` (each cell is a scalar Value of kind `ty`).
- Binary column type codes: `i32=0, i64=1, u32=2, u64=3, f32=4, f64=5, bool=6`.
- Binary payload order: `world_type` string, `value`, `table_count u32`, then each table: name string, column count `u32`, each column (name string, `u8` type code, cell count `u32`, cells), generation count `u32`, generations, free-list count `u32`, free list.

Canonical rules enforced by both sides:

1. `struct.fields`, `tables`, `tables[].columns` are strictly sorted by name with unique names.
2. Every table's columns have the same cell count; every cell kind matches its column type; `generations.len() == cell_count + free_list.len()`; `free_list` is strictly increasing and each index is `< generations.len()`.
3. Integer ranges are exact: `i32`, `u32` fit their width; `i64`, `u64` fit their width; floats are stored as bit patterns so `-0.0`, infinities and NaN payloads survive.
4. The frame header, length, flags and checksum are verified before the payload; trailing bytes in the payload fail (`E_SNAPSHOT_STRUCTURE`). Canonical order breaks fail with `E_SNAPSHOT_CANONICAL`; table invariant failures with `E_SNAPSHOT_TABLE`; range/bool failures with `E_SNAPSHOT_RANGE`.

## Example

World `GameWorld` is a struct with sorted fields (`flags`, `name`, `ratio` = f32 `0xbf800000` (-1.0), `score` = 42, `tag` = u64 max as string, `vec` = `[1,2,3]`) and two sorted tables `players` (columns `active`, `id`, `score`; 2 rows; generations `[1,2,3]`, free list `[2]`) and `zones` (column `hp`, 1 row). Side A input is this canonical logical envelope (`contract:"slime.snapshot", encoding:"binary", version:1`); Side A writes the binary frame and Side B restores exactly the logical envelope.

## Tiny stub

- `sides/a.py` validates every type/range/order/table invariant and writes the `SLMSNP01` frame with FNV-1a checksum. It caps nesting depth at 256, container counts at 1,000,000 and payload length at `u32::MAX`.
- `sides/b.mjs` validates the frame, decodes every tag with a strict cursor, re-checks all invariants and trailing bytes, and returns the canonical logical envelope. Errors: `E_SNAPSHOT_STRUCTURE` (shape/unknown tag/trailing bytes), `E_SNAPSHOT_CANONICAL` (ordering/duplicates), `E_SNAPSHOT_TABLE` (column/row/generation/free-list mismatch), `E_SNAPSHOT_RANGE` (integer/bool out of range); frame errors use `E_CONTRACT_*`.

## Negative controls

- Frame controls: bad magic → `E_CONTRACT_ID`, bumped version → `E_CONTRACT_VERSION`, truncated frame → `E_CONTRACT_TRUNCATED`, flipped checksum byte → `E_CONTRACT_CHECKSUM`.
- Input controls: unsort a struct field → `E_SNAPSHOT_CANONICAL`; free-list index out of range → `E_SNAPSHOT_TABLE`; out-of-range i32 → `E_SNAPSHOT_RANGE`.
