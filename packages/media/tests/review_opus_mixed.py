"""Rejoin three independently encoded links with short final packets."""
from array import array
import math
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli

with tempfile.TemporaryDirectory() as tmp:
    folder = Path(tmp)
    expected = bytearray()
    combined = bytearray()
    report = ["OK"]
    for i, frames in enumerate((1447, 2881, 2039)):
        channels = 2 if i == 1 else 1
        samples = array("h", (int(10000 * math.sin((ch+1)*k*0.1)) for k in range(frames)
                              for ch in range(channels)))
        name = f"{i}.opus"
        subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "s16le", "-ar", "48000",
                        "-ac", str(channels), "-i", "-", "-c:a", "libopus",
                        "-frame_duration", "20", "-b:a", "128k", name],
                       input=samples.tobytes(), cwd=folder, check=True)
        single = run_cli(sys.argv[1], folder, ["opus-decode", name, "raw"])
        assert single.returncode == 0, single
        raw = (folder / "raw").read_bytes()
        assert len(raw) == 4 * frames * channels
        expected.extend(raw)
        combined.extend((folder / name).read_bytes())
        report.append(f"48000/{channels}/{frames}")
    (folder / "mix").write_bytes(combined)
    args = ["opus-chain", "mix", "all"]
    result = run_cli(sys.argv[1], folder, args)
    assert result.returncode == 0 and result.stdout.decode().strip() == " ".join(report), result
    assert (folder / "all").read_bytes() == expected
    for data in (combined[:-1], combined[:-29]):
        (folder / "truncated").write_bytes(data)
        bad = run_cli(sys.argv[1], folder, ["opus-chain", "truncated", "invalid"])
        assert bad.returncode != 0 and not (folder / "invalid").exists(), bad
    print(*report)
