"""Repackage independent libavif output with split locations and clean apertures."""
from pathlib import Path
import random
import struct
import sys
import tempfile

from PIL import Image
from test_av1_lossless import run


def box(kind, body):
    return struct.pack(">I4s", len(body) + 8, kind) + body


def boxes(data):
    while data:
        size, kind = struct.unpack_from(">I4s", data)
        assert 8 <= size <= len(data)
        yield kind, data[8:size]
        data = data[size:]


def rewrite(source, transforms=(), split=False, prem=False):
    top = dict(boxes(source))
    meta = dict(boxes(top[b"meta"][4:]))
    items = dict(boxes(meta[b"iprp"]))
    loc = meta[b"iloc"]
    assert loc[:8] == bytes.fromhex("0000000044000002")
    payload = bytearray()
    positions = []
    for i in range(2):
        item, ref, count, start, size = struct.unpack_from(">HHHII", loc, 8 + 14 * i)
        assert count == 1 and ref == 0 and item == i + 1
        content = source[start:start+size]
        pieces = [content[:1], content[1:11], content[11:]] if split else [content]
        spans = []
        for piece in reversed(pieces):
            spans.insert(0, (len(payload), len(piece)))
            payload.extend(piece)
            payload.extend(b"gap")
        positions.append(spans)

    if prem:
        meta[b"iref"] += box(b"prem", struct.pack(">HHH", 1, 1, 2))
    ids = bytearray()
    for kind, data in transforms:
        number = len(list(boxes(items[b"ipco"]))) + 1
        items[b"ipco"] += box(kind, data)
        ids.append(128 + number)
    assoc = items[b"ipma"]
    updated = bytearray(assoc[:8])
    at = 8
    for i in range(2):
        size = assoc[at + 2]
        updated.extend(assoc[at:at+2])
        updated.append(size + len(ids))
        updated.extend(assoc[at+3:at+3+size])
        updated.extend(ids)
        at += 3 + size
    items[b"ipma"] = bytes(updated)
    meta[b"iprp"] = b"".join(box(k, v) for k, v in items.items())

    def prefix(base):
        encoded = bytearray(loc[:8])
        for i, spans in enumerate(positions):
            encoded.extend(struct.pack(">HHH", i+1, 0, len(spans)))
            for offset, length in spans:
                encoded.extend(struct.pack(">II", base + offset, length))
        meta[b"iloc"] = bytes(encoded)
        return box(b"ftyp", top[b"ftyp"]) + box(b"meta", bytes(4) + b"".join(box(k,v) for k,v in meta.items()))

    return prefix(len(prefix(0)) + 8) + box(b"mdat", payload)


def exercise(cli, folder):
    src = folder / "source.avif"
    path = folder / "input.avif"
    values = random.Random(53).randbytes(24*16*4)
    Image.frombytes("RGBA", (24, 16), values).save(src, quality=100, speed=6, subsampling="4:4:4")
    source = src.read_bytes()
    assert run(cli, src, "avif-decode").returncode == 0
    out = folder / "out.raw"
    original = out.read_bytes()
    assert original[3::4] == values[3::4]
    print("single extent control passed")
    path.write_bytes(rewrite(source, split=True))
    assert run(cli, path, "avif-decode").returncode == 0
    assert out.read_bytes() == original
    clap = struct.pack(">IIIIiIiI", 38, 2, 12, 1, -3, 2, 1, 1)
    for angle in range(4):
        for axis in (None, 0, 1):
            steps = [(b"clap", clap), (b"irot", bytes([angle]))]
            if axis is not None:
                steps.append((b"imir", bytes([axis])))
            path.write_bytes(rewrite(source, steps, split=True))
            rows = [[original[4*(y*24+x):4*(y*24+x+1)] for x in range(1,20)] for y in range(3,15)]
            for i in range(angle):
                rows = list(zip(*rows))[::-1]
            if axis == 0:
                rows.reverse()
            if axis == 1:
                rows = [row[::-1] for row in rows]
            probe = run(cli, path, "avif-probe")
            assert f"{len(rows[0])}x{len(rows)}".encode() in probe.stdout, probe
            result = run(cli, path, "avif-decode")
            assert result.returncode == 0, result
            assert out.read_bytes() == b"".join(b"".join(row) for row in rows)
    path.write_bytes(rewrite(source, prem=True))
    assert run(cli, path, "avif-decode").returncode == 0
    straight = bytearray(original)
    for i in range(0, len(original), 4):
        alpha = original[i+3]
        for j in range(i, i+3):
            straight[j] = min(255, (original[j]*255 + alpha//2)//alpha) if alpha else 0
    assert out.read_bytes() == straight
    bad = bytearray(rewrite(source, split=True))
    pos = bad.index(b"iloc") + 18 + 8
    bad[pos:pos+4] = (len(bad)-1).to_bytes(4, "big")
    wrong_target = bytearray(path.read_bytes())
    wrong_target[wrong_target.index(b"prem") + 9] = 1
    # The alpha association must agree with the primary item. Drop only
    # alpha's mirror while preserving its rotation.
    unequal = bytearray(rewrite(source, [(b"irot", bytes([1])), (b"imir", bytes([0]))]))
    pos = unequal.index(b"ipma") - 4
    last = pos + int.from_bytes(unequal[pos:pos+4], "big") - 1
    unequal[last] = 0
    for data in [bad, wrong_target, unequal, rewrite(source, [(b"irot", bytes([4]))]),
                 rewrite(source, [(b"imir", bytes([2]))]),
                 rewrite(source, [(b"clap", clap[:4] + bytes(4) + clap[8:])]),
                 rewrite(source, [(b"clap", clap[:-1])])]:
        path.write_bytes(data)
        assert run(cli, path, "avif-decode").returncode == 1
        assert out.read_bytes() == straight


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
