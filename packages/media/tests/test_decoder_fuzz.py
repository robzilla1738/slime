"""Finite smoke test of replayable, per-decoder mutation campaigns."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from PIL import Image
from test_font_shaping import gsub, make_test_ttf
from test_opus_surround import encode as opus


def seeds(root):
    images = [Image.new("RGB", (32, 24), (i * 75, 100, 140)) for i in range(3)]
    for name in ["png", "jpeg", "webp", "avif"]:
        path = root / f"image.{name}"
        images[0].save(path)
        yield name, path
        if name == "jpeg":
            yield "jpeg-gpu", path
        else:
            animation = root / f"multi.{name}"
            images[0].save(animation, save_all=True, append_images=images[1:],
                           duration=[50, 100, 50], loop=1)
            yield {"png": "apng", "webp": "webp-anim", "avif": "avif-anim"}[name], animation
    svg = root / "image.svg"
    svg.write_text('<svg width="16" height="12"><rect width="8" height="9" fill="#ff0000"/></svg>')
    yield "svg", svg
    font = root / "test.ttf"
    font.write_bytes(make_test_ttf(gsub=gsub()))
    yield "font", font
    stream = root / "speech.ogg"
    stream.write_bytes(opus(2, 20, 0))
    yield "opus", stream
    webm = root / "audio.webm"
    subprocess.run(["ffmpeg", "-v", "error", "-i", stream, "-c", "copy", webm], check=True)
    yield "webm-opus", webm
    for name in ["wav", "flac", "mp3"]:
        path = root / f"noise.{name}"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "anoisesrc=d=0.15:sample_rate=44100:seed=349", "-sample_fmt",
                        "fltp" if name == "mp3" else "s16", path], check=True)
        yield name, path
    for name, codec, suffix, options in [
        ("h264", "libx264", "h264", ["-bf", "0"]),
        ("hevc", "libx265", "hevc", ["-x265-params", "log-level=error:pools=none:bframes=0"]),
        ("vp8", "libvpx", "ivf", []),
        ("vp9", "libvpx-vp9", "ivf", ["-lag-in-frames", "0"]),
        ("av1", "libsvtav1", "ivf", ["-preset", "10", "-g", "1"]),
        ("avi", "mjpeg", "avi", []),
    ]:
        path = root / f"seed-{name}.{suffix}"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=96x80:rate=5",
                        "-frames:v", "2", "-threads", "1", "-c:v", codec, *options, path],
                       capture_output=True, check=True)
        yield name, path
        if name in ("vp8", "vp9", "av1"):
            movie = path.with_suffix(".webm")
            subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-c", "copy", movie], check=True)
            yield "webm-" + name, movie
        if name in ("h264", "hevc", "av1"):
            movie = path.with_suffix(".mp4")
            subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-c", "copy", movie], check=True)
            yield "mp4-" + name, movie


def verify(cli, root):
    def run(*args):
        return subprocess.run([cli, *args], cwd=root, capture_output=True, text=True, timeout=20,
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)})

    prior = run("fuzz", "24", "739")
    assert prior.returncode == 0 and "FUZZ_OK iters=24 " in prior.stdout, prior
    print("prefix fuzz control passed", flush=True)
    seen = set()
    for mode, path in seeds(root):
        assert mode not in seen
        seen.add(mode)
        before = path.read_bytes()
        args = ["fuzz-decode", path.name, mode, "12", "739"]
        r = run(*args)
        assert r.returncode == 0, (mode, r)
        m = re.fullmatch(rf"DECODE_OK mode={mode} seed=739 iters=12 decoded=(\d+) rejected=(\d+)\n", r.stdout)
        assert m and sum(map(int, m.groups())) == 12, r
        assert path.read_bytes() == before
        if mode == "png":
            assert int(m[2]) >= 3
            assert run(*args).stdout == r.stdout
        print(r.stdout.strip(), flush=True)
    assert len(seen) == 27
    for args in [("none", "12", "739"), ("png", "0", "1"), ("png", "1.5", "1"),
                 ("png", "1", "18446744073709551616"), ("jpeg", "1", "2")]:
        result = run("fuzz-decode", "image.png", *args)
        assert result.returncode != 0 and "DECODE_OK" not in result.stdout, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        verify(Path(sys.argv[1]).resolve(), Path(folder))
