"""Compare a non-square cropped clip at NTSC rates, with matrix quantization."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def review(cli, codec, encoder):
    with tempfile.TemporaryDirectory() as wd:
        root = Path(wd)
        video = "motion.mp4"
        ff = ["ffmpeg", "-loglevel", "error"]
        source = "testsrc2=s=174x106:r=30000/1001,vflip"
        options = ["-x264-params", "cqm=jvt:bframes=2:ref=3:keyint=20"] if codec == "h264" else [
            "-x265-params", "log-level=error:keyint=20:ref=3:bframes=3:pools=1:frame-threads=1"
        ]
        subprocess.run([*ff, "-f", "lavfi", "-i", source, "-frames:v", "13", "-c:v", encoder,
                        "-pix_fmt", "yuv420p", "-crf", "25", *options, "-use_editlist", "0",
                        "-video_track_timescale", "90000", video], cwd=root, check=True)
        reference = subprocess.check_output([*ff, "-i", video, "-fps_mode", "passthrough",
                                             "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], cwd=root)
        packets = json.loads(subprocess.check_output(
            ["ffprobe", "-loglevel", "error", "-show_packets", "-of", "json", video], cwd=root
        ))["packets"]
        assert len(reference) == 174 * 106 * 3 // 2 * 13 and len(packets) == 13
        result = run_cli(cli, root, ["timed-" + codec, video, "planes"])
        assert result.returncode == 0, result
        assert (root / "planes").read_bytes() == reference, codec
        scale, *records = result.stdout.split()
        assert int(scale) == 90000
        observed = [tuple(map(int, part.split(b":"))) for part in records]
        expected = sorted((p["pts"], i, p["dts"], 3003) for i, p in enumerate(packets))
        assert observed == expected, (codec, observed, expected)
        (root / "cut.mp4").write_bytes((root / video).read_bytes()[:-53])
        failed = run_cli(cli, root, ["timed-" + codec, "cut.mp4", "partial"])
        assert failed.returncode == 1 and not (root / "partial").exists(), failed


if __name__ == "__main__":
    review(sys.argv[1], "h264", "libx264")
    review(sys.argv[1], "hevc", "libx265")
