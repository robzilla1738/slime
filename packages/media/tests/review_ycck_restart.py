"""Exact neutral YCCK pixels across restart boundaries and clipped MCUs."""

import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

from PIL import Image


ENCODER = r"""
#include <stdio.h>
#include <jpeglib.h>

int main(void) {
    struct jpeg_compress_struct c;
    struct jpeg_error_mgr err;
    c.err = jpeg_std_error(&err);
    jpeg_create_compress(&c);
    jpeg_stdio_dest(&c, stdout);
    c.image_width = 17;
    c.image_height = 9;
    c.input_components = 4;
    c.in_color_space = JCS_CMYK;
    jpeg_set_defaults(&c);
    jpeg_set_colorspace(&c, JCS_YCCK);
    jpeg_set_quality(&c, 100, TRUE);
    jpeg_simple_progression(&c);
    c.restart_interval = 1;
    jpeg_start_compress(&c, TRUE);
    while (c.next_scanline < c.image_height) {
        JSAMPLE row[17 * 4];
        JSAMPROW ptr = row;
        for (int x = 0; x < 17; ++x) {
            JSAMPLE ink = c.next_scanline < 8 ? 128 : 224;
            row[x*4] = row[x*4 + 1] = row[x*4 + 2] = ink;
            row[x*4 + 3] = x < 8 ? 255 : x < 16 ? 173 : 0;
        }
        jpeg_write_scanlines(&c, &ptr, 1);
    }
    jpeg_finish_compress(&c);
    jpeg_destroy_compress(&c);
    return 0;
}
"""


def compare(cli):
    with tempfile.TemporaryDirectory(dir=".") as work:
        root = Path(work)
        enc = root / "encode"
        flags = subprocess.check_output(
            ["pkg-config", "--cflags", "--libs", "libjpeg"], text=True
        )
        subprocess.run(
            [os.environ.get("CC", "cc"), "-std=c11", "-x", "c", "-", "-o", enc,
             *shlex.split(flags)],
            input=ENCODER, text=True, check=True,
        )
        jpeg = subprocess.check_output([enc])
        assert b"\xff\xc2" in jpeg and b"\xff\xd0" in jpeg
        assert jpeg[jpeg.index(b"Adobe") + 11] == 2
        path = root / "restart.jpg"
        path.write_bytes(jpeg)
        with Image.open(path) as decoded:
            assert decoded.mode == "CMYK" and decoded.size == (17, 9)
            reference = decoded.convert("RGBA").tobytes()
        assert len(set(reference[::4])) == 5
        for command in ("jpeg-decode", "jpeg-decode-gpu"):
            out = root / (command + ".rgba")
            subprocess.run(
                [Path(cli).resolve(), command, path.name, out.name],
                cwd=root,
                env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root.resolve())},
                check=True,
                timeout=20,
            )
            actual = out.read_bytes()
            assert actual == reference, command


if __name__ == "__main__":
    compare(sys.argv[1])
