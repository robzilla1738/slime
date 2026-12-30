# How the film and the frame in layers were made

Both come from Formula Slime itself, running its own code. Nothing was painted,
generated or touched up afterwards.

- The film: the game started in five cities, drove a lap by itself, and 2.25 to 2.5 seconds
  of each were saved at 24 frames a second. The game ran in software, at
  high detail and slower than it plays, so the film shows how it looks, not how fast it runs.
- The layers: what the game draws for one frame in Singapore, kept one by one. They are depth,
  surface direction, motion, light before any blur, and the finished frame. The raw numbers
  were turned into pictures and brightened so an eye can read them.
- `web/film/slimefall.mp4` is 13 seconds of the existing Slimefall clip, without its sound.

If the film's shots change, update `SHOTS` in `web/home.js`.

The phone version (`tall.mp4`) is the same film, cropped around the car. Monaco keeps only its last 1.6 seconds.

Each film comes twice: HEVC (`-hevc.mp4`) for devices that can play it, such as iPhones, and
H.264 for the rest. `scenes.js` picks. The frame's `-tall` pictures are its crop for phones.
