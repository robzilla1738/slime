# Q06 media packages

At 457fae5f the separate delta_frame consumer passed and ten new imports
failed because the packages were absent. Implementation 73930ba7 adds
version 0.1.0 of each package below. All use caller-owned buffers, no
dependencies, no grants and no trusted blocks. Each README specifies
the contract, compatible Slime version, licence, maintenance policy and
an executable client.

| Library | Independent reference |
| --- | --- |
| g711_mulaw | Segment boundary search and direct PCM reconstruction |
| ima_adpcm | Low-nibble-first IMA step arithmetic with predictor saturation |
| pcm_crossfade | Floating-point signed linear interpolation over interleaved frames |
| rgba_over | Normalized straight-alpha compositing |
| rgb565 | Rounded channel scaling in both directions |
| palette_remap | Exhaustive nearest-colour selection |
| nv12_planes | Python interleaving of independently generated U and V planes |
| image_orientation | Matrix transpose and reversal for every EXIF orientation |
| box_blur | Direct clipped pixel neighbourhoods compared to running column sums |
| srt_time | Integer time division and formatted SubRip lines |

macOS arm64, Slime 0.0.10 release seed with the packed-byte swap
repair and Python 3.15.3. Run from the repository root, setting SLIME
to the absolute path of the executable.

```sh
set -e
for p in g711_mulaw ima_adpcm pcm_crossfade rgba_over rgb565 palette_remap nv12_planes image_orientation box_blur srt_time; do
    "$SLIME" test "packages/$p" --offline --no-record --json
done
time SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_media_consumers.py
wc -c packages/{g711_mulaw,ima_adpcm,pcm_crossfade,rgba_over,rgb565,palette_remap,nv12_planes,image_orientation,box_blur,srt_time}/{README.md,slime.toml,src/lib.slime}
```

20 local tests passed in 0.06 s. The separate clients passed all eleven
README examples including delta_frame and 80 generated cases in 0.35 s.
Seed 972131 exercises increasing inputs, checks return counts and verifies
a sentinel after every output. The ten package directories contain 32,158
bytes of source, examples and manifests. Guarded footprint and throughput,
other targets, three-agent review, combined inventory, compatibility,
downgrade and the external-project targets remain separate checks.
