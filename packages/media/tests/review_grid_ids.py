"""Long item IDs sharing their low 16 bits must resolve to distinct tiles."""
from pathlib import Path
from struct import pack, unpack_from
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def u32(n):
    return pack(">I", n)


def box(name, data):
    return u32(8+len(data)) + name.encode() + data


def prop(source, name):
    pos = source.index(name.encode())-4
    return source[pos:pos+unpack_from(">I", source, pos)[0]]


def grid(tiles, bad):
    root, red, teal = 65537, 131073, 196609
    ids = [root, red, teal]
    parts = [bytes([0,1,1,0])+u32(64)+u32(118)] + [prop(t, "mdat")[8:] for t in tiles]
    ftyp = prop(tiles[0], "ftyp")
    pitm = box("pitm", u32(1<<24)+u32(root))
    info = b"".join(box("infe", u32(3<<24)+u32(i)+bytes(2)
                        +(b"grid" if i == root else b"av01")+b"\0") for i in ids)
    iinf = box("iinf", u32(1<<24)+u32(3)+info)
    refs = box("iref", u32(1<<24)+box("dimg", pack(">IHII", root, 2, teal, 1 if bad else red)))
    props = box("ispe", u32(0)+u32(64)+u32(118))
    props += b"".join(prop(tiles[0], k) for k in ("ispe","pixi","av1C","colr"))
    links = u32(root)+bytes([2,1,3])
    for i in [red,teal]:
        links += u32(i)+bytes([4,2,3,132,5])
    iprp = box("iprp", box("ipco", props)+box("ipma", u32(1<<24)+u32(3)+links))

    def meta(offset):
        iloc = u32(2<<24)+bytes([68,0])+u32(3)
        for i, part in zip(ids, parts):
            iloc += pack(">IHHHII", i,0,0,1,offset,len(part))
            offset += len(part)
        return box("meta", u32(0)+prop(tiles[0],"hdlr")+pitm+box("iloc",iloc)+iinf+refs+iprp)

    return ftyp + meta(len(ftyp)+len(meta(0))+8) + box("mdat", b"".join(parts))


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    tiles, decoded = [], []
    for color in ("red", "teal"):
        subprocess.run(["ffmpeg","-loglevel","error","-y","-f","lavfi","-i",
                        f"color={color}:size=64x64","-frames:v","1","-c:v","libsvtav1",
                        "-preset","12","tile.avif"], check=True, cwd=root, stderr=subprocess.PIPE)
        tiles.append((root/"tile.avif").read_bytes())
        run_cli(sys.argv[1], root, ["avif-decode","tile.avif",color]).check_returncode()
        decoded.append((root/color).read_bytes())
    for bad in (False, True):
        (root/"grid.avif").write_bytes(grid(tiles,bad))
        result = run_cli(sys.argv[1],root,["avif-decode","grid.avif",str(bad)])
        if bad:
            assert result.returncode == 1, result
        else:
            assert result.returncode == 0, result
            assert (root/"False").read_bytes() == decoded[1]+decoded[0][:54*64*4]
