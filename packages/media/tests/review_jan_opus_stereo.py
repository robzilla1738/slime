"""Decode an off-frame impulse train with unequal left and right channels."""
import sys
import os
from array import array
from pathlib import Path
import subprocess as sp
import tempfile
import math


def run(cli):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        n = 23471
        samples = array("h")
        for i in range(n):
            samples.extend((12000 if i % 700 == 0 else 0, int(4000 * math.cos(i * 0.22))))
        path = root/'split.ogg'
        sp.run(['ffmpeg','-v','error','-f','s16le','-ar','48000','-ac','2','-i','-',
                '-c:a','libopus','-application','lowdelay','-frame_duration','5',
                '-b:a','128k',path],input=samples.tobytes(),check=True)
        ref = array('f',sp.check_output(['ffmpeg','-v','error','-c:a','libopus','-i',path,
                                         '-f','f32le','-']))
        sp.run([Path(cli).resolve(),'opus-decode',path.name,'out.f32'],cwd=tmp,
               env=dict(os.environ, SLIME_GRANT_FS_ROOT=tmp),check=True)
        decoded = array('f',(root/'out.f32').read_bytes())
        assert len(ref) == len(decoded) == n*2
        for c in range(2):
            power = sum(x*x for x in ref[c::2])
            error = sum((x-y)**2 for x,y in zip(ref[c::2],decoded[c::2]))
            print(c, 10*math.log10(power/max(1e-30,error)))
            assert error < power/10000

if __name__ == '__main__':
    run(sys.argv[1])
