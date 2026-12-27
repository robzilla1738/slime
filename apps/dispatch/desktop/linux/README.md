# Dispatch on Linux

A GTK 3 desktop viewer for local JSON snapshots from [Dispatch](../../server/README.md). It builds the shared [Slime scoring package](../../../../packages/dispatch_score/src/lib.slime) as a C archive. The host calls `score` and `best` directly for CPU scoring and draws the map with Cairo. SQLite parses bound JSON values in memory. The viewer does not access the service database or alter reservations.

## Build and run

Use a Linux host with a Slime release CLI, LLVM 23, a C11 compiler, pkg-config, GTK 3.24 headers and SQLite 3.38+ with JSON support. Run from the repository root. Set `SLIME_BIN` to an absolute CLI path to override the default.

```fish
sh apps/dispatch/desktop/linux/build.sh
apps/dispatch/desktop/linux/.build/dispatch
```

For automated verification on a machine with Xvfb, run `xvfb-run -a sh apps/dispatch/desktop/linux/build.sh --test`. An existing display also works.

## Use

- **Ctrl+O** opens a local JSON snapshot through the system file picker. Save a live snapshot with `curl -fsS http://127.0.0.1:8791/points -o points.json` while the server is running.
- Enter east and north coordinates from 0 to 32767 and a radius from 0 to 65535. **Return** in a coordinate field or **Ctrl+Return** recalculates the nearest eligible pickup point.
- **Ctrl+F** focuses the name and ID filter. Use arrow keys in the list to highlight a point on the map. Filtering changes the visible rows only.
- **Ctrl+Shift+S** exports the entire valid input snapshot byte for byte, including extra fields. Invalid imports leave the prior snapshot open.

The default three-point sample matches the server. Point 3 has no capacity, and the tie between 7 and 11 resolves to 7.

## Verification scope

`--test` uses a real GTK window and captures `.build/view.png`. It tests Ctrl+F, entry submission, Unicode filtering, list selection, an ATK label, resize, local import and export, duplicate IDs, invalid coordinates and full or closed exclusions. The 100,003-point check exercises JSON parsing and native ranking. It does not measure interactive performance at that scale. Parsing and list construction run on the GTK thread.

Confirm IME composition, screen-reader navigation, file-picker interaction, desktop focus behavior and Wayland on their intended systems before claiming them as qualified.
