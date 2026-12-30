# Apex Vela

**[Play it at slimelang.org](https://slimelang.org/demos/apex_vela.html)** in a browser with WebGPU.

Apex Vela is a single-seater racing game originally developed on the
`claude/slime-formula-racer-xxwf1a` branch at `82c8b14`. Its [original
findings](notes/FINDINGS.md) describe that branch. This port uses typed
Slime GPU resources.

## Build and run

From the repository root, with the Slime toolchain active, run the
following in fish.

```fish
cargo build --locked -p slime-cli
env SLIME="$PWD/target/debug/slime" apps/apex_vela/web/build.sh
node apps/apex_vela/web/resources.test.mjs
python3 -m http.server 8060 --bind 127.0.0.1 --directory apps/apex_vela/web/dist
```

Open [the game](http://127.0.0.1:8060/) in a WebGPU browser. Use the arrow
keys and Enter for menus, arrow keys or WASD for driving, C for cameras,
and Escape to pause. The page also supports touch controls.

The [render test](web/render.test.mjs) uses Dawn through the Node
`webgpu` package. Set `WEBGPU` to the absolute path of that package's
`index.js` and run `node apps/apex_vela/web/render.test.mjs`. It opens
the finished page with a simulated DOM, drives the menus by touch, checks
acceleration after the lights, and writes title, grid, and race images
under `web/dist`. The [gameplay tests](web/test.mjs) cover additional
controls and game modes. Check a real browser separately for canvas
presentation and input behavior.

## Rendering contract

The [shaders](shade/src/lib.slime) bind a frame uniform, 2D color maps,
a reflection cube, two shadow maps, and regular and comparison samplers.
Resource helpers take opaque parameters. Material branches receive
explicit gradients computed before divergence to retain anisotropic
filtering. Shadow taps sample the base depth level inside each cascade.

The [draw commands](view/src/lib.slime) provide asset IDs in the order
consumed by [the host](web/resources.js). These IDs identify assets
within the game. The compiler manifest determines the group and binding
for each resource on each entry point. The browser validates those types,
picks a complete view, mip, or single cube face as appropriate, and
invalidates cached bind groups whenever an asset changes.
