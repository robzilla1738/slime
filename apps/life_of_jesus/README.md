# The Life of Jesus

[Build the globe](#build), then open `dist/life-of-jesus/index.html` in a browser with WebAssembly enabled. You can send that one file to someone else. It works offline and starts on the road to Bethlehem.

Drag to turn or tilt the globe, tap to shake it, and choose **Zoom in** for a closer view. Select the scripture reference to read an excerpt from the King James Version. **Play journey** advances through the twelve scenes and stops at the Ascension. Sound starts muted.

Use the arrow keys to change chapters, A and D to turn, Z to zoom and Home to reset the view. Double-clicking also resets the view. The globe respects the browser's reduced motion setting.

**Share** saves a complete copy that opens at the chapter you're viewing. When the file is served over the web, the same button shares a chapter link.

## Build

From the repository root, use the Slime v0.4.0 release compiler with its LLVM toolchain, Clang, wasm-ld and Node.js.

```fish
env SLIME="$PWD/target/release/slime" sh apps/life_of_jesus/build.sh
target/release/slime test apps/life_of_jesus/globe --backend jit
target/release/slime test apps/life_of_jesus/story --backend jit
```

The build embeds two WebAssembly modules and the browser host into `dist/life-of-jesus/index.html`. No model, image, font or audio downloads are needed.

## Inside the globe

| Slime package | What it does |
| --- | --- |
| [sculpt](sculpt/src/lib.slime) | Builds triangle meshes with flat and interpolated normals. |
| [figures](figures/src/lib.slime) | Models faces, poses, folded fabric, animals and props. |
| [landscape](landscape/src/lib.slime) | Builds the terrain, architecture, water and plants for each chapter. |
| [light](light/src/lib.slime) | Projects triangles, calculates shadows and ambient occlusion, and shades the glass, sky and scenery. |
| [pedestal](pedestal/src/lib.slime) | Renders the walnut base, brass details and inlay. |
| [globe](globe/src/lib.slime) | Assembles each scene, animates the Ascension and refines still views with four samples per pixel. |
| [story](story/src/lib.slime) | Controls the journey, camera gestures, chapter text, layout, icons, snow and synthesized sound. |

The [web host](web/) supplies native HTML controls, CSS styling and JavaScript bindings for WebAssembly, canvas, browser input, sharing and Web Audio. A worker renders the scene while the main thread handles input and displays the particles. The renderer reuses its geometry as the camera turns and refines the image when the view settles.
