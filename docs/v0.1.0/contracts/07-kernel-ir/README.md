# 07 · Kernel IR

- Contract: `slime.kernel`
- Version: **1**
- Encoding: canonical JSON envelope; `schema.json` also has `$defs.result`
- Sides: **A** `sides/a.py` (kernel lowerer) → **B** `sides/b.mjs` (GPU backend stub)
- Unblocks: G01, M01, V01; the shared input to Metal/Vulkan/D3D12/WebGPU

## Types

- `GpuScalar`: `bool | i32 | u32 | f32`.
- `GpuType`:
  - scalar string `bool|i32|u32|f32`;
  - `{kind:"vector", size:2|3|4, scalar}`;
  - `{kind:"array", elem:GpuType}` (runtime-sized storage array);
  - `{kind:"struct", name}`;
  - `{kind:"texture", dim:"2d"|"cube"|"depth_2d", sampled:GpuScalar}`;
  - `{kind:"sampler", comparison:boolean}`.
- `Binding { group:u32, binding:u32, name, space:"storage"|"uniform"|"handle", access:"read"|"write"|"read_write"|"sample", ty:GpuType }`. Bindings are sorted by numeric `(group, binding)` with unique pairs and unique names.
  - `storage` requires `ty` to be `array(elem)` and access `read|write|read_write`.
  - `uniform` requires access `read` and a non-array value type.
  - `handle` requires a texture/sampler type and access `sample`.
- `Param { name, builtin:"global_invocation_id"|"local_invocation_id"|"workgroup_id", ty }`. Every builtin has type `vector(3, u32)`. There may be zero, one or more params in any order; a compute kernel does **not** require a `gid` param.
- `Expr`: `{kind:"const", ty:GpuScalar, value}`; `{kind:"local", id}`; `{kind:"param", name}`; `{kind:"component", expr, component:"x"|"y"|"z"|"w"}`; `{kind:"load", buffer, index}` (storage-array load only); `{kind:"binary", op:"add"|"sub"|"mul"|"div", lhs, rhs}`; `{kind:"cast", to:GpuScalar, operand}`. Uniform and handle bindings are declared resources in v1 but are not readable through this Expr set; a `load` from a non-storage binding fails `E_KERNEL_BINDING_ACCESS`.
- `Stmt`: `{kind:"let", id:u32, name, expr}` (`id`s are dense `0..n-1` **among let statements**, in appearance order, with no forward references); `{kind:"store", buffer, index, value}`; `{kind:"barrier", scope:"workgroup"|"storage"}`. A module may have an empty `body` and/or empty `params`.
- `KernelModule { entry, stage:"compute"|"vertex"|"fragment", workgroup_size:[u32,u32,u32], bindings, params, body:Stmt[] }`.

### Result and exact rendering

Side B result (`schema.json` `$defs.result`):

```json
{"valid":true,"entry":"add_arrays","stage":"compute","workgroup_size":[64,1,1],"bindings":[{"group":0,"binding":0,"name":"a","space":"storage","access":"read","elem":"f32"}],"shader":"..."}
```

- `entry`, `stage`, `workgroup_size`, `bindings` mirror the payload. Each manifest binding has `{group, binding, name, space, access, elem}` where `elem = typeName(ty.elem)` for storage and `typeName(ty)` for uniform/handle.
- `typeName` is: scalar → its name; vector → `vecN<scalar>`; array → `array<` + typeName(elem) + `>`; struct → `name`; texture `2d`/`cube` → `texture_<dim><<sampled>>`; texture `depth_2d` → `texture_depth_2d`; sampler → `sampler` or `sampler_comparison`.
- The `shader` string is the following lines joined by `\n` (no trailing newline):
  1. One declaration per binding in `payload.bindings` order:
     - storage: `@group(G) @binding(B) var<storage, ACCESS> NAME: array<ELEM>;` where `ACCESS` is `read` when `access=="read"` and `read_write` for `write` or `read_write`.
     - uniform: `@group(G) @binding(B) var<uniform> NAME: TYPE;`
     - handle: `@group(G) @binding(B) var NAME: TYPE;`
  2. `@compute @workgroup_size(WX, WY, WZ)`
  3. `fn ENTRY(P1, P2, ...) {` where each param is `@builtin(BUILTIN) NAME: TYPE`; use `fn ENTRY() {` when there are no params.
  4. One line per body statement, indented two spaces:
     - let: `  let NAME: TYPE = EXPR;`
     - store: `  NAME[INDEX] = VALUE;`
     - barrier: `  workgroupBarrier();` or `  storageBarrier();` (including the two-space indent)
  5. `}`
- Expression text: const bool → `true`/`false`, const integer → decimal digits; local → its let name; param → its name; component → `EXPR.<component>`; load → `BUFFER[INDEX]`; binary → `(LHS op RHS)` with `add +`, `sub -`, `mul *`, `div /`; cast → `TO(OPERAND)`.

Invariants checked by the backend:

1. Workgroup dimensions are integers `1..1024` and their product is `<= 1024` (`E_KERNEL_WORKGROUP`).
2. Bindings are unique, sorted by `(group, binding)`, with valid names/space/access/type combinations (`E_KERNEL_BINDING`, `E_KERNEL_BINDING_DUP`, `E_KERNEL_NONCANONICAL`, `E_KERNEL_STRUCTURE`).
3. Loading a storage buffer requires `read` or `read_write`; storing requires `write` or `read_write`; loads only target storage arrays (`E_KERNEL_BINDING_ACCESS`, `E_KERNEL_TYPE`).
4. Every expression is typed: arithmetic operands have equal numeric scalar/vector types, indices are `u32`, loads return the array element type, stores write that exact type, `component` selects an in-range lane, casts require numeric scalars, and locals must be bound by an earlier `let` (`E_KERNEL_TYPE`, `E_KERNEL_LOCAL`).
5. The tiny stub supports `stage:"compute"` only; other legal stages are refused with `E_KERNEL_STAGE`. Unknown exprs/statements/kinds fail `E_KERNEL_STRUCTURE`; bad let id fails `E_KERNEL_BODY`.

### Side A input

Input is `{entry, stage:"compute", workgroup:[wx,wy,wz], buffers:[{name,group,binding,space:"storage",access:"read"|"write"|"read_write",elem:"i32"|"u32"|"f32"}], template:{kind:"elementwise_binary", op:"add"|"sub"|"mul"|"div", inputs:[buf0,buf1], output:buf}}`. The two inputs must be distinct readable buffers, the output writable, and all three share one element type; Side A emits the five-statement body (`idx`, `lhs`, `rhs`, `sum`, store) and one `global_invocation_id` param named `gid`. Any violation fails `E_KERNEL_LOWER`.

## Example

Side A lowers the elementwise-add template over three storage buffers `a` (read), `b` (read), `out` (write) with `f32` elements, workgroup `[64,1,1]`, entry `add_arrays`. Side B emits:

```wgsl
@group(0) @binding(0) var<storage, read> a: array<f32>;
@group(0) @binding(1) var<storage, read> b: array<f32>;
@group(0) @binding(2) var<storage, read_write> out: array<f32>;
@compute @workgroup_size(64, 1, 1)
fn add_arrays(@builtin(global_invocation_id) gid: vec3<u32>) {
  let idx: u32 = gid.x;
  let lhs: f32 = a[idx];
  let rhs: f32 = b[idx];
  let sum: f32 = (lhs + rhs);
  out[idx] = sum;
}
```

Extra schema-valid cases cover a `uniform` binding (`@group(0) @binding(3) var<uniform> gain: f32;`) and empty `params`/`body` (`fn add_arrays() {\n}`).

## Tiny stub

- `sides/a.py` lowers only `template.kind == "elementwise_binary"` with `add|sub|mul|div` and scalar numeric elements, validating buffer access and types (`E_KERNEL_LOWER`).
- `sides/b.mjs` validates canonical binding/param/body/types, handles all schema binding spaces in declarations/manifest, accepts empty params/body, and renders the canonical shader text above.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- `out` access changed to `read` → `E_KERNEL_BINDING_ACCESS`; duplicate `(0,0)` binding → `E_KERNEL_BINDING_DUP`; `b` element changed to `i32` → `E_KERNEL_TYPE`; workgroup `[2048,1,1]` → `E_KERNEL_WORKGROUP`; unknown template op / missing output buffer / unreadable input from input → `E_KERNEL_LOWER`.
