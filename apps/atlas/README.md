# Atlas · The Norð Isles

Fly over an archipelago built from a seed. The complete experience fits in one offline HTML file. There are no fetched assets, fonts, npm packages or services.

## Run

Use Node 24 and a release build of Slime from the repository root.

```fish
cargo build --locked --release -p slime-cli
target/release/slime test apps/atlas/atlas.slime
node apps/atlas/build.mjs
open target/atlas/index.html
node apps/atlas/verify.mjs
```

Set `SLIME_BIN` to use another local compiler. Set `CHROME` to select a Chrome executable for verification. Both scripts accept a destination directory as their first argument. The build directory contains compiler intermediates. Only `index.html` ships.

Enter a seed from 0 through 9999999 or roll the die. Cruise flies forward and follows the terrain. Drag or use IJKL to look, WASD or arrows to fly, E and Q or scroll to change altitude, Shift to boost and H to return. Space toggles cruise. On touchscreens hold the stick to fly and the two arrows to climb or descend. The chart points north. Gold dots mark lighthouses. Open the question mark for controls and resource counts. Reduced motion holds water and clouds still.

## What runs where

- **Slime on Wasm** generates terrain and normals from a halo around each patch, indexed triangles, tree placement and variation, pine and lighthouse meshes, four channels of periodic material noise and the north-up chart. Geometry uses 2 m spacing. A lighthouse stands every 480 m. The flight area extends 200 km in each direction from the origin.
- **JavaScript** allocates the Wasm slices once, runs navigation and manages a 9 × 9 ring of terrain slots. Each slot covers 80 × 80 m. Crossing one patch boundary replaces nine slots. Crossing a diagonal replaces seventeen. Revisiting an evicted location regenerates it from coordinates and seed. Camera movement inside the same patch requires no geometry upload.
- **WebGL 2** draws the streamed terrain, instanced trees and beacons with GLSL lighting, a depth shadow map, planar reflections, clouds and water. The shadow map updates on streaming and seed changes. The canvas scales up to 2× device pixels within 1920 × 1440. The renderer requires WebGL 2. No independent CPU rasterizer ships.

## Verification and limits

The build rejects HTML over 500,000 bytes gzip. The verifier checks the embedded Wasm against its build artifact. For seed 1824 it checks face areas, winding, finite attributes, positions and normals across seams, material channel variation, seed sensitivity, and pinned SHA-256 digests. Its 192-step triangular route crosses negative coordinates, evicts every original patch and checks the full return digest including the chart, tree records and static meshes. It checks slot identities, generation counts and Wasm capacity at each step.

The Chrome pass disables network access, loads the local file, checks the request log, flies over 320 m via keyboard, drags the camera, returns home, starts and pauses cruise, changes seeds and tests a touch flight. It writes screenshots and `evidence.json` in the build directory. Screens include a 320 px viewport with the longest seed, a 640 × 420 reflow check, dark and light schemes and reduced motion. These mobile viewports run in desktop Chrome.

`atlas.report()` in the browser shows live counters. First-frame latency starts at navigation and includes a single four-byte synchronous pixel read after drawing. This waits for graphics work. It does not measure display scanout. Generation includes initial material and patch upload commands. Travel frame intervals and draw submission costs cover up to the last 240 frames. Upload timing covers the host calls to update existing geometry buffers. Driver execution is asynchronous. The travel byte average counts terrain and tree payloads only. WebGL byte counts cover requested buffers, texture levels and reflection depth storage. Wasm pages measure linear memory capacity. Heap snapshots come from Chrome. Process peak RSS, live Wasm allocation, allocation rate, GPU execution time and compositor memory remain unknown.
