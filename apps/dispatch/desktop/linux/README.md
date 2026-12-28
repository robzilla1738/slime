# Dispatch Desktop Viewer (Pure Slime)

A pure-Slime desktop viewer for local JSON snapshots from [Dispatch](../../server/README.md). It replaces the former GTK 3 / Cairo / SQLite C viewer (`viewer.c`, 495 lines removed) and builds directly on `std.ui`, the `Desktop` capability (SDL3 + SDL3_ttf inside the Slime runtime), and the shared [Slime scoring package](../../../../packages/dispatch_score/src/lib.slime). Zero C source, GTK headers, or SQLite dependencies remain in this directory.

## Build and run

```sh
sh apps/dispatch/desktop/linux/build.sh
SLIME_GRANT_DESKTOP=1 apps/dispatch/desktop/linux/.build/dispatch_viewer
```

Set `SLIME_BIN` to override the default CLI path. Desktop access is denied by default unless one of the following is supplied:

- `SLIME_GRANT_DESKTOP=1` opens a live SDL3 window (optional `SLIME_DESKTOP_PREFER_X11=1`, `SLIME_DESKTOP_PREFER_WL=1`, `SLIME_DESKTOP_SOFTWARE=1`, `SLIME_DESKTOP_RECORD=<path>`).
- `SLIME_DESKTOP_HEADLESS=1` runs against the virtual screen with no OS window.
- `SLIME_DESKTOP_REPLAY=<path>` replays a recorded `SLMD` session offline with no screen.

For automated verification, run `sh apps/dispatch/desktop/linux/build.sh --test`.

## Controls and shortcuts

- **Ctrl+O** opens a local JSON snapshot through the system file picker (grants access to that single picked file only).
- Enter east and north coordinates (`0..=32767`) and radius (`0..=65535`). **Return** in a coordinate field or **Ctrl+Return** recalculates the nearest eligible pickup point.
- **Ctrl+F** focuses the name and ID filter. Use arrow keys in the virtualized list to highlight a point on the map.
- **Ctrl+Shift+S** exports the entire valid input snapshot byte for byte, including extra fields. Invalid imports leave the prior snapshot open and show an error message box.
