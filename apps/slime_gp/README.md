# Slime Grand Prix

A single-seater racing game in five cities. Seen from above, the circuits
spell **S L I M E**: Singapore at night, London, Istanbul at sunset, Monaco at
noon and Edinburgh in autumn.

Everything in this folder is Slime: 31 packages, about 12,700 lines, no
pictures, no models, no sound files, no script. The game builds its cities, cars, letters
and textures when it starts, and ships as one HTML file of about 0.8 MB
(280 kB gzipped).

## Build and play

From the repository root:

```bash
cargo build --locked -p slime-cli --release
target/release/slime build apps/slime_gp/game --lib --target web --release --bundle-html --out dist/slime_gp
```

Open `dist/slime_gp/slime_gp.html` in a browser with WebGPU (Chrome, Edge,
Safari 26, Firefox 141 and newer). It works from the disk, without a server.

| | Keyboard | Gamepad |
|---|---|---|
| Steer, throttle, brake | arrows or WASD | left stick, triggers |
| Boost within a second of a rival | Space | A |
| Open the wings on a straight | Shift | X |
| Gears, with automatic gears off | E, Q | bumpers |
| Camera, look back | C, B | Y, press the right stick |
| Hide the display | H | |
| Back to the track | R | |
| Driving line, pause, fullscreen | L, Escape, F | Start |

Phones and tablets get a slider for steering and pedals on the right. Steering
help, braking help, traction control and the rest sit in Settings; turn them
off one at a time to feel the car underneath.

## What is in it

- **Physics** at 480 steps a second (`phys`): four tyres with combined slip,
  load sensitivity, temperature and wear; wings, ground effect and dirty air;
  springs, roll bars and weight transfer; an engine with eight gears, a
  battery, fuel burn and brakes that heat up. Flat out it passes 300 km/h and
  brakes at close to 5 g.
- **Nineteen rivals** (`pilot`, `race`) drive that same car with the same
  pedals. They follow a racing line solved for each circuit, look for gaps,
  defend, make mistakes and use their boost.
- **Renderer** (`render`, `surf`, `air`, `optics`, `ink`): physically based
  materials, reversed depth, cascaded shadows, image-based light from a sky
  that is computed, not painted, volumetric clouds, screen-space reflections
  and occlusion, clustered lamps, motion blur, bloom, film response, temporal
  anti-aliasing, spray, sparks, smoke, skid marks and rain. The shaders are
  Slime functions, checked together with the code that calls them.
- **Cities** (`track`, `land`, `town`, `marks`, `trackside`, `yard`): streets,
  water and hills around each letter, with landmarks modelled in code.
- **Sound** (`synth`, `ear`): engines, tyres, wind, rain, crowd and music are
  synthesised sample by sample in an audio worklet running the same module.
- **Modes**: a race, a season of five, and time trials against your own ghost.

## How it is put together

`game` exports the functions of the *stage* interface: how much memory it needs,
one frame, one block of sound, load and save. The page around it comes from
the toolchain (`runtime/slime-rt-web/slime_stage.mjs`) and knows nothing about
racing. It hands over input and plays back a list of drawing commands
that `wire` and `render` write into a buffer. After the start nothing is
allocated: the frame functions are `@no_alloc`, and the compiler checks it.

A frame of a twenty-car race costs well under a millisecond of WebAssembly
time on a current desktop processor, not counting the graphics chip.

## Tests

```bash
cd apps/slime_gp
for p in math wire mesh font track phys pilot race synth menu; do
  ../../target/release/slime test $p --backend jit
done
```

They check among other things that the outlines read S, L, I, M, E, that a
driver laps every circuit without touching a wall, that braking and
acceleration stay within what such cars do, that twenty drivers finish a race,
and that no combination of sounds overloads the speaker.
