# X05 · Game assets through a device reset

Measured code `f3ac370fc342811a3d7b43ddc6d699c34444c4df`, integration base
`6788a5b2`. macOS 27.3.1, arm64, Apple M5 Max, Metal 3, Node 26.15.1,
Dawn via webgpu 0.6.2, @webgpu/types 0.1.74, TypeScript 5.9.3, Slime 0.0.10
built from this tree. The UI-independent consumer renders five offscreen
workloads. [Source and usage](../../../../../packages/scene_3d/README.md).

## Reproduce

Use the repo's stable Rust and LLVM 23 environment. Set WEBGPU to the
absolute path of the installed webgpu index.js, WEBGPU_TYPES to the
@webgpu/types dist/index.d.ts, and TSC to the TypeScript lib/tsc.js.
Use the repository root. Only the focused checks were run.

```sh
cargo build --offline --locked -p slime-cli
node bench/asset_3d/verify.mjs target/debug/slime
target/debug/slime build packages/scene_3d --lib --target web --release --host-allocator --out target/harbor
target/debug/slime run bench/asset_3d/harbor >target/harbor/kit.json
node --test packages/scene_3d/tests/*.test.mjs
node "$TSC" --noEmit --strict --target es2022 --module nodenext packages/scene_3d/tests/contracts.mts "$WEBGPU_TYPES"
env WEBGPU="$WEBGPU" /usr/bin/time -l node bench/asset_3d/harbor/preview.mjs
wc -c target/harbor/scene_3d.wasm target/harbor/scene_3d.wgsl target/harbor/scene_3d.manifest.json target/harbor/kit.json
```

## Results

- At `796c20ff` the independent tetrahedron control passed and the two
  new tests failed on the missing importer. Six inherited defect generators
  also failed E0315 when checking the cable and hinged box. `397d3303`
  declares their console effects. All nine inherited generators now agree
  byte for byte across VM, JIT and native. Both sets of seeded defects,
  neutral rules, invalid input and the incomplete-target control passed.
- Seven host tests pass. A single damaged level reports gap 0.50, overlap
  0.75, flipped face 0 on the original keel and the named invalid transform.
  Invalid index and animation edits preserve the prior mesh. Type checking
  rejects mixing device textures, simulation names and raw parts.
- A 260-tick trace matched every state word against an uninterrupted
  control. A roof edit changed pixels and uploaded exactly one replacement.
  Restoring the original uploaded one mesh and matched the prior frame.
  Streaming out released the distant room's mesh. Explicit WebGPU
  device destruction reported destroyed. A fresh device recreated the same
  frame byte for byte. Final tug displacement −2,975 mm, velocity zero,
  28 contacts. Separate controls verify cold rebuild equivalence, precise
  triangle picking and restoring a dormant animated child in a reordered room.
- Four light levels × 14 materials × RGB agree between the same Slime
  function on Wasm and WGSL within one 8-bit step. All five 768×432 RGBA
  buffers matched reviewed [chip-specific references](../../../../../bench/asset_3d/harbor/golden/apple-m5-max.json)
  with zero differing bytes. I visually inspected the rendered PNGs.
  Other chips emit candidate images and exit 2 until separately reviewed.

| Scene | Submitted instances | Median ms | p95 ms |
| --- | ---: | ---: | ---: |
| Quay | 833 | 0.459 | 0.822 |
| Beacon | 845 | 0.436 | 0.470 |
| Sunset | 846 | 0.451 | 0.488 |
| Ferry | 905 | 0.410 | 0.425 |
| Channel | 1,273 | 0.473 | 0.500 |

One readback and one draw warmed each scene. Sixty timed draws cover
instance upload, 1024² shadow pass, lit 4× MSAA, grading and queue completion.
Simulation, batch creation, disk, readback and presentation are excluded.
The complete offscreen process took 0.41 s and peaked at 139,460,608 B RSS.
Wasm 752 B, WGSL 4,865 B, shader manifest 2,198 B, source kit 2,740 B,
host modules 22,700 B. No additions to the compiler or installed SDK.

Log SHA-256 for the inherited suite
`95ebf08c716b7426cb4ed14722690c82adb3083087c5c1a1a49033862906b2ba`
and GPU run
`db5312ef59155b3ce9fa0e48af0364fc4ca27fc438788eb72083cd8e9327ddb2`.

## Limits

A01, A09, A18, A21, A22 and A24 have scoped correctness, replay, edit,
host and recovery evidence here. This does not qualify the other products,
full CI or other machines. The host supports positive scales, translations,
box colliders, indexed or triangle-list frame animation and one-axis driving.
Picking is exact CPU geometry. This WebGPU API exposes no hardware ray query.
The midrange graphics card, hardware loss on it, other chip references,
second host and Y07's million visible instances at 60 fps remain open.

## Review correction

At 004bccba a larger upright shell could hide a disconnected inverted shell.
Revision 36e5804c verifies each shell independently and includes the reviewer
case. All nine tests passed including rollback. The offscreen rerun preserved
all five exact image digests, material checks and 260 states.

```sh
node --test packages/scene_3d/tests/*.mjs
env WEBGPU="$WEBGPU" node bench/asset_3d/harbor/preview.mjs
```
