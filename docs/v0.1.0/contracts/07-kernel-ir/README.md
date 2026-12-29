# 07 · Kernel IR

- Contract: `slime.kernel`
- Version: **1**
- Encoding: canonical JSON envelope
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
- `Binding { group:u32, binding:u32, name, space:"storage"|"uniform"|"handle", access:"read"|"write"|"read_write"|"sample", ty:GpuType }`. Bindings are sorted by `(group, binding)` with unique pairs and unique names.
  - `storage` requires `ty` to be `array(elem)` and access `read|write|read_write`.
  - `uniform` requires access `read` and a non-array value type.
  - `handle` requires a texture/sampler type and access `sample`.
- `Param { name, builtin:"global_invocation_id"|"local_invocation_id"|"workgroup_id", ty }`. Every builtin has type `vector(3, u32)`.
- `Expr`: `{kind:"const", ty:GpuScalar, value}`; `{kind:"local", id}`; `{kind:"param", name}`; `{kind:"component", expr, component:"x"|"y"|"z"|"w"}`; `{kind:"load", buffer, index}`; `{kind:"binary", op:"add"|"sub"|"mul"|"div", lhs, rhs}`; `{kind:"cast", to:GpuScalar, operand}`.
- `Stmt`: `{kind:"let", id:u32, name, expr}` (ids dense `0..n-1`, no forward references); `{kind:"store", buffer, index, value}`; `{kind:"barrier", scope:"workgroup"|"storage"}`.
- `KernelModule { entry, stage:"compute"|"vertex"|"fragment", workgroup_size:[u32,u32,u32], bindings, params, body:Stmt[] }`.

Invariants checked by the backend:

1. Workgroup dimensions are `>= 1` and their product is `<= 1024` (`E_KERNEL_WORKGROUP`).
2. Bindings are unique, sorted and compatible with their space/access (`E_KERNEL_BINDING`, `E_KERNEL_BINDING_DUP`, `E_KERNEL_NONCANONICAL`).
3. Loading a buffer requires `read` or `read_write`; storing requires `write` or `read_write` (`E_KERNEL_BINDING_ACCESS`).
4. Every expression is typed: arithmetic operands have equal numeric scalar/vector types, indices are `u32`, loads return the strip's element type, stores write that exact type (`E_KERNEL_TYPE`).
5. The tiny stub supports `stage:"compute"` only; other legal stages are refused by the stub with `E_KERNEL_STAGE` until the backend split implements them. Unknown ops/kinds fail with `E_KERNEL_STRUCTURE`.

## Example

Side A lowers the elementwise-add template over three storage buffers `a` (read), `b` (read), `out` (write) with `f32` elements, workgroup `[64,1,1]`, entry `add_arrays`, to a five-statement body (`idx`, `lhs`, `rhs`, `sum`, store). Side B checks types and emits the canonical WGSL:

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

The result also carries the sorted binding manifest `{group, binding, name, space, access, elem}`.

## Tiny stub

- `sides/a.py` lowers only `template.kind == "elementwise_binary"` with `add|sub|mul|div` and scalar numeric elements, validating buffer access and types (`E_KERNEL_LOWER`).
- `sides/b.mjs` validates canonical binding order, builtins, statement ids, inferred types and access rules, then renders the canonical WGSL text above and the manifest. It rejects bad workgroups, duplicate bindings, read-only stores and type mismatches.

## Negative controls

- Envelope controls (`E_CONTRACT_*`).
- `out` access changed to `read` → `E_KERNEL_BINDING_ACCESS`; duplicate `(0,0)` binding → `E_KERNEL_BINDING_DUP`; `b` element changed to `i32` → `E_KERNEL_TYPE`; workgroup `[2048,1,1]` → `E_KERNEL_WORKGROUP`; unknown template op / missing output buffer from input → `E_KERNEL_LOWER`.
