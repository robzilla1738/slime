"""Exercise actual Adobe YCCK scans with libjpeg-turbo and Pillow as independent codecs."""
import ctypes as ct
from ctypes.util import find_library
import io
from pathlib import Path
import sys
import tempfile

from PIL import Image

from test_h264 import decode


def encode_ycck(image, sampling, progressive):
    # TurboJPEG's packed CMYK input selects YCCK on the wire. The encoder
    # expects Adobe's inverted component values (255 means no ink).
    lib = ct.CDLL(find_library("turbojpeg"))
    ptr, count = ct.c_void_p, ct.c_int
    lib.tjInitCompress.restype = ptr
    lib.tjCompress2.argtypes = [ptr, ct.c_char_p, count, count, count, count, ct.POINTER(ptr),
                                ct.POINTER(ct.c_ulong), count, count, count]
    lib.tjDestroy.argtypes = [ptr]
    lib.tjFree.argtypes = [ptr]
    lib.tjFree.restype = None
    handle = lib.tjInitCompress()
    assert handle
    result = ptr()
    size = ct.c_ulong()
    try:
        cmyk = bytes(255 - v for v in image.tobytes())
        # TJPF_CMYK = 11, TJFLAG_PROGRESSIVE = 16384.
        assert lib.tjCompress2(handle, cmyk, image.width, 0, image.height, 11, ct.byref(result),
                               ct.byref(size), sampling, 100, 16384 if progressive else 0) == 0
        data = ct.string_at(result, size.value)
    finally:
        if result:
            lib.tjFree(result)
        lib.tjDestroy(handle)
    assert data[6:11] == b'Adobe' and data[17] == 2
    return data


def exercise(cli, root):
    src = root / "print.jpg"
    dst = root / "image.rgba"

    def compare(data, mode="jpeg-decode"):
        src.write_bytes(data)
        expected = Image.open(io.BytesIO(data)).convert("RGBA").tobytes()
        result = decode(cli, src, dst, mode)
        assert result.returncode == 0, result
        actual = dst.read_bytes()
        assert len(actual) == len(expected)
        assert actual == expected, (mode, next((i, a, b) for i, (a, b) in enumerate(
            zip(actual, expected)) if a != b))

    def reject(data, kind):
        src.write_bytes(data)
        dst.write_bytes(b"prior")
        result = decode(cli, src, dst, "jpeg-decode")
        assert result.returncode == 1 and kind in result.stderr, result
        assert dst.read_bytes() == b"prior"

    control = Image.new("CMYK", (17, 9), (234, 91, 1, 0))
    control.save(src, quality=100)
    compare(src.read_bytes())
    print("Adobe direct CMYK control exact", flush=True)
    modes = ("jpeg-decode", "jpeg-decode-gpu")
    for progressive in (False, True):
        for sampling in (0, 1, 2):
            canvas = Image.new("CMYK", (51, 33))
            # DCT-aligned constant colour patches eliminate IDCT variation.
            # With reduced chroma resolution only K changes between patches
            # so the comparison is independent of chroma interpolation.
            for y in range(canvas.height):
                for x in range(canvas.width):
                    n = (y // 8) * 7 + x // 8
                    ink = (145, 12, 37) if sampling else (n * 21 % 256, n * 83 % 256, n * 161 % 256)
                    canvas.putpixel((x, y), (*ink, (n * 17) % 256))
            data = encode_ycck(canvas, sampling, progressive)
            for mode in modes:
                compare(data, mode)
    print("12 YCCK scans exact, odd dimensions, sequential and progressive, 444/422/420")
    # Direct CMYK also needs rounding to nearest after applying black.
    control = Image.new("CMYK", (17, 9), (234, 91, 1, 84))
    control.save(src, quality=100)
    compare(src.read_bytes())
    Image.new("RGB", (19, 11), (111, 111, 111)).save(src, quality=100)
    rgb = src.read_bytes()
    compare(rgb, "jpeg-decode-gpu")
    adobe = data[2:18]
    reject(rgb[:2] + adobe + rgb[2:], b"InvalidHeader")
    reject(data[:17] + b"\x03" + data[18:], b"InvalidHeader")
    reject(data[:2] + adobe[:-1] + b"\x00" + data[2:], b"InvalidHeader")
    reject(data[:data.index(b"\xff\xda")] + b"\xff\xda\x00\x02", b"InvalidHeader")
    for frame in (rgb, data[:17] + b"\0" + data[18:]):
        reject(frame[:frame.index(b"\xff\xda")] + b"\xff\xda\x00\x02", b"InvalidHeader")
    print("black scaling, gray neutrality and six malformed scan controls passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(Path(sys.argv[1]).resolve(), Path(folder))
