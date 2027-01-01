"""Serial changes at EOS must restart Opus independently of interleaved pages."""
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from closure_d09_tests import make_ogg_page
from test_opus_surround import encode, reference
from test_opus_silk import packets


def check(cli, root):
    source = root / "recording.ogg"
    target = root / "samples.f32"

    def invoke(data, mode="opus-decode", frames=100, samples=100000, budget=400000):
        source.write_bytes(data)
        return subprocess.run([cli, mode, source.name, target.name,
                               str(frames), str(samples), str(budget)], cwd=root,
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)},
                              capture_output=True)

    links = [encode(2, 20, 0), encode(2, 5, 0), encode(3, 5)]
    separate = []
    for data in links:
        result = invoke(data)
        assert result.returncode == 0, result
        separate.append(target.read_bytes())
        expected = reference(data)
        observed = struct.unpack(f"<{len(expected)}f", separate[-1])
        err = sum((a - b) ** 2 for a, b in zip(expected, observed, strict=True))
        assert 10 * math.log10(sum(x * x for x in expected) / max(err, 1e-20)) > 30
    print("individual streams match libopus", flush=True)

    stereo = links[0] + links[1]
    result = invoke(stereo)
    assert result.returncode == 0, result
    assert result.stdout.strip() == b"OK sr=48000 ch=2 bps=16 frames=9600"
    assert target.read_bytes() == separate[0] + separate[1]
    # Retain the other logical stream while skipping its pages at link boundaries.
    aux = make_ogg_page(b"aux", [3], serial=400, seq=0, hdr_type=2)
    end = make_ogg_page(b"end", [3], serial=400, seq=1, hdr_type=4)
    first = links[0].index(b"OggS", 4)
    multiplexed = links[0][:first] + aux + links[0][first:] + end + links[1]
    assert invoke(multiplexed).returncode == 0
    assert target.read_bytes() == separate[0] + separate[1]

    varied = stereo + links[2]
    assert invoke(varied).returncode == 1
    result = invoke(varied, "opus-chain")
    assert result.returncode == 0, result
    assert result.stdout.strip() == b"OK 48000/2/4800 48000/2/4800 48000/3/4800"
    previous = target.read_bytes()
    assert previous == b"".join(separate)
    for damaged in [stereo[:-1], stereo + links[0], links[0] * 2,
                    stereo[:-1] + bytes([stereo[-1] ^ 1]),
                    links[0] + links[1][:links[1].rindex(b"OggS")]]:
        result = invoke(damaged, "opus-chain")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert target.read_bytes() == previous

    n = sum(len(tuple(packets(data))) for data in links[:2])
    coded = sum((len(tuple(packets(data))) - 2) * ms * 48 * 2
                for data, ms in zip(links[:2], [20, 5], strict=True))
    for limit in [dict(frames=n - 1), dict(samples=coded - 1), dict(budget=coded * 4 - 1)]:
        result = invoke(stereo, **limit)
        assert result.returncode == 1 and b"LimitExceeded" in result.stderr, result
        assert target.read_bytes() == previous
    assert invoke(stereo, frames=n, samples=coded, budget=coded * 4).returncode == 0
    assert target.read_bytes() == separate[0] + separate[1]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
