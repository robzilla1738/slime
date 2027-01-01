# Adobe JPEG color transforms

Four component Adobe YCCK scans previously returned UnsupportedFeature. The decoder now applies the Adobe transform, handles direct CMYK and YCbCr separately, and validates component counts and repeated markers. The GPU path uses exact neutral chroma for an 8-bit JPEG sample.

On macOS arm64, a local native media CLI matched Pillow byte for byte for one direct CMYK control and twelve TurboJPEG YCCK scans. The scans cover odd dimensions, sequential and progressive modes, and 4:4:4, 4:2:2 and 4:2:0 sampling. Black scaling, neutral gray and six malformed scan controls passed. The decoder did not overwrite the output file on malformed data.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
slime build packages/media/tests/cli --out target/media_cli --target native --offline
python3 -B packages/media/tests/test_jpeg_ycck.py target/media_cli/media_cli
```

The local native CLI was 4,622,008 bytes. Full D09 format coverage, Apple/Windows/Linux CI, corpus fuzzing and throughput qualification remain open.

## Existing GPU parity oracle correction

The old packed-kernel test treated byte 128 as 128/255 − 0.5, yielding biased RGB at neutral chroma. Pillow's independent JPEG round trip at quality 100 and 4:4:4 sampling yields black for (0,128,128), gray for (128,128,128), and white for (255,128,128). All six packed samples match the corrected exact reference. The test's exact equality and other tolerances remain unchanged. Physical GPU dispatch remains to be verified on suitable hardware.

```sh
python3 -B - <<'PY'
import io
from PIL import Image
from packages.media.tests.test_d09_codecs_gpu import ref_jpeg_ycbcr
for y in (0, 128, 255):
    raw = Image.new('YCbCr', (8, 8), (y, 128, 128))
    buf = io.BytesIO()
    raw.save(buf, 'JPEG', quality=100, subsampling=0)
    buf.seek(0)
    assert ref_jpeg_ycbcr(y, 128, 128) == Image.open(buf).convert('RGBA').getpixel((0, 0))
PY
python3 -B packages/media/tests/test_jpeg_ycck.py target/media_cli/media_cli
```
