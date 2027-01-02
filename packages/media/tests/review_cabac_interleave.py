"""Interleave a short audio track before Main frames at a fractional rate."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=mono",
            "-f", "lavfi", "-i", "testsrc2=size=214x122:rate=24000/1001",
            "-map", "0:a", "-map", "1:v", "-t", "0.62", "-c:v", "libx264",
            "-profile:v", "main", "-x264-params", "ref=1:slices=3:keyint=8:scenecut=0:cabac=1:bframes=0:weightp=1",
            "-threads", "1", "-c:a", "aac", "-video_track_timescale", "48000",
            "-movflags", "+faststart", "clip.mp4"], check=True, **opts)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-i", "clip.mp4",
                                "-map", "0:v", "-f", "rawvideo", "-"], **opts)
    assert len(expected) == 214*122*3*15//2
    sp.run([cli, "mp4-h264", "clip.mp4", "frames"], check=True, **opts)
    assert (Path(work)/"frames").read_bytes() == expected
