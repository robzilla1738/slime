"""Independent AVIF grids built from individually verified libavif-coded cells."""
from io import BytesIO
from pathlib import Path
import random
from struct import pack, unpack_from
import sys
import tempfile

from PIL import Image
from test_avif_items import box, boxes, run


def make_grid(images, alpha, wide, w, h, cols=2):
    fmt = ">II" if wide else ">HH"
    descriptor = bytes([0, wide, len(images) // cols - 1, cols - 1]) + pack(fmt, w, h)
    payloads = {1: descriptor}
    associations = {1: [1, 2, 4]}
    props = [box(b"ispe", bytes(4) + pack(">II", w, h))]
    if alpha:
        payloads[2] = descriptor
        associations[2] = [1, 5, 7]
    order = list(range(3, len(images) + 3))[::-1]
    for i, image in zip(order, images):
        meta = dict(boxes(dict(boxes(image))[b"meta"][4:]))
        ipco = dict(boxes(meta[b"iprp"]))[b"ipco"]
        if i == order[0]:
            props.extend(box(t, p) for t, p in list(boxes(ipco))[1:])
            props.append(box(b"ispe", bytes(4) + pack(">II", 64, 64)))
            tile_size = len(props)
        for plane in range(1 + alpha):
            start, size = unpack_from(">II", meta[b"iloc"], 14 + plane * 14)
            cell = i + plane * len(order)
            payloads[cell] = image[start:start+size]
            associations[cell] = [tile_size, 5, 134] if plane else [tile_size, 2, 131, 4]
    fields = "I" if wide else "H"
    refs = bytearray(bytes([wide, 0, 0, 0]))
    for plane in range(1 + alpha):
        targets = [i + plane * len(order) for i in order]
        refs.extend(box(b"dimg", pack(">" + fields + "H" + fields * len(order),
                                     1 + plane, len(order), *targets)))
    if alpha:
        refs.extend(box(b"auxl", pack(">" + fields + "H" + fields, 2, 1, 1)))
    ids = sorted(payloads)
    iinf = bytearray(bytes(4) + pack(">H", len(ids)))
    ipma = bytearray(bytes(4) + pack(">I", len(ids)))
    for i in ids:
        typ = b"grid" if i < 3 else b"av01"
        iinf.extend(box(b"infe", bytes([2, 0, 0, int(i >= 3)]) + pack(">HH", i, 0) + typ + b"\0"))
        ipma.extend(pack(">HB", i, len(associations[i])) + bytes(associations[i]))
    iprp = box(b"ipco", b"".join(props)) + box(b"ipma", ipma)
    ftyp = box(b"ftyp", b"avif" + bytes(4) + b"avifmif1miaf")
    data = bytearray()
    loc = bytearray(bytes.fromhex("010000004400") + pack(">H", len(ids)))
    for i in ids:
        loc.extend(pack(">HHHHII", i, 1, 0, 1, len(data), len(payloads[i])))
        data.extend(payloads[i])
    fields = [(b"hdlr", meta[b"hdlr"]), (b"pitm", meta[b"pitm"]), (b"iloc", loc),
              (b"iinf", iinf), (b"iref", refs), (b"iprp", iprp), (b"idat", data)]
    return ftyp + box(b"meta", bytes(4) + b"".join(box(k, p) for k, p in fields))


def check(cli, folder, alpha, wide, sub):
    w, h = 112, 104
    mode = "RGBA" if alpha else "RGB"
    images = []
    cell = folder / "cell.avif"
    grid = folder / "grid.avif"
    output = folder / "out.raw"
    expected = Image.new("RGBA", (128, 128))
    for i in range(4):
        pixels = random.Random(i).randbytes(64 * 64 * len(mode))
        Image.frombytes(mode, (64, 64), pixels).save(cell, speed=6, quality=90, subsampling=sub)
        images.append(cell.read_bytes())
        assert run(cli, cell, "avif-decode").returncode == 0
        decoded = Image.frombytes("RGBA", (64, 64), output.read_bytes())
        expected.paste(decoded, (64 * (i % 2), 64 * (i // 2)))
    payload = make_grid(images, alpha, wide, w, h)
    grid.write_bytes(payload)
    with Image.open(BytesIO(payload)) as reference:
        assert reference.size == (w, h)
        oracle = reference.convert("RGBA").tobytes()
    truth = expected.crop((0, 0, w, h)).tobytes()
    if sub == "4:4:4":
        assert max(abs(a - b) for a, b in zip(oracle, truth, strict=True)) <= 1
    probe = run(cli, grid, "avif-probe")
    assert f"{w}x{h}".encode() in probe.stdout, probe
    result = run(cli, grid, "avif-decode")
    assert result.returncode == 0 and output.read_bytes() == truth, result
    print(mode, sub, "wide" if wide else "short", len(truth), "grid bytes exact")
    dimg = payload.index(b"dimg") + (10 if wide else 8)
    size = 4 if wide else 2
    for value in (0, 1, 3, 99):
        grid.write_bytes(payload[:dimg] + value.to_bytes(size, "big") + payload[dimg + size:])
        assert run(cli, grid, "avif-decode").returncode != 0 and output.read_bytes() == truth
    for bad in (make_grid(images, alpha, wide, 129, h), make_grid(images, alpha, wide, w, 64),
                payload.replace(b"av01", b"grid", 1), payload.replace(b"dimg", b"free", 1)):
        grid.write_bytes(bad)
        assert run(cli, grid, "avif-decode").returncode != 0 and output.read_bytes() == truth


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        for alpha, wide, sub in ((False, False, "4:4:4"), (True, True, "4:4:4"), (False, True, "4:2:0")):
            check(Path(sys.argv[1]).resolve(), Path(tmp), alpha, wide, sub)
