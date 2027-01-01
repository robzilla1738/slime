"""Compare byte indexing and range checks for multibyte strings with Go."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

def main(port, slime):
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        src = base / 'source'
        src.mkdir()
        (src/'go.mod').write_text('module bytesample\n\ngo 1.21\n')
        (src/'bytes.go').write_text('''package bytesample
func Wide(s string) bool {
    if len(s) != 3 { return false }
    return s[0] == 0xc3 && s[1] == 0xa9 && s[2] == 'A'
}
''')
        (src/'bytes_test.go').write_text('''package bytesample
import "testing"
func TestWide(t *testing.T) {
    if !Wide("éA") { t.Fatal("unicode") }
    if Wide("é") { t.Fatal("truncated") }
    if Wide("abc") { t.Fatal("plain") }
}
''')
        sp.run(['go','test','./...'], cwd=src,env=dict(os.environ,GOPROXY='off'),check=True)
        dest = base/'translated'
        sp.run([port,'pkg','go',src,'-o',dest,'--check-with',slime],check=True)
        sp.run([slime,'test',dest,'--offline','--no-record'],check=True)

if __name__ == "__main__":
    main(*sys.argv[1:])
