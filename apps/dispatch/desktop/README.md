# Dispatch for macOS

A local, read-only viewer for the [Dispatch server](../server/README.md) snapshot. The SwiftUI and AppKit host links the C archive built from [dispatch_score](../../../packages/dispatch_score/src/lib.slime). Each query calls Slime's native `score` and `best` on the CPU. The app needs no server, web view, GPU compute device or installed Slime runtime. It cannot reserve points or change a live database.

## Build and check

Use macOS with the Swift toolchain, macOS SDK, LLVM 23 and a release Slime CLI. Run from the repository root.

```fish
sh apps/dispatch/desktop/build.sh --test
open apps/dispatch/desktop/.build/Dispatch.app
```

The first command builds an ad hoc signed local app. Set `SLIME_BIN` to use a different CLI. The separate test binary checks scoring, tie-breaking, invalid inputs, full and closed points, Unicode names, duplicate IDs, JSON round trips and a 100,003-point dataset. It captures two hidden AppKit-hosted views under `.build/light.png` and `.build/dark.png`. Omit `--test` to build only.

## Try it

The sample starts at east 10 and north 10 with radius 1. Point 3 is full. Points 7 and 11 tie for distance, so Slime picks 7. Change the radius to 0 and press Return to see an empty result.

- Use ⌘O to open a JSON file. With a running server, save its response with `curl -fsS http://127.0.0.1:8791/points -o points.json`.
- Use ⌘F to filter the list by ID or name. Selection highlights a point on the map. The list filter leaves the scoring dataset intact.
- Use ⌘Return to recalculate and ⇧⌘S to export the complete snapshot. The file records point data, independent of the current filter and query.
- Coordinates range from 0 to 32767. Radius ranges from 0 to 65535. IDs must be unique. The viewer preserves optional `version`, `closed` and `name` fields. Unrecognized fields are omitted on export.

```json
{"points":[{"id":7,"x":9,"y":10,"capacity":1,"version":0,"name":"東京駅"}]}
```

## Interactive qualification

Before claiming desktop support, test live window resizing, Tab and arrow-key focus, VoiceOver navigation, IME composition and cancellation, file panel errors, Light and Dark appearances and reduced motion. Check a large snapshot on the target hardware. Offscreen checks cannot qualify these interactions. This feasibility target covers only macOS. Hardware GPU device-loss testing belongs to the [compute track](../compute/README.md).
