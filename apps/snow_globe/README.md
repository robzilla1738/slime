# Bethlehem, a snow globe

A snow globe with the Christmas story playing out inside it, from the road to
Bethlehem to the wise men's gifts, in eight scenes after Luke 2 and Matthew 2.
Turn it, shake it, tap the glass, or tap a star to go to a scene. The words are
from the World English Bible, which is in the public domain. The carols are all
older than 1929.

## Build

```sh
cargo build --release -p slime-cli
sh apps/snow_globe/web/build.sh
```

This writes one file that needs nothing else, `web/dist/index.html`. It needs a
browser with WebGPU.

## What is Slime

Everything you see and hear. No picture, model, font or recording is loaded.

| Package | What it does |
| --- | --- |
| `core` | numbers, vectors, the drawing list, small shared tools |
| `form` | the solid shapes that everything is carved from |
| `scene` | Bethlehem: hill, houses, stable, wall, well, trees |
| `figure` | the people, angels and animals |
| `mesh` | turns shapes into surfaces, on the device, while the page opens |
| `shade` | every shader: glass, light, snow, wood, brass, glows |
| `glyph` | the letters, drawn stroke by stroke after an old book hand |
| `stage` | buffers, passes, the light soaking into the world |
| `story` | who stands where, the camera, the verses and their timing |
| `sound` | seven carols, music box, harp, choir, wind, fire, glass |
| `globe` | touch, shaking, lettering on the screen, speed |

`web/host.js` is the only hand-written JavaScript in the page (178 lines). A
browser gives WebAssembly no way to reach the graphics chip, the touch screen or
the loudspeaker by itself, so this file passes those through. `web/page.html` is
the page around it. `web/bundle.mjs` puts the parts into one file, and
`web/page.mjs` opens the finished page in Node for tests; neither is in the page.

## Test

`web/play.mjs` opens the finished page with a pretend screen, touches it and
plays the story through. Set `WEBGPU` to the `index.js` of the npm package
`webgpu`:

```sh
WEBGPU=/path/to/webgpu/index.js node apps/snow_globe/web/play.mjs
```

On a machine without a graphics chip the whole story takes about ten minutes.
See [the findings](notes/FINDINGS.md) for what the compiler made hard.
