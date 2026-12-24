# Slimefall

A flight shooter in Slime. Living slime creeps over six alien worlds; burn it
out before it covers the land. It runs in a browser, by touch, mouse or keys.

    web/build.sh          # makes web/dist/index.html, the whole game in one page
    node web/test.mjs     # runs that page against a stand-in browser
    notes/gaps/run.sh     # shows each compiler gap found on the way

## What is in it

- A campaign of six worlds with hives, spitters, drones, carriers, crews to
  rescue, two bosses, medals and an ending.
- Outbreak, an endless mode, and a hangar with six upgrades.
- Slime that is simulated: it spreads downhill on a 256 x 256 grid, burns when
  lit, and grows back from any hive left standing.
- Music and effects computed sample by sample. No picture, sound, font or
  model files: all of it is made by code when the game starts.
- Works upright and sideways, saves progress, pauses when you leave, and
  lowers the scene's sharpness by itself to hold the frame rate.

| Keys | |
|---|---|
| Arrows, WASD or mouse | fly |
| Space or click | fire |
| R or right click | rocket |
| F | firebomb |
| Shift | boost |
| Q, E | roll |
| Esc, P | pause |

## What is Slime and what is not

Slime, 7,079 lines in nine packages:

| Package | Job | Lines |
|---|---|---|
| `engine` | software 3D renderer: terrain, sky, water, triangles, slime balls, glow, bloom | 1,322 |
| `world` | builds the six worlds, spreads and burns the slime | 512 |
| `sim` | rules, creatures, flying, missions, saves | 2,304 |
| `show` | turns the game's state into a scene | 478 |
| `display` | flight display, menus, logo | 1,105 |
| `ui` | text and shapes, with a font drawn from strokes | 482 |
| `models` | the ship and the props | 145 |
| `audio` | synth, seven songs, effects | 568 |
| `game` | the functions the page calls | 163 |

Not Slime: `web/host.js` (about 160 lines) and `web/page.html`. They lend the
game memory, pass on touches and keys, copy finished pixels to two canvases,
queue finished sound, and keep the save. A browser gives WebAssembly no way to
do those itself. No WebGL is used: Slime computes every pixel. The compiler
also links its own small C routines for `exp`, `round` and `atan2`.

## Numbers

Measured on 24 December 2026 on a shared cloud machine (Xeon, 2.1 GHz, one
thread) with Node 22, over 120 frames in the middle of a mission. The scene
was 857 x 396 and the display over it 1688 x 780.

| | |
|---|---|
| Compiled game | 328,808 bytes, 116,241 gzipped, no imports |
| Whole page | 446,774 bytes |
| Full release build | 8.6 s |
| Start-up (fonts, noise, models) | 22 ms |
| Game rules, one frame | 0.2 to 0.3 ms |
| Scene, one frame | 20 ms (Ochre) to 48 ms (The Source) |
| Bloom and grading | 11 to 13 ms |
| Display | 7 to 10 ms |
| Whole frame, median | 42 ms (Ochre) to 63 ms (The Source) |
| Whole frame at the lowest sharpness, Ochre | 20 ms |

No phone was measured, so these say nothing certain about one.
Options shows the live figure on whatever device it runs on.

## What Slime did well

- **Small, self-contained output.** A 3D game with music in 116 KB gzipped,
  with no imports and no runtime to ship.
- **`@no_alloc` holds up.** Every function that runs each frame carries it, so
  nothing in a frame can pause for memory. The compiler enforces that.
- **`table<T>` suits a game.** Creatures, shots and particles live in tables.
  A handle to something already dead gives `None`, so a homing rocket whose
  target is gone needs no special care. `retain_mut` made every update loop short.
- **Traps instead of silent damage.** Overflow and bad indexes stop at once.
  The one memory crash I had was in the page, not in Slime code, and the trap is
  what made it findable.
- **Packages, inline tests and fast checks** made nine packages easy to grow.

## Where it fought back

Each of these has a small program in `notes/gaps`, all rerun on this build.

**Fix first, because nothing warns you:**

1. **Integer or-patterns always match.** `match g { 9u32 | 37u32 => a, _ => b }`
   gives `a` for every `g`. `lower_pattern_test` in
   `crates/slime-lower/src/mir_lower.rs` has no arm for `Or`, so it falls
   through to a constant `true`. (`01_or_pattern`)
2. **The generated JavaScript bindings can overwrite tables.** The module's
   allocator starts at `__heap_base`, but that isn't exported, so the host
   allocator falls back to the end of the first pages. Tables that outgrow those
   pages then share memory with the host's arrays. (`host_heap` crashes with
   "memory access out of bounds".)

**Passes `slime check`, then fails in `slime build`:** `Vec`, const arrays,
const expressions such as `W - 1u32`, `split_at_mut`, the `vec3(x)` splat, and
passing a `mut` slice to a function that only reads it (`02` to `05`, `07`,
`09`). The last one shaped the game most: one frame is five exported calls, so
that each can borrow the buffers differently. These errors name no function or
line, which cost more time than the gaps themselves. A zeroed local array also
fails to link without `memset` unless the program uses a table (`10`).

**Missing, and felt often:** `if let`, slices by range, and reading a `str` as
bytes (`06`, `08`, `11`). Without the last one, every label in the game is an
array of letters.

**Seen once and worked around, no small repro yet:** a `pub const` used as a
range end or array length did not always resolve from another package; two
packages with a clashing name gave a misleading error; type errors in
a package that has dependencies print an empty line at `.:1:1`.

**Speed:** every slice access checks the slice's header again. In an early,
terrain-only build, removing that by hand from the compiler's output cut the
file from 45,916 to 34,095 bytes and the best frame from about 41 to 30 ms.
Checking once per function would keep the safety. There is also no switch for
WebAssembly SIMD, and `[u8]` slices use four bytes an item.

No compiler or library file was changed for this game.

## How it was tested

- `slime test` passes in `engine`, `world`, `ui`, `audio` and `sim`: 13 tests.
  The other packages have none.
- An automatic pilot in the game flew every world, and a tapping script went
  through every menu upright and sideways. Win, both ways to lose, restart and
  the ending were all reached, and the frames were looked at.
- On the last build that pilot won Ochre, Halden, Lumen and Pelagos with no
  upgrades, lost on Cinder and The Source, and won The Source with every
  upgrade at level two. An earlier build won Cinder with those upgrades too. Its wins took 47 to 86 seconds of flying each.
- `web/test.mjs` runs the finished page, with saving, sound, pausing and
  sharpness, against a stand-in for the browser.
- **Not tested:** a real browser or a real phone. The sound was measured for
  level and clipping, but nobody has listened to it. Difficulty was tuned with
  the automatic pilot, not with people.
