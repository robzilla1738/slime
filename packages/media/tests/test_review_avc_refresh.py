"""Independent crop and reference reset check with two horizontal slices."""
import subprocess as sp
import sys
import os
from pathlib import Path
from tempfile import TemporaryDirectory

def run(*args):
    return sp.run(args, stdout=sp.PIPE, check=True).stdout

def main(binary):
    with TemporaryDirectory() as tmp:
        movie = Path(tmp) / 'motion.h264'
        run('ffmpeg', '-v','error','-f','lavfi','-i','testsrc2=size=94x62:rate=13',
            '-frames:v','17','-c:v','libx264','-profile:v','baseline',
            '-x264-params','ref=1:slices=2:keyint=5:scenecut=0:weightp=0',movie)
        expected = run('ffmpeg','-v','error','-i',movie,'-fps_mode','passthrough','-f','rawvideo','-pix_fmt','yuv420p','-')
        assert len(expected) == 94 * 62 * 3 // 2 * 17
        sp.run([Path(binary).resolve(), 'h264-video', movie.name, 'out.yuv'],
               cwd=tmp, env=dict(os.environ, SLIME_GRANT_FS_ROOT=tmp), check=True)
        decoded = (Path(tmp) / 'out.yuv').read_bytes()
        assert decoded == expected, (len(decoded),len(expected))

if __name__ == '__main__':
    main(sys.argv[1])
