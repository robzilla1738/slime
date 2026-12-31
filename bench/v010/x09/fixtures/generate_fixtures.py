#!/usr/bin/env python3
"""Generate and verify pinned open fixtures for X09 (on-device inference and science).

Produces deterministic, self-contained, offline fixtures:
- image_batch32_rgb_32x32.bin: 32 synthetic RGB 32x32 images across 4 geometric classes
  (0: horizontal stripes, 1: vertical stripes, 2: radial ring, 3: checkerboard).
- cnn_weights_f32.bin: 1,460 float32 weights for Conv2d(3->8,3x3)->ReLU->MaxPool(2)->
  Conv2d(8->16,3x3)->ReLU->GlobalAvgPool->Linear(16->4)->Softmax (transparent filters).
- manifest.json: sizes, shapes, preprocessing constants, stencil parameters, and SHA-256 pins.
"""

from __future__ import annotations

import hashlib
import json
import math
import struct
import sys
from pathlib import Path

BATCH = 32
IMG_H = 32
IMG_W = 32
IMG_C = 3
NUM_CLASSES = 4
C1_OUT = 8
C2_OUT = 16
K = 3

NORM_MEAN = [0.485, 0.456, 0.406]
NORM_STD = [0.229, 0.224, 0.225]

STENCIL_H = 256
STENCIL_W = 256
STENCIL_R = 0.08
STENCIL_STEPS = 16
STRIDE_PAD_COLS = 32
STRIDE_COL_STEP = 2


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def build_images() -> tuple[bytes, list[int]]:
    buf = bytearray(BATCH * IMG_H * IMG_W * IMG_C)
    labels: list[int] = []
    pos = 0
    for b in range(BATCH):
        cls = b % NUM_CLASSES
        labels.append(cls)
        phase = (b // NUM_CLASSES) * 0.45
        gain = 0.85 + 0.03 * (b // NUM_CLASSES)
        bias = 18.0 + 3.0 * ((b * 7) % 5)
        for y in range(IMG_H):
            for x in range(IMG_W):
                if cls == 0:
                    # Horizontal stripes: strong dy, near-zero dx
                    v = 0.5 + 0.45 * math.sin(2.0 * math.pi * (y / 8.0) + phase)
                    r, g, bl = v, 0.6 * v + 0.1, 0.25 + 0.2 * v
                elif cls == 1:
                    # Vertical stripes: strong dx, near-zero dy
                    v = 0.5 + 0.45 * math.sin(2.0 * math.pi * (x / 8.0) + phase)
                    r, g, bl = 0.2 + 0.2 * v, v, 0.65 * v + 0.1
                elif cls == 2:
                    # Radial ring: centered bright annulus
                    dx = (x - 15.5) / 10.0
                    dy = (y - 15.5) / 10.0
                    rad = math.sqrt(dx * dx + dy * dy)
                    ring = math.exp(-((rad - 0.85 - 0.05 * math.sin(phase)) ** 2) / 0.12)
                    r, g, bl = 0.25 + 0.7 * ring, 0.2 + 0.35 * ring, 0.85 * ring + 0.1
                else:
                    # Checkerboard: sharp corner transitions on 4x4 tiles
                    cx = ((x + int(b // NUM_CLASSES)) // 4) & 1
                    cy = ((y + int((b // NUM_CLASSES) // 2)) // 4) & 1
                    v = 0.92 if (cx ^ cy) else 0.12
                    r, g, bl = v, 0.9 * v, 0.8 * v
                # Deterministic micro-perturbation (no RNG dependency)
                dither = (((b * 31 + y * 17 + x * 13) % 11) - 5) * 1.4
                for ch_val in (r, g, bl):
                    px = int(round(max(0.0, min(255.0, ch_val * 210.0 * gain + bias + dither))))
                    buf[pos] = px
                    pos += 1
    assert pos == len(buf)
    return bytes(buf), labels


def build_cnn_weights() -> bytes:
    # Conv1: [8, 3, 3, 3] transparent spatial feature detectors
    c1_w = [0.0] * (C1_OUT * IMG_C * K * K)
    c1_b = [0.0] * C1_OUT

    def set_k1(co: int, ci: int, mat: list[list[float]], scale: float = 1.0) -> None:
        base = ((co * IMG_C) + ci) * 9
        for ky in range(3):
            for kx in range(3):
                c1_w[base + ky * 3 + kx] = mat[ky][kx] * scale

    horiz_pos = [[1.0, 2.0, 1.0], [0.0, 0.0, 0.0], [-1.0, -2.0, -1.0]]
    horiz_neg = [[-1.0, -2.0, -1.0], [0.0, 0.0, 0.0], [1.0, 2.0, 1.0]]
    vert_pos = [[1.0, 0.0, -1.0], [2.0, 0.0, -2.0], [1.0, 0.0, -1.0]]
    vert_neg = [[-1.0, 0.0, 1.0], [-2.0, 0.0, 2.0], [-1.0, 0.0, 1.0]]
    laplace = [[0.0, -1.0, 0.0], [-1.0, 4.0, -1.0], [0.0, -1.0, 0.0]]
    corner = [[1.0, 0.0, -1.0], [0.0, 0.0, 0.0], [-1.0, 0.0, 1.0]]
    box = [[1.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]]

    # Filters 0/1: horizontal edge detectors (R-weighted)
    set_k1(0, 0, horiz_pos, 0.25)
    set_k1(1, 0, horiz_neg, 0.25)
    # Filters 2/3: vertical edge detectors (G-weighted)
    set_k1(2, 1, vert_pos, 0.25)
    set_k1(3, 1, vert_neg, 0.25)
    # Filters 4/5: radial / high-frequency Laplacian (B-weighted) and low-pass
    set_k1(4, 2, laplace, 0.30)
    set_k1(5, 2, box, 0.11)
    # Filters 6/7: checkerboard diagonal cross-derivatives across R+G
    set_k1(6, 0, corner, 0.35)
    set_k1(6, 1, corner, 0.35)
    set_k1(7, 0, corner, -0.35)
    set_k1(7, 1, corner, -0.35)

    c1_b[5] = 0.05

    # Conv2: [16, 8, 3, 3] combining spatial motifs per class (4 output channels per class)
    c2_w = [0.0] * (C2_OUT * C1_OUT * K * K)
    c2_b = [0.0] * C2_OUT
    for co in range(C2_OUT):
        grp = co // 4
        sub = co % 4
        for ci in range(C1_OUT):
            base = ((co * C1_OUT) + ci) * 9
            if grp == 0 and ci in (0, 1):
                w = 0.20 if (sub % 2 == 0) else 0.14
            elif grp == 1 and ci in (2, 3):
                w = 0.20 if (sub % 2 == 0) else 0.14
            elif grp == 2 and ci in (4, 5):
                w = 0.26 if ci == 5 else 0.22
            elif grp == 3 and ci in (6, 7):
                w = 0.28 if (sub % 2 == 0) else 0.22
            else:
                w = -0.04 if ((co + ci) % 3 == 0) else 0.01
            for ky in range(3):
                for kx in range(3):
                    # Mild spatial asymmetry for realistic conv2d mixing
                    taper = 1.0 if (ky == 1 and kx == 1) else (0.7 if (ky == 1 or kx == 1) else 0.45)
                    c2_w[base + ky * 3 + kx] = w * taper
        c2_b[co] = 0.02 * (sub - 1.5)

    # Linear: [4, 16] class readout over pooled channels
    fc_w = [0.0] * (NUM_CLASSES * C2_OUT)
    fc_b = [0.0, 0.0, 0.0, 0.0]
    for cls in range(NUM_CLASSES):
        for i in range(C2_OUT):
            grp = i // 4
            if grp == cls:
                fc_w[cls * C2_OUT + i] = 1.45 if cls == 3 else 1.0
            elif grp == 3 and cls in (0, 1):
                fc_w[cls * C2_OUT + i] = -0.85
            elif grp == 3 and cls == 2:
                fc_w[cls * C2_OUT + i] = -0.55
            else:
                fc_w[cls * C2_OUT + i] = -0.35

    all_f32 = c1_w + c1_b + c2_w + c2_b + fc_w + fc_b
    assert len(all_f32) == 1460
    return struct.pack("<" + "f" * len(all_f32), *all_f32)


def main() -> int:
    out_dir = Path(__file__).resolve().parent
    verify_only = "--verify" in sys.argv[1:]

    images, labels = build_images()
    weights = build_cnn_weights()

    img_path = out_dir / "image_batch32_rgb_32x32.bin"
    wt_path = out_dir / "cnn_weights_f32.bin"
    man_path = out_dir / "manifest.json"

    manifest = {
        "schema": "slime.x09.fixture.v1",
        "license": "CC0-1.0 (synthetic open deterministic fixture)",
        "image_inference": {
            "file": img_path.name,
            "sha256": sha256_bytes(images),
            "bytes": len(images),
            "layout": "NHWC_U8",
            "batch": BATCH,
            "height": IMG_H,
            "width": IMG_W,
            "channels": IMG_C,
            "labels": labels,
            "classes": ["horizontal_stripes", "vertical_stripes", "radial_ring", "checkerboard"],
            "norm_mean": NORM_MEAN,
            "norm_std": NORM_STD,
            "weights_file": wt_path.name,
            "weights_sha256": sha256_bytes(weights),
            "weights_bytes": len(weights),
            "weights_count_f32": len(weights) // 4,
            "topology": "Conv2d(3->8,3x3,p=1)->ReLU->MaxPool(2)->Conv2d(8->16,3x3,p=1)->ReLU->GlobalAvgPool->Linear(16->4)->Softmax",
        },
        "scientific_stencil": {
            "kind": "2d_9pt_isotropic_heat_dirichlet",
            "height": STENCIL_H,
            "width": STENCIL_W,
            "r": STENCIL_R,
            "steps": STENCIL_STEPS,
            "stride_pad_cols": STRIDE_PAD_COLS,
            "stride_col_step": STRIDE_COL_STEP,
            "sentinel_pad_value": -777.0,
            "analytical_formula": "u[b,y,x] = amp_b * lambda_{m,n}^steps * sin(m*pi*(y+1)/(H+1)) * sin(n*pi*(x+1)/(W+1))",
        },
    }

    if verify_only:
        assert img_path.read_bytes() == images, "image fixture mismatch"
        assert wt_path.read_bytes() == weights, "weights fixture mismatch"
        disk_man = json.loads(man_path.read_text(encoding="utf-8"))
        assert disk_man == manifest, "manifest mismatch"
        print("fixtures OK:", manifest["image_inference"]["sha256"][:16], manifest["image_inference"]["weights_sha256"][:16])
        return 0

    img_path.write_bytes(images)
    wt_path.write_bytes(weights)
    man_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print("wrote fixtures:", len(images), len(weights))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
