"""Compare compiled freestanding Slime text routines against Python's independent decoders."""

import csv
import ctypes as c
import io
import sys


class Slice(c.Structure):
    _fields_ = [("ptr", c.c_void_p), ("length", c.c_size_t)]

    @classmethod
    def view(cls, data):
        return cls(c.cast(data, c.c_void_p), len(data))


def check_utf8():
    fixtures = [
        b"", b"plain ASCII", "A\0é€😀\ufeff\U0010ffff".encode(),
        b"X\xc0\xaf", b"\x80\xbf\xf5\xff", b"a\xe2\x82A", b"\xe2\xc2\xa2",
        b"\xf0\x9f\x98", b"\xf4\x90\x80\x80", b"\xe0\x80\xaf",
        b"x\xed\xa0\x80z", b"\xf0\x80\x80\x80", b"ab\xed\x9f\xbf",
        b"\xe0\xa0\x80\xf0\x90\x80\x80", bytes(range(256)),
    ]
    calls = 0
    for data in fixtures:
        for replace in (False, True):
            try:
                text = data.decode("utf-8", "replace" if replace else "strict")
                expected = list(map(ord, text))
            except UnicodeDecodeError as err:
                expected = 2**32 + err.start
            # len + 1 asks the probe to use the single-slice API.
            for split in range(len(data) + 2):
                out = (c.c_uint32 * len(data))()
                n = lib.check_scalars(Slice.view(data), split, replace, Slice.view(out))
                actual = out[:n] if n <= len(out) else n
                assert actual == expected, (data, replace, split, expected, actual)
                calls += 1
    print(f"UTF-8 oracle passed {calls} slice and split checks")


def fnv1a(data):
    digest = 14695981039346656037
    for byte in data:
        digest = ((digest ^ byte) * 1099511628211) % 2**64
    return digest


def csv_events(data):
    rows = list(csv.reader(io.StringIO(data.decode(), newline=""), strict=True))
    events = []
    for index, row in enumerate(rows):
        # The Slime dialect treats an empty line as one empty field.
        fields = row or [""]
        for column, text in enumerate(fields):
            field = text.encode()
            events.append((1, index, column, len(field), fnv1a(field)))
        events.append((2, index, len(fields), 0, 0))
    events.append((3, len(rows), 0, 0, 0))
    return events


def compare_csv(data, *, field_limit=256, record_limit=4096, allow_cr=False, error=None):
    expected = [error] if error else csv_events(data)
    for split in range(len(data) + 2):
        out = (c.c_uint64 * (128 * 5))()
        n = lib.check_records(Slice.view(data), split, field_limit, record_limit, allow_cr, Slice.view(out))
        assert 0 < n <= 128, (data, split, n)
        actual = [tuple(out[i:i + 5]) for i in range(0, 5 * n, 5)]
        assert actual == expected, (data, split, expected, actual)
    return len(data) + 2


def check_csv():
    fixtures = [
        b"", b"\n", b"\r\n", b"\n\r\n", b",", b",,", b'""', b'""""', b'""\n',
        b'a,b,\r\n,x,\nlast', b'"a,b","x\ny","z\rw","t\r\nu"\r\n',
        '"é😀","a""b",end\r\n"mid\nline",€'.encode(), b'x' * 256,
    ]
    calls = sum(compare_csv(data) for data in fixtures)
    calls += compare_csv(b'a\rb,\r\r\n"c"\r', allow_cr=True)
    calls += compare_csv(b'"a""b"\r\n', field_limit=3, record_limit=8)
    calls += compare_csv(b'x' * 257, field_limit=257)
    # Errors specify kind, stream offset, record, field, reserved.
    calls += compare_csv(b'x\n1,b"c', error=(4, 5, 1, 1, 0))
    calls += compare_csv(b'"x"y', error=(5, 3, 0, 0, 0))
    calls += compare_csv(b'a,"x\ny', error=(6, 2, 0, 1, 0))
    calls += compare_csv(b'a\rb', error=(7, 1, 0, 0, 0))
    calls += compare_csv(b'a,b\r', error=(7, 3, 0, 1, 0))
    calls += compare_csv(b'x' * 257, error=(8, 256, 0, 0, 0))
    calls += compare_csv(b'"a""b"', field_limit=2, error=(8, 4, 0, 0, 0))
    calls += compare_csv(b'12,34', record_limit=4, error=(9, 4, 0, 1, 0))
    calls += compare_csv(b'x\r\n', record_limit=2, error=(9, 2, 0, 0, 0))
    print(f"CSV oracle passed {calls} slice and split checks")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("The text oracle requires Python assertions")
    lib = c.CDLL(sys.argv[1])
    lib.check_scalars.argtypes = (Slice, c.c_uint32, c.c_uint8, Slice)
    lib.check_scalars.restype = c.c_uint64
    lib.check_records.argtypes = (Slice, c.c_uint32, c.c_uint32, c.c_uint32, c.c_uint8, Slice)
    lib.check_records.restype = c.c_uint32
    check_utf8()
    check_csv()
