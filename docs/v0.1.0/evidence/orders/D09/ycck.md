# Adobe JPEG color transforms

Four component Adobe YCCK scans previously returned UnsupportedFeature. The decoder now applies the Adobe transform, handles direct CMYK and YCbCr separately, and validates component counts and repeated markers. The GPU path uses exact neutral chroma for an 8-bit JPEG sample.

On macOS arm64, a local native media CLI matched Pillow byte for byte for one direct CMYK control and twelve TurboJPEG YCCK scans. The scans cover odd dimensions, sequential and progressive modes, and 4:4:4, 4:2:2 and 4:2:0 sampling. Black scaling, neutral gray and six malformed scan controls passed. The decoder did not overwrite the output file on malformed data.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
slime build packages/media/tests/cli --out target/media_cli --target native --offline
python3 -B packages/media/tests/test_jpeg_ycck.py target/media_cli/media_cli
```

The local native CLI was 4,622,008 bytes. Full D09 format coverage, Apple/Windows/Linux CI, corpus fuzzing and throughput qualification remain open.
