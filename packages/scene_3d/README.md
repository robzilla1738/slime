# A scene from Slime assets

![Fjord quay, from the Apple M5 Max offscreen reference](../../bench/asset_3d/harbor/golden/apple-m5-max-quay.png)

A small typed runtime for games using [asset_3d](../asset_3d). The
[harbor](../../bench/asset_3d/harbor) is a complete consumer. It generates its
meshes with Slime and runs the same Slime material on Wasm and the GPU.

## From geometry to play

1. Emit `slime.asset_scene.v1` from Slime. Each part has a stable name, frame,
   parameter, material slot and indexed or triangle-list geometry. A clip uses
   contiguous frames starting at zero. Single-frame parts remain static.
2. Define a [level](scene.d.mts) in the same units. Nodes bind parts to
   material slots (linear RGB plus emission), scale and translation relative to
   their parent. The declared collision shape is a world-axis box. A seam
   names two boxes and a maximum separation. Positive overlap fails for
   collider pairs. Touching is allowed. Import checks each authored frame
   in lockstep, before independent playback periods take effect.
3. Run `audit(asset, level)`. Structural errors throw. Geometry diagnostics
   name source part indices, generator parameters, triangle indices and the
   affected entities. `Scene.replace(part)` compiles one mesh frame, checks
   the affected level again and rolls back if the change breaks the contract.
   Instance and mesh identity are independent. No file timestamp cache.
4. Make a [World](world.d.mts) from the compiled Wasm exports. A room is a
   separate collision domain. Stream with `load` and `unload`. Restore using
   the same room and node names. `forget` also releases dormant state.
   Each fixed step invokes Slime for animation and driving. Drive accepts
   signed unit input on the X axis for a root box in metres. Swept travel
   stops at adjacent solid boxes in authored order. For multi-axis dynamics,
   use a physics system. Keep live geometry edits clear of moving bodies.
5. Construct a [renderer](device.d.mts) from the WebGPU device, generated WGSL
   and manifest. Batch the visible items, then draw to a sampled RGBA8 output.
   The eye is a direction from the target. The span is the horizontal extent
   in world units. Reuse a batch until its contents change. A draw releases
   meshes absent from the new frame. On device loss discard the renderer,
   open a new one and batch the same world. The instance rows contain no
   device handles. Explicitly release the renderer when retiring the view.

```js
const {instance} = await WebAssembly.instantiate(wasm, {});
const world = new World(instance.exports);
const room = world.load("town", kit, port());
const display = renderer(device, wgsl, manifest, 768, 432);
world.step((room, id) => id === "tug" ? 1 : 0);
const hit = world.ray([0, 8, 0], [0, -1, 0]);
const texture = display.draw(batch(world.items()), views.quay);
```

The port sign is extruded geometry. It receives and casts shadows. Picking
tests the source triangles on CPU and returns the original triangle and
entity IDs. This WebGPU surface has no hardware ray query interface.
There is no UI or windowing dependency. See the [reproduction and remaining
checks](../../docs/v0.1.0/evidence/orders/X05/README.md).
