"""Compare a clipped-duration speech-band sweep with the independent system decoder."""
import math
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
from array import array
from test_opus_silk import reference as native_pcm


def compare(cli):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        rate = 16000
        # Non-integral frame count with start and end trim. Frequency rises over time.
        samples = array("h", (int(5000 * math.sin(2*math.pi*(330*i/rate + 190*(i/rate)**2)))
                              for i in range(13761)))
        def ff(*args, data=None):
            return sp.run(["ffmpeg", "-v", "error", *args], input=data, capture_output=True, check=True).stdout
        ff('-f','s16le','-ar',str(rate),'-ac','1','-i','-','-c:a','libopus','-application','voip',
           '-frame_duration','40','-b:a','12k',root/'sweep.ogg',data=samples.tobytes())
        reference = array("h", ff('-c:a','libopus','-i',root/'sweep.ogg','-ar',str(rate),'-f','s16le','-'))
        sp.run([Path(cli).resolve(), 'opus-decode', 'sweep.ogg', 'sweep.pcm'], cwd=work,
               env=dict(os.environ, SLIME_GRANT_FS_ROOT=work), check=True)
        out = array('f', (root/'sweep.pcm').read_bytes())
        assert len(reference) == len(out) == len(samples), (len(samples),len(reference),len(out))
        agreement = sum(x*y for x,y in zip(out,reference)) / math.sqrt(sum(x*x for x in out)*sum(y*y for y in reference))
        print(len(out), agreement)
        assert agreement > 0.99
        expected = native_pcm((root/'sweep.ogg').read_bytes(), rate)
        assert len(expected) == len(out)
        energy = sum(x*x for x in expected)
        error = sum((x-y)**2 for x,y in zip(expected,out))
        print("native-rate SNR", 10*math.log10(energy / max(error, 1e-30)))
        assert error < energy / 1000

if __name__ == "__main__":
    compare(sys.argv[1])
