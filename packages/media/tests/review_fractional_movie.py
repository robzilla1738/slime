"""At 30000/1001 each boundary crosses the movie clock between ticks."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as root:
    opts = dict(cwd=root, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": root})
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                    "testsrc2=size=64x48:rate=30000/1001", "-frames:v", "11",
                    "-threads", "1", "-c:v", "libx264", "-profile:v", "baseline",
                    "-use_editlist", "1", "-movie_timescale", "1000",
                    "-video_track_timescale", "30000", "fraction.mp4"], check=True, **opts)
    ticks = [0]
    for i in range(1, 12):
        boundary = (i * 1001 + 29) // 30
        ticks.extend([boundary - 1, boundary])
    ticks.extend([1_000_000_000, 2**64 - 1])
    indices = [t * 30 // 1001 for t in ticks]
    expected = ["1000", "1", *[str(i) if i < 11 else "-" for i in indices]]
    result = subprocess.check_output([cli, "movie-h264", "fraction.mp4", "out",
                                      *map(str, ticks)], text=True, **opts).split()
    assert result == expected, (result, expected)
