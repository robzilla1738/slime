"""AVC explicit bi-prediction with separately weighted chroma and luma."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_d09_codecs_gpu import run_cli


def ue(value):
    bits = f"{value + 1:b}"
    return "0" * (len(bits) - 1) + bits


def se(value):
    return ue(2 * abs(value) - int(value > 0))


def align(bits):
    return bits + "0" * (-len(bits) % 8)


def nal(header, bits):
    data = align(bits + "1")
    result = bytearray([0, 0, 0, 1, header])
    for index in range(0, len(data), 8):
        value = int(data[index:index + 8], 2)
        if value <= 3 and result[-2:] == bytes(2):
            result.append(3)
        result.append(value)
    return result


def stream():
    # Main profile, one macroblock per picture, 4-bit POC and frame numbers.
    sequence = f"{77:08b}{0:08b}{20:08b}" + ue(0)*4 + ue(2) + "0" + ue(0)*2 + "1100"
    params = ue(0)*2 + "00" + ue(0)*3 + "001" + se(0)*3 + "000"
    result = nal(103, sequence) + nal(104, params)
    # IDR and P references, PCM to make every sample independently predictable.
    for number, (y, u, v) in enumerate([(49, 27, 210), (193, 204, 37)]):
        if not number:
            prefix = ue(0) + ue(2) + ue(0) + "0000" + ue(0) + "000000" + se(0) + ue(25)
        else:
            prefix = ue(0)*3 + "00010100000" + se(0) + ue(0) + ue(30)
        samples = f"{y:08b}"*256 + f"{u:08b}"*64 + f"{v:08b}"*64
        result += nal(101 if not number else 65, align(prefix) + samples)
    # L0 omits chroma (implicit weight 128 at denominator 7). L1 omits
    # luma. Explicit values include negative weights and unequal offsets.
    pred = ue(1) + ue(7) + "1" + se(-1) + se(31) + "001"
    pred += se(126) + se(-18) + se(-47) + se(-3)
    prefix = ue(0) + ue(1) + ue(0) + "001000101000" + pred + se(0)
    result += nal(1, prefix + ue(0) + ue(3) + se(0)*4 + ue(0))
    return result


def review(cli):
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        (root / "input.h264").write_bytes(stream())
        reference = subprocess.check_output(["ffmpeg", "-v", "error", "-xerror", "-i", "input.h264",
                                             "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], cwd=root)
        assert len(reference) == 3*384
        # The B picture is second in presentation order, independently
        # computed using one weighted sum then the rounded offset average.
        assert reference[384:768] == bytes([100])*256 + bytes([105])*64 + bytes([97])*64
        run = run_cli(cli, root, ["h264-video", "input.h264", "out"])
        assert run.returncode == 0, run
        assert (root / "out").read_bytes() == reference


if __name__ == "__main__":
    review(Path(sys.argv[1]).resolve())
