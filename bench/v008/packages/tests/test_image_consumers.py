"""Dependency-only image processing clients checked against small independent oracles."""
import json
import os
from pathlib import Path
import random
import statistics
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()


def oracle(name, pixels, width):
    height = len(pixels) // width
    points = [(i % width, i // width) for i in range(len(pixels))]
    def pixel(x, y):
        return pixels[min(height - 1, max(y, 0)) * width + min(width - 1, max(x, 0))]

    if name == 'ordered_dither':
        ranks = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]]
        return [255 if pixel(x,y) >= 16*ranks[y%4][x%4]+8 else 0 for x,y in points]
    if name == 'histogram_equalize':
        low = pixels.count(min(pixels))
        span = len(pixels) - low
        return [((sum(b <= a for b in pixels)-low)*255+span//2)//span for a in pixels] if span else pixels
    if name == 'summed_area':
        return [sum(pixel(i,j) for i in range(x+1) for j in range(y+1)) for x,y in points]
    if name == 'distance_grid':
        seeds = [(x,y) for x,y in points if not pixel(x,y)]
        return [min(abs(i-x)+abs(j-y) for i,j in seeds) for x,y in points]
    if name == 'bilinear_resize':
        # Align first and last samples, round after both axes.
        def sample(x,y):
            i, a = divmod(x*(width-1), 3)
            j, b = divmod(y*(height-1), 2)
            return (sum(pixel(i+u,j+v)*wx*wy for u,wx in enumerate([3-a,a])
                        for v,wy in enumerate([2-b,b]))+3)//6
        return [sample(x,y) for y in range(3) for x in range(4)]
    if name in ['component_map','flood_fill']:
        labels = [0]*len(points)
        number = 0
        for start, value in enumerate(pixels):
            if labels[start] or (not value and name == 'component_map'):
                continue
            number += 1
            todo = [start]
            while todo:
                i = todo.pop()
                if labels[i]:
                    continue
                labels[i] = number
                x,y = points[i]
                for j,(u,v) in enumerate(points):
                    if abs(u-x)+abs(v-y)==1 and (pixels[j] if name=='component_map' else pixels[j]==value):
                        todo.append(j)
            if name == 'flood_fill':
                return [42 if labels[i] else a for i,a in enumerate(pixels)]
        return labels
    result = []
    for x,y in points:
        window = [pixel(i,j) for j in range(y-1,y+2) for i in range(x-1,x+2)]
        if name == 'median_filter':
            result.append(statistics.median(window))
        elif name == 'gray_morphology':
            result.append(max(window)-min(window))
        elif name == 'sobel_edges':
            axes = [[-1,0,1,-2,0,2,-1,0,1],[-1,-2,-1,0,0,0,1,2,1]]
            result.append(min(255, sum(abs(sum(a*b for a,b in zip(window,k))) for k in axes)))
        else:
            raise ValueError(name)
    return result


CLIENTS = {
    "gray_morphology": ("gradient", "u8", "src, w, 1usize, mut out"),
    "sobel_edges": ("edges", "u8", "src, w, mut out"),
    "median_filter": ("median3", "u8", "src, w, mut out"),
    "ordered_dither": ("bayer4", "u8", "src, w, mut out"),
    "histogram_equalize": ("equalize", "u8", "src, mut out"),
    "summed_area": ("integrate", "u64", "src, w, mut out"),
    "distance_grid": ("manhattan", "usize", "src, w, mut out"),
    "component_map": ("components", "usize", "src, w, mut out, mut queue"),
    "flood_fill": ("fill", "u8", "mut out, w, 0usize, 42u8, mut queue"),
    "bilinear_resize": ("resize", "u8", "src, w, mut out, 4usize"),
}


def vectors(name):
    method, ty, args = CLIENTS[name]
    lines = [f"use {name}.{{{method}}}"]
    rng = random.Random(1423)
    for w,h in [(1,1),(1,5),(6,1),(2,2),(3,5),(9,7),(16,11)]:
        src = [rng.choice([0,0,0,255,17,rng.randrange(256)]) for _ in range(w*h)]
        src[0] = 0
        expected = oracle(name, src, w)
        data = ', '.join(f'{a}u8' for a in src)
        lines.append(f'test "compare {w} by {h}" {{')
        if 'w,' in args:
            lines.append(f'let w = {w}usize')
        if 'queue' in args:
            lines.append(f'let mut queue = [0usize; {w*h}]')
        if name == 'flood_fill':
            lines.append(f'let mut out = [{data}]')
        else:
            lines.append(f'let src = [{data}]')
            lines.append(f'let mut out = [0{ty}; {len(expected)}]')
        lines.append(f'let _ = {method}({args})?')
        lines.append('let expected = [' + ', '.join(f'{a}{ty}' for a in expected) + ']')
        lines.append('for i in 0usize..out.len() { assert out[i] == expected[i] }')
        lines.append('}')
    return '\n'.join(lines)


class ImageClients(unittest.TestCase):
    def test_images(self):
        for name in ['packbits', *CLIENTS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                client = Path(work)
                (client / "src").mkdir()
                package = ROOT / "packages" / name
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                (client / "slime.toml").write_text(
                    '[package]\nname = "consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                cases = [(example, 1)]
                if name in CLIENTS:
                    cases.append((vectors(name), 7))
                for source, n in cases:
                    (client / "src/main.slime").write_text(source)
                    p = subprocess.run([SLIME, 'test', '.', '--offline','--no-record','--json'],
                                       cwd=client, capture_output=True, text=True,timeout=45)
                    self.assertEqual(p.returncode,0,p.stderr+p.stdout)
                    report = json.loads(p.stdout)
                    self.assertEqual((report["executed"],report["passed"]),(n,n))


if __name__ == "__main__":
    unittest.main()
