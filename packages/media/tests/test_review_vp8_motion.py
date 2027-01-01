"""Independent VP8 review with motion, partial macroblocks and keyframe resets."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest


class VP8Motion(unittest.TestCase):
    def test_cropped_pan_across_keyframes(self):
        cli = Path(os.environ["MCLI"]).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(os.environ, SLIME_GRANT_FS_ROOT=tmp)
            ff = ["ffmpeg", "-loglevel", "error"]
            subprocess.run(ff + [
                "-f", "lavfi", "-i", "testsrc2=s=158x118:r=9",
                "-vf", "crop=102:70:2*n:n", "-frames:v", "19", "-g", "6",
                "-c:v", "libvpx", "-threads", "1", "-b:v", "135k", "pan.ivf"
            ], cwd=tmp, check=True)
            expected = subprocess.check_output(ff + [
                "-i", "pan.ivf", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"
            ], cwd=tmp)
            self.assertEqual(len(expected), 102 * 70 * 3 * 19 // 2)
            subprocess.run(ff + ["-i", "pan.ivf", "-c", "copy", "pan.webm"], cwd=tmp, check=True)
            for mode, suffix in (("vp8-ivf", "ivf"), ("webm-vp8", "webm")):
                with self.subTest(mode=mode):
                    output = suffix + ".yuv"
                    subprocess.run([cli, mode, "pan." + suffix, output], cwd=tmp, env=env, check=True)
                    actual = (Path(tmp) / output).read_bytes()
                    self.assertEqual(len(actual), len(expected))
                    self.assertTrue(actual == expected, "decoded plane bytes differ")


if __name__ == "__main__":
    unittest.main()
