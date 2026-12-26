"""Compare the native Slime CLI's output bytes and exit status with jq."""
from pathlib import Path
import subprocess
import sys
import tempfile


binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/slimejq/bin/slimejq").resolve()


def compare(args, data=b""):
    expected = subprocess.run(["jq", *args], input=data, capture_output=True, check=True, timeout=10)
    actual = subprocess.run([binary, *args], input=data, capture_output=True, timeout=10)
    if actual.returncode != 0 or actual.stdout != expected.stdout:
        offset = next((i for i, (a, b) in enumerate(zip(actual.stdout, expected.stdout)) if a != b),
                      min(len(actual.stdout), len(expected.stdout)))
        raise AssertionError((args, actual.returncode, actual.stderr[:200], offset,
                              actual.stdout[offset:offset+100], expected.stdout[offset:offset+100]))


def reject(query, data, code):
    run = subprocess.run([binary, "-c", query, "-"], input=data, capture_output=True, timeout=10)
    if run.returncode != code or run.stdout or not run.stderr:
        raise AssertionError((query, data[:80], run.returncode, run.stdout[:80], run.stderr[:200]))


rows = [
    br'{"id":1,"level":"ok","status":200,"ms":0.25,"tag":{"a":[1,true,null]}}',
    br'{"\u0069d":2,"le\u0076el":"a\t\"b\\c\/d\n","status":400,"ms":-1}',
    br'{"id":3,"level":"\ud83d\ude80\u0000","st\u0061tus":500,"ms":42}',
    '{"id":4,"level":"東京 café","status":503,"ms":null}'.encode(),
    br'{"id":5,"status":404,"statusCode":9,"state":"ready"}',
    b'{}',
]
stream = b"\r\n".join(rows)
array = b"[\n" + b",\n".join(rows) + b"\n]"
compare(["-r", ".level"], stream)
compare(["-c", "select(.status >= 400) | {id, level, ms}", "-"], stream)
compare(["-r", ".[] | select(.status >= 500) | .id"], array)
compare(["-c", "--", ".[] | {x: .id, id, state, status, statusCode, tag, absent}"], array)
compare(["."], array)
compare(["-c", ".[]"], b'{"k":[false,0],"v":{"item":"yes"}}')
compare(["-c", ".[]"], b"[] {}")
compare(["-c", "."], b'null false true -4 0 1.25 "hello" [] {}')
compare(["-c", "."], b" \r\n\t")
compare(["-c", "select(.level == null)"], stream)
compare(["-r", r'select(.level == "\u6771京 caf\u00e9") | .id'], stream)
compare(["-c", "select(.status >= 200) | {a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p}"], stream)

# Compare numeric values with different spellings without testing lexeme rendering.
mixed = [b"null", b"false", b"true", b"-2.5", b"-1e-2", b"0", b"1.25", b"125e-2",
         b"1.251", b'"a"', br'"\u0062"', b"[]", b"{}"]
values = b"\n".join(b'{"id":%d,"v":%s}' % (i, value) for i, value in enumerate(mixed))
for operator, rhs in [("==", "1.25"), ("!=", "false"), ("<", "-0.001"),
                      ("<=", "true"), (">", '"a"'), (">=", "0")]:
    compare(["-c", f"select(.v {operator} {rhs}) | .id"], values)

# Cross input and output buffer boundaries in both array and JSONL streams.
compare(["-c", "{id,level,ms}"], (stream + b"\n") * 2500)
with tempfile.NamedTemporaryFile() as source:
    source.write(b"[" + b",".join(rows * 1500) + b"]")
    source.flush()
    compare(["-r", ".[] | select(.status >= 500) | .level", source.name])

for query in ("select(.x = 1)", "select(.x == [1])", ".[] |", "{x, x: .id}", ".a.b",
              "{a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p,q}"):
    reject(query, b"{}", 3)
for bad in (b'{"x":', b'[0,]', b'{"x":01}', br'{"x":"\q"}', br'"\uD800"',
            b'{"id":1,"ignored":[true,false,]}', b'"unclosed', b'1e+'):
    reject(".id" if bad.startswith(b"{") else ".", bad, 4)


# Cached keys must be rechecked on every object, even after the same layout
# has appeared repeatedly. Cover every short-key width and integer boundary.
stable = b'{"a":1,"aa":2,"aaa":3,"aaaa":4,"aaaaa":5,"aaaaaa":6,"aaaaaaa":7}\n'
different = br'{"aaa":13,"a":11,"aax":10,"aaaaaaa":17,"\u0061a":12,"aaaaaaaa":18}'
compare(["-c", "{a,aa,aaa,aaaa,aaaaa,aaaaaa,aaaaaaa,aaaaaaaa}"],
        stable * 128 + different + b"\n" + stable)
compare(["-r", ".v"], b'{"v":"' + b"x" * 600000 + br'\u263a"}')
compare(["-c", "select(.id >= 100) | .id"],
        b"\n".join(b'{"id":' + str(10**n + k).encode() + b',"x":true}'
                   for n in range(12) for k in (-1, 0, 1)))
for malformed in (b'{"a":1,"b":"\x01"}', b'{"a":1,"b":"\xff"}', b'{"a":12345x,"b":0}'):
    reject(".a", malformed, 4)

print("Passed jq differential, streaming and error checks")
