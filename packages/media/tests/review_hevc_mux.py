"""Interleave a short audio track before HEVC frames at a fractional rate."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=mono",
            "-f", "lavfi", "-i", "testsrc2=size=322x194:rate=24000/1001",
            "-map", "0:a", "-map", "1:v", "-t", "0.25", "-c:v", "libx265",
            "-tag:v", "hvc1", "-x265-params", "keyint=1:ctu=32:wpp=1:pools=2:log-level=error",
            "-threads", "1", "-c:a", "aac", "-video_track_timescale", "48000",
            "-movflags", "+faststart", "clip.mp4"], check=True, **opts)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-i", "clip.mp4",
                                "-map", "0:v", "-f", "rawvideo", "-"], **opts)
    assert len(expected) == 322*194*3*6//2
    sp.run([cli, "mp4-hevc", "clip.mp4", "frames"], check=True, **opts)
    assert (Path(work)/"frames").read_bytes() == expected
