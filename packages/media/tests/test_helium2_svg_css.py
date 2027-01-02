"""Independent pixel tests for SVG CSS3 selectors, inheritance, stroke caps/joins, and font-family."""
from pathlib import Path
import sys
import tempfile

from test_h264 import decode


def px(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    off = (y * w + x) * 4
    return (buf[off], buf[off + 1], buf[off + 2], buf[off + 3])


def exercise(cli: Path, root: Path) -> None:
    svg_path = root / "case.svg"
    out_path = root / "out.rgba"

    def render(body: str, w: int = 32, h: int = 32) -> bytes:
        svg_path.write_text(f'<svg width="{w}" height="{h}">{body}</svg>', encoding="utf-8")
        res = decode(cli, svg_path, out_path, "svg-render")
        assert res.returncode == 0, (body, res.returncode, res.stderr.decode("utf-8", "replace"))
        data = out_path.read_bytes()
        assert len(data) == w * h * 4, (len(data), w * h * 4)
        return data

    def expect_err(body: str, want: str | tuple[str, ...], label: str) -> None:
        svg_path.write_text(f'<svg width="16" height="16">{body}</svg>', encoding="utf-8")
        out_path.write_bytes(b"keep-me")
        res = decode(cli, svg_path, out_path, "svg-render")
        err = res.stderr.decode("utf-8", "replace")
        wants = (want,) if isinstance(want, str) else want
        assert res.returncode == 1 and any(k in err for k in wants), (label, res.returncode, err)
        assert out_path.read_bytes() == b"keep-me", f"{label}: prior output overwritten"

    RED = (255, 0, 0, 255)
    GREEN = (0, 255, 0, 255)
    BLUE = (0, 0, 255, 255)
    YELLOW = (255, 255, 0, 255)
    CYAN = (0, 255, 255, 255)
    MAGENTA = (255, 0, 255, 255)

    # 1. CSS3 combinators: descendant, child, adjacent, general sibling, no-ws, backtracking, <use>.
    b = render(
        '<style>'
        'g.a > rect { fill: #ff0000; }'
        'g.a > g.b rect { fill: #00ff00; }'
        'circle + path.p1 { fill: #0000ff; }'
        'line ~ rect.sib { fill: #ffff00; }'
        'g>rect.nw+circle~path.nw{fill:#00ffff;}'
        'g.bt > rect + circle ~ path.bt { fill: #ff00ff; }'
        '</style>'
        '<g class="a"><rect x="0" y="0" width="4" height="4"/>'
        '<g class="b"><g class="b"><rect x="4" y="0" width="4" height="4"/></g></g></g>'
        '<g><circle cx="10" cy="2" r="1"/><path class="p1" d="M 8 0 H 12 V 4 H 8 Z"/></g>'
        '<g><line x1="0" y1="0" x2="1" y2="1"/><circle cx="1" cy="1" r="1"/>'
        '<rect class="sib" x="12" y="0" width="4" height="4"/></g>'
        '<g><rect class="nw" x="0" y="0" width="1" height="1"/><circle cx="0" cy="0" r="1"/>'
        '<line x1="0" y1="0" x2="1" y2="0"/><path class="nw" d="M 16 0 H 20 V 4 H 16 Z"/></g>'
        '<g class="bt"><rect x="0" y="0" width="1" height="1"/><circle cx="0" cy="0" r="1"/>'
        '<line x1="0" y1="0" x2="1" y2="0"/><circle cx="0" cy="0" r="1"/>'
        '<path class="bt" d="M 20 0 H 24 V 4 H 20 Z"/></g>'
        '<g class="bt"><line x1="0" y1="0" x2="1" y2="0"/><circle cx="0" cy="0" r="1"/>'
        '<line x1="0" y1="0" x2="1" y2="0"/><circle cx="0" cy="0" r="1"/>'
        '<path class="bt" fill="#123456" d="M 24 0 H 28 V 4 H 24 Z"/></g>'
    )
    assert px(b, 32, 2, 2) == RED
    assert px(b, 32, 6, 2) == GREEN
    assert px(b, 32, 10, 2) == BLUE
    assert px(b, 32, 14, 2) == YELLOW
    assert px(b, 32, 18, 2) == CYAN
    assert px(b, 32, 22, 2) == MAGENTA
    assert px(b, 32, 26, 2) == (0x12, 0x34, 0x56, 255)

    # Child does not match grandchild; sibling does not cross parent; adjacent skips non-adjacent.
    b = render(
        '<style>'
        'g.p > rect { fill: #ff0000; }'
        'circle + rect.na { fill: #ff0000; }'
        'g.s1 rect ~ rect.s2 { fill: #ff0000; }'
        'g.s1 + g.s2 > rect { fill: #00ff00; }'
        '</style>'
        '<g class="p"><g><rect x="0" y="0" width="4" height="4" fill="#0000ff"/></g></g>'
        '<g><circle cx="0" cy="0" r="1"/><line x1="0" y1="0" x2="1" y2="0"/>'
        '<rect class="na" x="4" y="0" width="4" height="4" fill="#0000ff"/></g>'
        '<g class="s1"><rect x="0" y="0" width="1" height="1"/></g>'
        '<g class="s2"><rect class="s2" x="8" y="0" width="4" height="4" fill="#0000ff"/></g>'
    )
    assert px(b, 32, 2, 2) == BLUE
    assert px(b, 32, 6, 2) == BLUE
    assert px(b, 32, 10, 2) == GREEN

    # Combinators across self-closing and paired <use>.
    b = render(
        '<defs><g id="uinner" class="inner"><rect x="0" y="0" width="4" height="4"/></g></defs>'
        '<style>'
        'g.wrap > use > g.inner > rect, g.wrap2 > use > g.inner > rect { fill: #00ff00; }'
        'g.wrap > use + rect.after1 { fill: #0000ff; }'
        'g.wrap2 > use + rect.after2 { fill: #ff00ff; }'
        'rect.after1:first-child { fill: #ff0000; }'
        '</style>'
        '<g class="wrap"><use href="#uinner"/>'
        '<rect class="after1" x="4" y="0" width="4" height="4"/></g>'
        '<g class="wrap2"><use href="#uinner" x="8"></use>'
        '<rect class="after2" x="12" y="0" width="4" height="4"/></g>'
    )
    assert px(b, 32, 2, 2) == GREEN
    assert px(b, 32, 6, 2) == BLUE
    assert px(b, 32, 10, 2) == GREEN
    assert px(b, 32, 14, 2) == MAGENTA
    print("PASS combinators (descendant, child, adjacent, general, backtracking, <use>)", flush=True)

    # 2. All 7 attribute selectors + quoted commas/braces/brackets/> + empty/ws edge rules.
    b = render(
        '<style>'
        'rect { fill: #111111; }'
        '[DATA-FLAG] { fill: #ff0000; }'
        '[data-x="exact"] { fill: #00ff00; }'
        "[data-x='single'] { fill: #0000ff; }"
        '[data-x=bare] { fill: #ffff00; }'
        '[data-x=""] { fill: #00ffff; }'
        '[data-tok~="bar"] { fill: #ff00ff; }'
        '[data-tok~=""] { fill: #ff0000; }'
        '[data-tok~="a b"] { fill: #ff0000; }'
        '[data-lang|="en"] { fill: #12aa34; }'
        '[data-pre^="foo"] { fill: #aa1234; }'
        '[data-pre^=""] { fill: #ff0000; }'
        '[data-suf$="bar"] { fill: #1234aa; }'
        '[data-suf$=""] { fill: #ff0000; }'
        '[data-sub*="oba"] { fill: #55aa77; }'
        '[data-sub*=""] { fill: #ff0000; }'
        '[data-q="a,b"], [data-q2=\'c,d\'] { fill: #22cc44; }'
        '[data-b="a{b}"] { fill: #4422cc; }'
        '[data-k="a]b"] { fill: #cc4422; }'
        '[data-g="a>b"] { fill: #2244cc; }'
        '</style>'
        '<rect x="0" y="0" width="2" height="2" data-flag=""/>'
        '<rect x="2" y="0" width="2" height="2" data-x="exact"/>'
        '<rect x="4" y="0" width="2" height="2" data-x="single"/>'
        '<rect x="6" y="0" width="2" height="2" data-x="bare"/>'
        '<rect x="8" y="0" width="2" height="2" data-x=""/>'
        '<rect x="10" y="0" width="2" height="2" data-tok="foo bar baz"/>'
        '<rect x="12" y="0" width="2" height="2" data-tok="foobar"/>'
        '<rect x="14" y="0" width="2" height="2" data-tok="a b"/>'
        '<rect x="16" y="0" width="2" height="2" data-lang="en"/>'
        '<rect x="18" y="0" width="2" height="2" data-lang="en-US"/>'
        '<rect x="20" y="0" width="2" height="2" data-lang="eng"/>'
        '<rect x="22" y="0" width="2" height="2" data-pre="foobar"/>'
        '<rect x="24" y="0" width="2" height="2" data-pre="xfoo"/>'
        '<rect x="26" y="0" width="2" height="2" data-suf="xyzbar"/>'
        '<rect x="28" y="0" width="2" height="2" data-suf="barx"/>'
        '<rect x="0" y="4" width="2" height="2" data-sub="foobar"/>'
        '<rect x="2" y="4" width="2" height="2" data-sub="fooxar"/>'
        '<rect x="4" y="4" width="2" height="2" data-q="a,b"/>'
        '<rect x="6" y="4" width="2" height="2" data-q2="c,d"/>'
        '<rect x="8" y="4" width="2" height="2" data-b="a{b}"/>'
        '<rect x="10" y="4" width="2" height="2" data-k="a]b"/>'
        '<rect x="12" y="4" width="2" height="2" data-g="a>b"/>'
    )
    DARK = (0x11, 0x11, 0x11, 255)
    assert px(b, 32, 1, 1) == RED
    assert px(b, 32, 3, 1) == GREEN
    assert px(b, 32, 5, 1) == BLUE
    assert px(b, 32, 7, 1) == YELLOW
    assert px(b, 32, 9, 1) == CYAN
    assert px(b, 32, 11, 1) == MAGENTA
    assert px(b, 32, 13, 1) == DARK
    assert px(b, 32, 15, 1) == DARK
    assert px(b, 32, 17, 1) == (0x12, 0xaa, 0x34, 255)
    assert px(b, 32, 19, 1) == (0x12, 0xaa, 0x34, 255)
    assert px(b, 32, 21, 1) == DARK
    assert px(b, 32, 23, 1) == (0xaa, 0x12, 0x34, 255)
    assert px(b, 32, 25, 1) == DARK
    assert px(b, 32, 27, 1) == (0x12, 0x34, 0xaa, 255)
    assert px(b, 32, 29, 1) == DARK
    assert px(b, 32, 1, 5) == (0x55, 0xaa, 0x77, 255)
    assert px(b, 32, 3, 5) == DARK
    assert px(b, 32, 5, 5) == (0x22, 0xcc, 0x44, 255)
    assert px(b, 32, 7, 5) == (0x22, 0xcc, 0x44, 255)
    assert px(b, 32, 9, 5) == (0x44, 0x22, 0xcc, 255)
    assert px(b, 32, 11, 5) == (0xcc, 0x44, 0x22, 255)
    assert px(b, 32, 13, 5) == (0x22, 0x44, 0xcc, 255)
    print("PASS all 7 attribute selectors + quoting + CSS3 empty/ws rules", flush=True)

    # 3. Structural pseudo-classes :first-child / :last-child (incl. ancestors, only-child, <defs>/<style>, <use>).
    b = render(
        '<defs><rect id="other" width="1" height="1"/>'
        '<g id="pair"><rect x="16" y="0" width="2" height="2"/><rect x="18" y="0" width="2" height="2"/></g>'
        '<rect id="after" width="1" height="1"/></defs>'
        '<style>'
        'rect { fill: #222222; }'
        'g.t > rect:first-child { fill: #ff0000; }'
        'g.t > rect:last-child { fill: #0000ff; }'
        'g.only > rect:first-child:last-child { fill: #00ff00; }'
        'g.anc:first-child > rect { fill: #ffff00; }'
        'g.anc:last-child > rect { fill: #00ffff; }'
        'g.anc:first-child + g.anc:last-child > rect { fill: #ff00ff; }'
        'g#pair:first-child:last-child > rect:first-child { fill: #aa5500; }'
        'g#pair:first-child:last-child > rect:last-child { fill: #0055aa; }'
        '</style>'
        '<g class="t"><rect x="0" y="0" width="2" height="2"/>'
        '<rect x="2" y="0" width="2" height="2"/>'
        '<rect x="4" y="0" width="2" height="2"/></g>'
        '<g class="only"><rect x="6" y="0" width="2" height="2"/></g>'
        '<g><g class="anc"><rect x="8" y="0" width="2" height="2"/></g>'
        '<g class="anc"><rect x="10" y="0" width="2" height="2"/></g></g>'
        '<use href="#pair"/>'
    )
    assert px(b, 32, 1, 1) == RED
    assert px(b, 32, 3, 1) == (0x22, 0x22, 0x22, 255)
    assert px(b, 32, 5, 1) == BLUE
    assert px(b, 32, 7, 1) == GREEN
    assert px(b, 32, 9, 1) == YELLOW
    assert px(b, 32, 11, 1) == MAGENTA
    assert px(b, 32, 17, 1) == (0xaa, 0x55, 0x00, 255)
    assert px(b, 32, 19, 1) == (0x00, 0x55, 0xaa, 255)

    # <defs> and <style> count as real DOM element siblings.
    b = render(
        '<defs/>'
        '<rect x="0" y="0" width="4" height="4" fill="#111111"/>'
        '<style>'
        'rect:first-child { fill: #ff0000; }'
        'rect:last-child { fill: #00ff00; }'
        '</style>'
    )
    assert px(b, 32, 2, 2) == (0x11, 0x11, 0x11, 255)
    b = render(
        '<style>'
        'rect:first-child { fill: #ff0000; }'
        'rect:last-child { fill: #00ff00; }'
        '</style>'
        '<rect x="0" y="0" width="4" height="4" fill="#111111"/>'
    )
    assert px(b, 32, 2, 2) == GREEN
    print("PASS :first-child / :last-child (incl. ancestors, only-child, defs/style, <use>)", flush=True)

    # 4. Compound order, exact specificity, source tie-break, 4-pass !important cascade.
    b = render(
        '<style>'
        '.c0.c1.c2.c3.c4.c5.c6.c7.c8.c9.c10 { fill: #ff0000; }'
        '#winner { fill: #00ff00; }'
        'rect.a[data-x="1"] { fill: #ff0000; }'
        'rect[data-x="1"]:first-child.a { fill: #0000ff; }'
        '*.star { fill: #ffff00; }'
        '.star { fill: #00ffff; }'
        'rect { fill: #ff0000; }'
        '*:last-child { fill: #ff00ff; }'
        'rect[data-imp]:last-child { fill: #123456 !important; }'
        '</style>'
        '<rect id="winner" class="c0 c1 c2 c3 c4 c5 c6 c7 c8 c9 c10" x="0" y="0" width="4" height="4"/>'
        '<g><rect class="a" data-x="1" x="4" y="0" width="4" height="4"/></g>'
        '<g><rect class="star" x="8" y="0" width="4" height="4"/><line x1="0" y1="0" x2="1" y2="0"/></g>'
        '<g><rect x="12" y="0" width="4" height="4"/></g>'
        '<g><rect data-imp="1" x="16" y="0" width="4" height="4" style="fill: #ff0000"/></g>'
        '<g><rect data-imp="1" x="20" y="0" width="4" height="4" style="fill: #abcdef !important"/></g>'
    )
    assert px(b, 32, 2, 2) == GREEN
    assert px(b, 32, 6, 2) == BLUE
    assert px(b, 32, 10, 2) == CYAN
    assert px(b, 32, 14, 2) == MAGENTA
    assert px(b, 32, 18, 2) == (0x12, 0x34, 0x56, 255)
    assert px(b, 32, 22, 2) == (0xab, 0xcd, 0xef, 255)
    print("PASS compound order, specificity, source order, !important 4-pass", flush=True)

    # 5. visibility inherit + child override (hidden and collapse).
    b = render(
        '<style>.hid { visibility: hidden; } .vis { visibility: visible; }</style>'
        '<g visibility="hidden">'
        '<rect x="0" y="0" width="4" height="4" fill="#ff0000"/>'
        '<rect x="4" y="0" width="4" height="4" fill="#00ff00" visibility="visible"/>'
        '</g>'
        '<g visibility="collapse">'
        '<rect x="8" y="0" width="4" height="4" fill="#ff0000"/>'
        '<rect x="12" y="0" width="4" height="4" fill="#0000ff" class="vis"/>'
        '</g>'
        '<g class="hid"><text x="2" y="28" font-size="14" visibility="visible" fill="#ffff00">H</text></g>'
    )
    assert px(b, 32, 2, 2) == (0, 0, 0, 0)
    assert px(b, 32, 6, 2) == GREEN
    assert px(b, 32, 10, 2) == (0, 0, 0, 0)
    assert px(b, 32, 14, 2) == BLUE
    assert px(b, 32, 2, 20) == YELLOW
    print("PASS visibility inherit & override", flush=True)

    # 6. stroke-linecap (butt, round, square) on horizontal line (10,16)->(20,16), width=10.
    b_butt = render('<line x1="10" y1="16" x2="20" y2="16" stroke="#ff0000" stroke-width="10" stroke-linecap="butt"/>')
    b_rnd = render('<line x1="10" y1="16" x2="20" y2="16" stroke="#ff0000" stroke-width="10" stroke-linecap="round"/>')
    b_sq = render('<line x1="10" y1="16" x2="20" y2="16" stroke="#ff0000" stroke-width="10" stroke-linecap="square"/>')
    assert px(b_butt, 32, 8, 16) == (0, 0, 0, 0) and px(b_butt, 32, 11, 16) == RED and px(b_butt, 32, 21, 16) == (0, 0, 0, 0)
    assert px(b_sq, 32, 6, 16) == RED and px(b_sq, 32, 6, 12) == RED and px(b_sq, 32, 4, 16) == (0, 0, 0, 0)
    assert px(b_rnd, 32, 6, 16) == RED and px(b_rnd, 32, 6, 12) == (0, 0, 0, 0) and px(b_rnd, 32, 4, 16) == (0, 0, 0, 0)
    print("PASS stroke-linecap (butt, round, square)", flush=True)

    # 7. stroke-linejoin (miter, round, bevel + miter-limit fallback to bevel) on corner (10,20)->(20,20)->(20,10).
    path_d = "M 10 20 L 20 20 L 20 10"
    b_miter = render(f'<path d="{path_d}" fill="none" stroke="#00ff00" stroke-width="10" stroke-linejoin="miter"/>')
    b_bevel = render(f'<path d="{path_d}" fill="none" stroke="#00ff00" stroke-width="10" stroke-linejoin="bevel"/>')
    b_jround = render(f'<path d="{path_d}" fill="none" stroke="#00ff00" stroke-width="10" stroke-linejoin="round"/>')
    assert px(b_miter, 32, 24, 24) == GREEN
    assert px(b_bevel, 32, 24, 24) == (0, 0, 0, 0) and px(b_bevel, 32, 23, 23) == (0, 0, 0, 0) and px(b_bevel, 32, 22, 22) == GREEN
    assert px(b_jround, 32, 23, 23) == GREEN and px(b_jround, 32, 24, 24) == (0, 0, 0, 0)
    # Sharp spike: angle ~11.3 deg, miter ratio ~10.1 > 4.0 -> falls back to bevel identically.
    spike = "M 4 10 L 34 10 L 4 16"
    b_sm = render(f'<path d="{spike}" fill="none" stroke="#ff0000" stroke-width="6" stroke-linejoin="miter"/>', w=64, h=32)
    b_sb = render(f'<path d="{spike}" fill="none" stroke="#ff0000" stroke-width="6" stroke-linejoin="bevel"/>', w=64, h=32)
    assert b_sm == b_sb, "sharp miter did not fall back to bevel"
    assert px(b_sm, 64, 42, 10)[3] == 0
    # Multi-subpath closed + open path.
    b_multi = render(
        '<path d="M 4 4 H 14 V 14 Z M 18 20 H 26" fill="none" stroke="#0000ff" '
        'stroke-width="4" stroke-linecap="square" stroke-linejoin="miter"/>'
    )
    assert px(b_multi, 32, 16, 20) == BLUE  # square cap extends left from x=18 to x=16
    assert px(b_multi, 32, 15, 3) == BLUE   # miter corner at (14,4) extends to (16,2)
    print("PASS stroke-linejoin (miter, round, bevel, miter-limit fallback, multi-subpath)", flush=True)

    # 8. font-family inheritance & distinct render + sans-serif glyph_5x7 verbatim.
    b_sans = render('<text x="2" y="16" font-size="14" font-family="sans-serif" fill="#ffffff">HI</text>')
    b_serif = render('<g font-family="\'Unknown\', serif"><text x="2" y="16" font-size="14" fill="#ffffff">HI</text></g>')
    b_mono = render('<g font-family="Unknown, monospace"><text x="2" y="16" font-size="14" fill="#ffffff">HI</text></g>')
    assert b_sans != b_serif and b_sans != b_mono and b_serif != b_mono
    # Single glyph distinctness too.
    bs1 = render('<text x="2" y="16" font-size="14" fill="#ffffff">H</text>')
    bf1 = render('<text x="2" y="16" font-size="14" font-family="serif" fill="#ffffff">H</text>')
    bm1 = render('<text x="2" y="16" font-size="14" font-family="monospace" fill="#ffffff">H</text>')
    assert bs1 != bf1 and bs1 != bm1 and bf1 != bm1
    # Verify sans-serif matches glyph_5x7 'H' (left bar at x=2..3, gap at x=4..5, crossbar at y=8..9).
    assert px(bs1, 32, 2, 2) == (255, 255, 255, 255)
    assert px(bs1, 32, 4, 2) == (0, 0, 0, 0)
    assert px(bs1, 32, 6, 8) == (255, 255, 255, 255)
    print("PASS font-family inheritance & distinct render (sans-serif, serif, monospace)", flush=True)

    # 9. Relative font-size (em / %) resolved against parent.font_size.
    b_em = render('<g font-size="14"><text x="2" y="26" font-size="1.5em" fill="#ff0000">H</text></g>')
    b_21 = render('<text x="2" y="26" font-size="21" fill="#ff0000">H</text>')
    assert b_em == b_21
    b_pct = render('<g font-size="20"><text x="2" y="20" font-size="70%" fill="#00ff00">H</text></g>')
    b_14 = render('<text x="2" y="20" font-size="14" fill="#00ff00">H</text>')
    assert b_pct == b_14
    # Same-element font-size="28" must NOT change the base for style="font-size: 50%".
    b_par = render('<g font-size="14"><text x="2" y="16" font-size="28" style="font-size: 50%" fill="#0000ff">H</text></g>')
    b_7 = render('<text x="2" y="16" font-size="7" fill="#0000ff">H</text>')
    assert b_par == b_7
    print("PASS relative font-size (em, %, parent base)", flush=True)

    # 10. inherit keyword on all properties (incl. opacity NOT squared & currentColor & gradient).
    b = render(
        '<defs><linearGradient id="lg" x1="0%" y1="0%" x2="100%" y2="0%">'
        '<stop offset="0%" stop-color="#ff0000"/><stop offset="100%" stop-color="#0000ff"/></linearGradient></defs>'
        '<g fill="#00ff00"><rect x="0" y="0" width="4" height="4" fill="#ff0000" style="fill: inherit"/></g>'
        '<g fill="#00ff00"><rect x="4" y="0" width="4" height="4" fill="INHERIT" style="fill: #ff0000"/></g>'
        '<g fill="#00ff00"><rect x="8" y="0" width="4" height="4" style="fill: #ff0000; fill: INHERIT"/></g>'
        '<g color="#00ff00"><rect x="12" y="0" width="4" height="4" color="#ff0000" style="color: inherit; fill: currentColor"/></g>'
        '<g opacity="0.5"><rect x="16" y="0" width="4" height="4" opacity="0.2" style="opacity: inherit" fill="#ff0000"/></g>'
        '<g fill="url(#lg)"><rect x="20" y="0" width="12" height="4" fill="#00ff00" style="fill: inherit"/></g>'
        '<g fill-opacity="0.5"><rect x="0" y="8" width="4" height="4" fill="#ff0000" fill-opacity="0.2" style="fill-opacity: inherit"/></g>'
        '<g stroke="#00ff00" stroke-width="6" stroke-linecap="square" stroke-linejoin="bevel" stroke-opacity="0.5">'
        '<path d="M 10 20 L 20 20 L 20 12" fill="none" stroke="#ff0000" stroke-width="1" stroke-linecap="butt" stroke-linejoin="miter" stroke-opacity="0.1" '
        'style="stroke: inherit; stroke-width: inherit; stroke-linecap: inherit; stroke-linejoin: inherit; stroke-opacity: inherit"/></g>'
    )
    assert px(b, 32, 2, 2) == GREEN
    assert px(b, 32, 6, 2) == RED
    assert px(b, 32, 10, 2) == GREEN
    assert px(b, 32, 14, 2) == GREEN
    # opacity: inherit must be 0.5 (~128), NOT 0.25 (64) or 0.1 (26).
    op = px(b, 32, 18, 2)
    assert op[0] == 255 and 126 <= op[3] <= 129, op
    assert px(b, 32, 21, 2)[0] > 200 and px(b, 32, 30, 2)[2] > 200
    fop = px(b, 32, 2, 10)
    assert fop[0] == 255 and 126 <= fop[3] <= 129, fop
    # Inherited stroke (green, width=6, square cap at x=7..9, bevel at (22,22) empty, opacity 0.5).
    sp = px(b, 32, 8, 20)
    assert sp[1] == 255 and 126 <= sp[3] <= 129, sp
    assert px(b, 32, 22, 22) == (0, 0, 0, 0)

    # fill-rule, font-family, font-size, text-anchor, visibility inherit.
    b_fr = render(
        '<g fill-rule="evenodd">'
        '<path d="M 0 0 H 16 V 16 H 0 Z M 4 4 H 12 V 12 H 4 Z" fill="#00ff00" fill-rule="nonzero" style="fill-rule: inherit"/>'
        '</g>'
    )
    assert px(b_fr, 32, 1, 1) == GREEN and px(b_fr, 32, 8, 8) == (0, 0, 0, 0)
    b_ti_want = render('<text x="20" y="20" font-family="serif" font-size="14" text-anchor="end" fill="#ffffff">HI</text>')
    b_ti_got = render(
        '<g font-family="serif" font-size="14" text-anchor="end">'
        '<text x="20" y="20" font-family="sans-serif" font-size="7" text-anchor="start" '
        'style="font-family: inherit; font-size: inherit; text-anchor: inherit" fill="#ffffff">HI</text></g>'
    )
    # Verify b_ti_want is non-empty before comparing.
    assert any(b_ti_want)
    assert b_ti_got == b_ti_want
    b_vi = render('<g visibility="hidden"><rect x="0" y="0" width="8" height="8" visibility="visible" style="visibility: inherit" fill="#ff0000"/></g>')
    assert px(b_vi, 32, 4, 4) == (0, 0, 0, 0)
    print("PASS inherit keyword on all 14 properties + currentColor + opacity not squared", flush=True)

    # 11. Negative security & bounds controls.
    expect_err('<style>rect { fill: url(http://evil/x); }</style><rect width="8" height="8"/>', "SecurityViolation", "url(http)")
    expect_err('<style>rect { fill: javascript:alert(1); }</style><rect width="8" height="8"/>', "SecurityViolation", "javascript:")
    expect_err('<style>[data-x="http://evil"] { fill: #00ff00; }</style><rect width="8" height="8"/>', "SecurityViolation", "attr url")
    expect_err('<style>rect[data-x="1" { fill: #00ff00; }</style><rect width="8" height="8"/>', "InvalidData", "unclosed [")
    expect_err('<style>rect[data-x="1] { fill: #00ff00; }</style><rect width="8" height="8"/>', "InvalidData", "unclosed quote")
    for label, sel in [
        ("leading >", "> rect"),
        ("trailing >", "rect >"),
        ("double > >", "rect > > circle"),
        ("bad op !=", "rect[data-x!=1]"),
        ("unknown pseudo", "rect:hover"),
        ("double colon", "rect::before"),
        ("empty class", "rect."),
        ("empty id", "rect#"),
        ("trailing star", "rect*"),
        ("trailing comma", "rect,"),
    ]:
        expect_err(f'<style>{sel} {{ fill: #00ff00; }}</style><rect width="8" height="8"/>', "InvalidData", label)
    huge_chain = " > ".join(["g"] * 70)
    expect_err(f'<style>{huge_chain} {{ fill: #00ff00; }}</style><rect width="8" height="8"/>', "LimitExceeded", "huge combinator chain")
    # Backtracking combinator bomb completes fast without hanging or trapping.
    bt_sel = "g.absent ~ " + " ~ ".join(["g"] * 22) + " ~ rect.target"
    bt_dom = "".join('<g/>' for _ in range(30)) + '<rect class="target" x="0" y="0" width="4" height="4" fill="#00ff00"/>'
    b_bt = render(f'<style>{bt_sel} {{ fill: #ff0000; }}</style>{bt_dom}')
    assert px(b_bt, 32, 2, 2) == GREEN
    print("PASS negative security, malformed selector, and combinator bounds controls", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(Path(sys.argv[1]).resolve(), Path(folder))
