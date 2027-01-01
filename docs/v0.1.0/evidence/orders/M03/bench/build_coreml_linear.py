#!/usr/bin/env python3
"""Pure-Python CoreML `.mlmodel` protobuf emitter (zero external deps).

Emits valid specVersion 4 `NeuralNetwork` models containing:
  InnerProduct (input="x", output="lin") -> ReLU (input="lin", output="y")

1. `linear_relu_2x2.mlmodel`: W=[[1,2],[-3,4]], b=[0.5,-3.0] matching Slime's
   `packages/model_import` `imported_linear_relu_forward` parity test
   (x=[2,1] -> y=[4.5, 0.0]).
2. `linear_relu_256x256.mlmodel`: deterministic 256->256 layer matching
   `coreml_ane_probe.m`'s `fill_large_model()`.
"""

from __future__ import annotations

import math
import os
import struct
import sys


def _varint(val: int) -> bytes:
    if val < 0:
        val &= (1 << 64) - 1
    out = bytearray()
    while True:
        b = val & 0x7F
        val >>= 7
        if val:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def _tag(field_num: int, wire_type: int) -> bytes:
    return _varint((field_num << 3) | wire_type)


def _ld(field_num: int, payload: bytes) -> bytes:
    return _tag(field_num, 2) + _varint(len(payload)) + payload


def _f_varint(field_num: int, val: int) -> bytes:
    return _tag(field_num, 0) + _varint(val)


def _f_str(field_num: int, text: str) -> bytes:
    return _ld(field_num, text.encode("utf-8"))


def _weight_params(vals: list[float]) -> bytes:
    # WeightParams.floatValue = 1 (repeated float, packed wire type 2)
    packed = struct.pack(f"<{len(vals)}f", *vals)
    return _ld(1, packed)


def _feature_desc(name: str, shape: list[int]) -> bytes:
    # ArrayFeatureType: shape = 1 (repeated int64), dataType = 2 (FLOAT32 = 65568)
    arr = b"".join(_f_varint(1, d) for d in shape) + _f_varint(2, 65568)
    # FeatureType: multiArrayType = 5
    ftype = _ld(5, arr)
    # FeatureDescription: name = 1, type = 3
    return _f_str(1, name) + _ld(3, ftype)


def build_linear_relu_mlmodel(
    in_dim: int,
    out_dim: int,
    weights: list[float],
    bias: list[float],
) -> bytes:
    if isinstance(in_dim, bool) or not isinstance(in_dim, int) or in_dim <= 0:
        raise ValueError(f"in_dim must be a positive int, got {in_dim!r}")
    if isinstance(out_dim, bool) or not isinstance(out_dim, int) or out_dim <= 0:
        raise ValueError(f"out_dim must be a positive int, got {out_dim!r}")
    if len(weights) != out_dim * in_dim:
        raise ValueError(
            f"weights length {len(weights)} does not match out_dim * in_dim ({out_dim * in_dim})"
        )
    if len(bias) != out_dim:
        raise ValueError(f"bias length {len(bias)} does not match out_dim ({out_dim})")
    if not all(isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(v) for v in weights):
        raise ValueError("weights must contain only finite real numbers")
    if not all(isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(v) for v in bias):
        raise ValueError("bias must contain only finite real numbers")

    # InnerProductLayerParams: inputChannels=1, outputChannels=2, hasBias=10, weights=20, bias=21
    ip = (
        _f_varint(1, in_dim)
        + _f_varint(2, out_dim)
        + _f_varint(10, 1)
        + _ld(20, _weight_params(weights))
        + _ld(21, _weight_params(bias))
    )
    # NeuralNetworkLayer: name=1, input=2, output=3, innerProduct=140
    layer_ip = _f_str(1, "linear") + _f_str(2, "x") + _f_str(3, "lin") + _ld(140, ip)

    # ActivationParams: ReLU=10 (empty ActivationReLU message)
    act = _ld(10, b"")
    # NeuralNetworkLayer: activation=130
    layer_relu = _f_str(1, "relu") + _f_str(2, "lin") + _f_str(3, "y") + _ld(130, act)

    # NeuralNetwork: layers=1
    nn = _ld(1, layer_ip) + _ld(1, layer_relu)

    # ModelDescription: input=1, output=10
    desc = _ld(1, _feature_desc("x", [in_dim])) + _ld(10, _feature_desc("y", [out_dim]))

    # Model: specificationVersion=1 (4), description=2, neuralNetwork=500
    return _f_varint(1, 4) + _ld(2, desc) + _ld(500, nn)


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: build_coreml_linear.py <out_dir>", file=sys.stderr)
        return 2
    out_dir = sys.argv[1]
    os.makedirs(out_dir, exist_ok=True)

    p2 = os.path.join(out_dir, "linear_relu_2x2.mlmodel")
    m2 = build_linear_relu_mlmodel(2, 2, [1.0, 2.0, -3.0, 4.0], [0.5, -3.0])
    with open(p2, "wb") as f:
        f.write(m2)

    dim = 256
    w256 = [
        float(((o * dim + k) * 17 + 1) % 31 - 15) * 0.03125
        for o in range(dim)
        for k in range(dim)
    ]
    b256 = [float((o * 5 + 3) % 17 - 8) * 0.125 for o in range(dim)]
    p256 = os.path.join(out_dir, "linear_relu_256x256.mlmodel")
    m256 = build_linear_relu_mlmodel(dim, dim, w256, b256)
    with open(p256, "wb") as f:
        f.write(m256)

    print(f"wrote {p2} ({len(m2)} B) and {p256} ({len(m256)} B)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
