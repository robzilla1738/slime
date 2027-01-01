"""Check cropped chroma planes and independently generated quantization settings."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class CroppedIDR(unittest.TestCase):
    def test_chroma_planes(self):
        cli = Path(os.environ["MCLI"]).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            ff = ["ffmpeg", "-loglevel", "error"]
            env = dict(os.environ, SLIME_GRANT_FS_ROOT=tmp)
            for qp in (6, 29, 47):
                with self.subTest(qp=qp):
                    packet = f"bars{qp}.h264"
                    subprocess.run(ff + [
                        "-f", "lavfi", "-i", "smptebars=size=122x86",
                        "-pix_fmt", "yuv420p", "-c:v", "libx264", "-frames:v", "1",
                        "-threads", "1", "-profile:v", "baseline", "-qp", str(qp),
                        "-x264-params", "aud=1:keyint=1:chroma-qp-offset=3", packet
                    ], cwd=tmp, check=True)
                    expected = subprocess.check_output(ff + [
                        "-i", packet, "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"
                    ], cwd=tmp)
                    output = packet + ".yuv"
                    subprocess.run([cli, "h264-idr", packet, output], cwd=tmp, env=env, check=True)
                    actual = (Path(tmp) / output).read_bytes()
                    self.assertEqual(len(actual), 122 * 86 * 3 // 2)
                    self.assertTrue(actual == expected, "cropped plane bytes differ")


if __name__ == "__main__":
    unittest.main()
