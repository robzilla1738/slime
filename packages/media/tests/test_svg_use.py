"""Independent pixel answers for local SVG graphics, symbols and expansion limits."""
from pathlib import Path
import sys
import tempfile

from test_h264 import decode


def picture(*boxes):
    out = bytearray(16 * 12 * 4)
    for x, y, w, h, rgb in boxes:
        for row in range(y, y + h):
            for col in range(x, x + w):
                index = (row * 16 + col) * 4
                out[index:index + 4] = bytes.fromhex(rgb + 'ff')
    return bytes(out)


def exercise(cli, root):
    source = root / 'sprite.svg'
    target = root / 'pixels'
    red, blue = 'ed1030', '3764be'

    def check(body, expected):
        source.write_text(f'<svg width="16" height="12">{body}</svg>')
        target.write_bytes(b'previous image')
        result = decode(cli, source, target, 'svg-render')
        if isinstance(expected, str):
            assert result.returncode == 1 and expected.encode() in result.stderr, (body, result)
            assert target.read_bytes() == b'previous image'
        else:
            assert result.returncode == 0, (body, result)
            pixels = target.read_bytes()
            assert pixels == expected, (body, len(pixels), next(
                (n for n, (a, b) in enumerate(zip(pixels, expected)) if a != b), None))

    tile = '<rect width="3" height="2" id="tile"/>'
    check(f'<rect width="3" height="2" fill="#{red}"/>', picture((0, 0, 3, 2, red)))
    check(f'<defs>{tile}</defs>', picture())
    print("plain rectangle and inert definitions exact", flush=True)
    check(f'<defs>{tile}</defs><use href="#tile" x="2" y="3" fill="#{red}"/>'
          f'<use xlink:href="#tile" x="8" y="2" fill="#{blue}"></use>',
          picture((2, 3, 3, 2, red), (8, 2, 3, 2, blue)))
    check(f'<use href="#pair" x="1" y="1" transform="scale(2)" fill="#{red}"/>'
          f'<defs><g id="pair"><use href="#tile"/><use x="3" y="2" href="#tile" fill="#{blue}"/></g>'
          f'{tile}</defs>', picture((2, 2, 6, 4, red), (8, 6, 6, 4, blue)))
    check(f'<defs>{tile}<use href="#tile" id="copy" x="1"/></defs>'
          f'<use href="#copy" fill="#{red}"/><use href="#tile" y="5" fill="#{blue}"/>',
          picture((1, 0, 3, 2, red), (0, 5, 3, 2, blue)))
    check(f'<g id="copy" transform="translate(1,2)"><rect width="1" height="1" fill="#{blue}"/></g>'
          f'<use xlink:href="#absent" href="#copy" x="7" fill="#{red}"/>',
          picture((1, 2, 1, 1, blue), (8, 2, 1, 1, blue)))
    symbol = '<symbol id="shape" viewBox="1 2 2 2"><rect x="1" y="2" width="2" height="2"/></symbol>'
    use = f'<use href="#shape" x="2" y="1" width="8" height="4" fill="#{red}"/>'
    check(symbol, picture())
    check(symbol + use, picture((4, 1, 4, 4, red)))
    check(use + symbol.replace('<symbol ', '<symbol preserveAspectRatio="none" '),
          picture((2, 1, 8, 4, red)))
    check(symbol.replace('<symbol ', '<symbol preserveAspectRatio="xMaxYMin meet" ') + use,
          picture((6, 1, 4, 4, red)))
    check(symbol.replace('<symbol ', '<symbol preserveAspectRatio="xMinYMid slice" ') + use,
          picture((2, 1, 8, 4, red)))
    check(symbol + use.replace('width="8"', 'width="0"'), picture())
    check(symbol.replace('x="1" y="2" width="2" height="2"', 'width="12" height="10"') + use,
          picture((2, 1, 8, 4, red)))
    check(symbol.replace('<symbol ', '<symbol width="4" height="4" ') +
          f'<use href="#shape" fill="#{blue}" x="50%" y="25%"/>', picture((8, 3, 4, 4, blue)))
    check(f'<symbol id="v" viewBox="0 0 8 8"><use href="#tile" x="50%" y="25%"/></symbol>'
          f'<defs>{tile}</defs><use href="#v" width="8" height="8" fill="#{red}"/>',
          picture((4, 2, 3, 2, red)))
    check(symbol + use.replace('width="8"', 'width="-1"'), 'InvalidDimensions')
    print("local use, forward, chained, paint, transform and symbol geometry exact", flush=True)
    for body in ['<use href="#"/>', '<use href="#missing"/>', '<use id="a" href="#a"/>',
                 '<use id="a" href="#b"/><use id="b" href="#a"/>',
                 '<g id="g"><use href="#g"/></g>', f'<defs>{tile}{tile}</defs><use href="#tile"/>']:
        check(body, 'InvalidData')
    for href in ['icons.svg#star', 'https://example.invalid/star', '../path#star', 'data:image/svg+xml,']:
        check(f'<defs><use xlink:href="{href}"/></defs>', 'SecurityViolation')
    cascade = ''.join(f'<use id="t{i}" href="#t{i+1}"/>' for i in range(36))
    check(f'<defs>{cascade}<g id="t36"/></defs><use href="#t0"/>', 'DepthExceeded')
    cascade = ''.join(f'<g id="t{i}"><use href="#t{i+1}"/><use href="#t{i+1}"/></g>' for i in range(15))
    check(f'<defs>{cascade}<g id="t15"/></defs><use href="#t0"/>', 'LimitExceeded')
    print("12 invalid references, cycles and budget failures retained prior image")


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder:
        exercise(Path(sys.argv[1]).resolve(), Path(folder))
