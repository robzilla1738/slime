"""Open-ended Matroska clusters end only at sibling element boundaries."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_vp9 import run
from test_vp9_video import encode
from test_webm_opus import elem

CLUSTER = bytes.fromhex("1f43b675")
SEGMENT = bytes.fromhex("18538067")


def clusters(body):
    # The muxed recording uses streaming Segment and finite Cluster sizes.
    offset = body.index(CLUSTER)
    assert body[body.index(SEGMENT)+4:][:8] == b"\x01" + b"\xff"*7
    pieces = []
    while offset < len(body):
        assert body.startswith(CLUSTER, offset)
        size = offset + 4
        width = 9 - body[size].bit_length()
        start = size + width
        end = start + int.from_bytes(body[size:start], "big") - (1 << (width * 7))
        pieces.append(body[start:end])
        offset = end
    assert len(pieces) >= 3 and offset == len(body)
    return pieces


def live(body, pieces, mixed):
    data = bytearray(body[:body.index(CLUSTER)])
    for i, payload in enumerate(pieces):
        if mixed and i % 2:
            data.extend(elem("1f43b675", payload))
            continue
        width = i % 8 + 1
        data.extend(CLUSTER + ((1 << (7 * width + 1)) - 1).to_bytes(width, "big"))
        data.extend(payload)
        # Cluster-like bytes inside a finite global Void are not boundaries.
        data.extend(elem("ec", CLUSTER + b"\xff" + SEGMENT + b"\xff"))
        if i == 1:
            data.extend(elem("1254c367", b""))
    return bytes(data)


def verify(cli, root):
    video = root / "test.ivf"
    encode(video, "testsrc2=size=134x94:rate=12", 14, ["-lag-in-frames", "0"])
    mux = subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", video, "-f", "lavfi", "-i",
        "anoisesrc=seed=24:duration=1:sample_rate=48000", "-map", "0:v", "-map", "1:a",
        "-c:v", "copy", "-c:a", "libopus", "-cluster_time_limit", "90", "-f", "webm", "pipe:1"])
    parts = clusters(mux)
    expected = {}
    output = root / "out.raw"
    assert len(parts) >= 8
    for mode in ("webm-vp9", "webm-opus"):
        control = run(cli, root, mux, mode)
        assert control.returncode == 0, control
        expected[mode] = output.read_bytes()
    assert len(expected["webm-vp9"]) == 14 * 134 * 94 * 3 // 2
    assert len(expected["webm-opus"]) == 48000 * 4
    print(len(parts), "finite clusters decoded", flush=True)
    for mixed in (False, True):
        data = live(mux, parts, mixed)
        for mode, raw in expected.items():
            r = run(cli, root, data, mode)
            assert r.returncode == 0, r
            assert output.read_bytes() == raw
        probe = run(cli, root, data, "webm-probe")
        assert probe.returncode == 0 and probe.stdout.strip().endswith(f"clusters={len(parts)}"), probe
    header = mux[:mux.index(CLUSTER)]
    for broken in (live(mux, parts, False)[:-1],
                   header + CLUSTER + b"\xff\xa3\xff" + parts[0],
                   header + elem("1f43b675", parts[0] + elem("1f43b675", parts[1]))):
        for mode in expected:
            r = run(cli, root, broken, mode)
            assert r.returncode == 1 and "ERR " in r.stderr, r
            assert output.read_bytes() == expected["webm-opus"]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        verify(Path(sys.argv[1]).resolve(), Path(folder))
