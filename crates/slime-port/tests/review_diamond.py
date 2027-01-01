"""Compare a diamond of guarded C headers and non-associative expressions."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

def check(port, slime):
    with TemporaryDirectory() as directory:
        base = Path(directory)
        src = base / 'source'
        src.mkdir()
        (src/'point.h').write_text('#ifndef POINT_H\n#define POINT_H\ntypedef struct Point { int x; int y; } Point;\n#endif\n')
        (src/'a.h').write_text('#include "point.h"\nint offset(Point p);\n')
        (src/'b.h').write_text('#include "point.h"\nint ratio(Point p);\n')
        (src/'a.c').write_text('#include "a.h"\nint offset(Point p) { return 29 - (p.x - p.y); }\n')
        (src/'b.c').write_text('#include "b.h"\nint ratio(Point p) { return 72 / (p.x / p.y); }\n')
        (src/'main.c').write_text('#include "a.h"\n#include "b.h"\nint main(void) { Point p = {12, 3}; return offset(p) + ratio(p); }\n')
        subprocess.run(['clang', *sorted(src.glob('*.c')), '-o', base/'ref'],check=True)
        expected = subprocess.run([base/'ref']).returncode
        assert expected == 38
        dest=base/'translated'
        subprocess.run([port,'pkg','c',src,'-o',dest,'--check-with',slime],check=True)
        result = subprocess.run([slime,'run',dest,'--no-record'], stdout=subprocess.PIPE, check=True)
        assert int(result.stdout) == expected, result

if __name__ == '__main__':
    check(*sys.argv[1:])
