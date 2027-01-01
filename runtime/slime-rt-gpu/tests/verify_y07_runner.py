"""Check the instrumented Metal runner's host buffers with one hit and one miss."""

from pathlib import Path
import struct
import subprocess
import sys


# Independent shader fixture. The Rust Y07 test checks Slime's emitted MSL.
PROBE = """#include <metal_stdlib>
#include <metal_raytracing>
using namespace metal;
using namespace metal::raytracing;
struct Input { float4 origin, direction; };
struct Output { uint hit, primitive; float distance; uint reserved[5]; };
kernel void probe(primitive_acceleration_structure scene [[buffer(0)]],
                  device const Input *rays [[buffer(1)]],
                  device Output *hits [[buffer(2)]],
                  constant uint &count [[buffer(3)]],
                  uint i [[thread_position_in_grid]]) {
    if (i >= count) return;
    Input v = rays[i];
    ray r(v.origin.xyz, v.direction.xyz, v.origin.w, v.direction.w);
    intersector<triangle_data> query;
    auto hit = query.intersect(r, scene);
    Output result = {};
    if (hit.type == intersection_type::triangle) {
        result.hit = 1;
        result.primitive = hit.primitive_id;
        result.distance = hit.distance;
    }
    hits[i] = result;
}
"""


def main(runner: str) -> None:
    # The sanitizer harness gives each invocation an isolated working directory.
    Path("probe.metal").write_text(PROBE)
    Path("tris.bin").write_bytes(struct.pack("<I9f", 1, -1, -1, 0, 1, -1, 0, 0, 1, 0))
    Path("rays.bin").write_bytes(struct.pack(
        "<I16f", 2, 0, 0, 2, 0, 0, 0, -1, 8, 3, 0, 2, 0, 0, 0, -1, 8
    ))
    subprocess.run([runner, "probe.metal", "probe", "tris.bin", "rays.bin", "hits.bin"], check=True)
    expected = struct.pack("<IIf20x", 1, 0, 2.0) + bytes(32)
    actual = Path("hits.bin").read_bytes()
    if actual != expected:
        raise ValueError(f"unexpected hit records: {actual.hex()}")


if __name__ == "__main__":
    main(sys.argv[1])
