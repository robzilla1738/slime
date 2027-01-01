"""Compare HEVC default transform weights under reordered cropped motion."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def compare(cli, root, scaling):
    video = root / f"{scaling}.mp4"
    ff = ["ffmpeg", "-loglevel", "error"]
    options = ("log-level=error:frame-threads=1:pools=none:bframes=2:ref=3:keyint=8:"
               "scenecut=0:b-adapt=0:ctu=32:scaling-list=" + scaling)
    subprocess.run([*ff, "-f", "lavfi", "-i", "testsrc2=s=150x114:r=25,hflip,hue=h=72",
                    "-frames:v", "15", "-pix_fmt", "yuv420p", "-c:v", "libx265",
                    "-x265-params", options, "-crf", "31", video], check=True)
    trace = subprocess.run(["ffmpeg", "-loglevel", "info", "-i", video, "-c", "copy",
                            "-bsf:v", "trace_headers", "-f", "null", "-"], capture_output=True,
                           text=True, check=True)
    flags = [int(line.split("=")[-1]) for line in trace.stderr.splitlines()
             if "scaling_list_enabled_flag" in line]
    assert flags and set(flags) == {int(scaling == "default")}, flags
    reference = subprocess.check_output([*ff, "-i", video, "-fps_mode", "passthrough",
                                         "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
    assert len(reference) == 150 * 114 * 3 // 2 * 15
    result = run_cli(cli, root, ["timed-hevc", video.name, "planes"])
    assert result.returncode == 0, result
    assert (root / "planes").read_bytes() == reference
    return reference


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        first = compare(sys.argv[1], Path(work), "off")
        assert compare(sys.argv[1], Path(work), "default") != first
