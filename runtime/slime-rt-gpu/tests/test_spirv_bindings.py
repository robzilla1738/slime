#!/usr/bin/env python3
"""Host-side C unit test for `detect_spirv_bindings` in `slime_gpu_vulkan.c`.

Verifies SPIR-V §2.4 logical layout where `OpDecorate` (section 8) precedes
`OpVariable` (section 9), covering StorageBuffer, UniformBuffer, StorageImage,
omitted DescriptorSet (defaults to 0), non-zero DescriptorSet (ignored), and
out-of-range binding >= SLIME_GPU_MAX_DISPATCH_BUFS (rejected).
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile

MOCK_VK_HDR = r"""
#include <stdint.h>
#include <stddef.h>
#define SLIME_GPU_MAX_DISPATCH_BUFS 30
typedef enum {
    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER = 6,
    VK_DESCRIPTOR_TYPE_STORAGE_BUFFER = 7,
    VK_DESCRIPTOR_TYPE_STORAGE_IMAGE = 3,
} VkDescriptorType;
static int id_in_list(const uint32_t *arr, uint32_t n, uint32_t v) {
    for (uint32_t i = 0; i < n; i++) if (arr[i] == v) return 1;
    return 0;
}
"""

TEST_MAIN_C = r"""
#include <assert.h>
#include <stdio.h>

static uint32_t w_hdr(uint32_t op, uint32_t wc) { return (wc << 16) | op; }

static size_t append_inst(uint32_t *buf, size_t pos, const uint32_t *words, size_t n) {
    for (size_t i = 0; i < n; i++) buf[pos + i] = words[i];
    return pos + n;
}

int main(void) {
    VkDescriptorType types[SLIME_GPU_MAX_DISPATCH_BUFS];
    uint32_t count = 99;

    /* 1. Valid SPIR-V 2.4: OpDecorate (sec. 8) BEFORE OpType and OpVariable (sec. 9). */
    uint32_t spv[128];
    size_t p = 0;
    const uint32_t hdr[5] = { 0x07230203u, 0x00010300u, 0u, 64u, 0u };
    p = append_inst(spv, p, hdr, 5);
    /* Section 8: OpDecorate before types and OpVariable */
    const uint32_t d1[] = { w_hdr(71, 4), 10, 33, 0 };  /* var 10: Binding 0 (omitted set -> 0) */
    const uint32_t d2[] = { w_hdr(71, 4), 11, 34, 0 };  /* var 11: DescriptorSet 0 */
    const uint32_t d3[] = { w_hdr(71, 4), 11, 33, 1 };  /* var 11: Binding 1 (Uniform) */
    const uint32_t d4[] = { w_hdr(71, 4), 12, 34, 0 };  /* var 12: DescriptorSet 0 */
    const uint32_t d5[] = { w_hdr(71, 4), 12, 33, 2 };  /* var 12: Binding 2 (StorageImage) */
    const uint32_t d6[] = { w_hdr(71, 4), 13, 34, 1 };  /* var 13: DescriptorSet 1 (ignored) */
    const uint32_t d7[] = { w_hdr(71, 4), 13, 33, 29 };
    p = append_inst(spv, p, d1, 4);
    p = append_inst(spv, p, d2, 4);
    p = append_inst(spv, p, d3, 4);
    p = append_inst(spv, p, d4, 4);
    p = append_inst(spv, p, d5, 4);
    p = append_inst(spv, p, d6, 4);
    p = append_inst(spv, p, d7, 4);
    /* Section 9: types then OpVariable */
    const uint32_t t_img[] = { w_hdr(25, 9), 1, 2, 1, 0, 0, 0, 2, 0 }; /* id=1 OpTypeImage Sampled=2 */
    const uint32_t p_sb[]  = { w_hdr(32, 4), 2, 12, 1 }; /* id=2 ptr StorageBuffer */
    const uint32_t p_ub[]  = { w_hdr(32, 4), 3, 2, 1 };  /* id=3 ptr Uniform */
    const uint32_t p_im[]  = { w_hdr(32, 4), 4, 0, 1 };  /* id=4 ptr UniformConstant -> img */
    const uint32_t v0[]    = { w_hdr(59, 4), 2, 10, 12 };
    const uint32_t v1[]    = { w_hdr(59, 4), 3, 11, 2 };
    const uint32_t v2[]    = { w_hdr(59, 4), 4, 12, 0 };
    const uint32_t v3[]    = { w_hdr(59, 4), 2, 13, 12 };
    p = append_inst(spv, p, t_img, 9);
    p = append_inst(spv, p, p_sb, 4);
    p = append_inst(spv, p, p_ub, 4);
    p = append_inst(spv, p, p_im, 4);
    p = append_inst(spv, p, v0, 4);
    p = append_inst(spv, p, v1, 4);
    p = append_inst(spv, p, v2, 4);
    p = append_inst(spv, p, v3, 4);

    if (!detect_spirv_bindings(spv, p, types, &count)) {
        fprintf(stderr, "FAIL: valid SPIR-V rejected\n");
        return 1;
    }
    if (count != 3u) {
        fprintf(stderr, "FAIL: expected count=3, got %u\n", count);
        return 2;
    }
    if (types[0] != VK_DESCRIPTOR_TYPE_STORAGE_BUFFER ||
        types[1] != VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER ||
        types[2] != VK_DESCRIPTOR_TYPE_STORAGE_IMAGE) {
        fprintf(stderr, "FAIL: wrong types (%d, %d, %d)\n", types[0], types[1], types[2]);
        return 3;
    }

    /* 2. Out-of-range binding == SLIME_GPU_MAX_DISPATCH_BUFS (30) must fail closed. */
    uint32_t bad[32];
    size_t bp = 0;
    bp = append_inst(bad, bp, hdr, 5);
    const uint32_t bd[] = { w_hdr(71, 4), 10, 33, 30 };
    const uint32_t bv[] = { w_hdr(59, 4), 2, 10, 12 };
    bp = append_inst(bad, bp, bd, 4);
    bp = append_inst(bad, bp, bv, 4);
    if (detect_spirv_bindings(bad, bp, types, &count) != 0) {
        fprintf(stderr, "FAIL: binding 30 was not rejected\n");
        return 4;
    }

    /* 3. spirv_has_fast_math: clean SPIR-V (plus NoContraction=42 and FPFastMathMode=0) -> 0. */
    if (spirv_has_fast_math(spv, p) != 0 || spirv_has_fast_math(hdr, 3) != 0) {
        fprintf(stderr, "FAIL: clean/short SPIR-V flagged as fast math\n");
        return 5;
    }
    uint32_t ok_nc[16]; size_t op = 0;
    op = append_inst(ok_nc, op, hdr, 5);
    const uint32_t nc[] = { w_hdr(71, 3), 10, 42 };          /* NoContraction */
    const uint32_t fm0[] = { w_hdr(71, 4), 10, 40, 0u };     /* FPFastMathMode=0 */
    op = append_inst(ok_nc, op, nc, 3);
    op = append_inst(ok_nc, op, fm0, 4);
    if (spirv_has_fast_math(ok_nc, op) != 0) {
        fprintf(stderr, "FAIL: NoContraction/zero-mask flagged as fast math\n");
        return 6;
    }
    /* 4. OpDecorate and OpMemberDecorate FPFastMathMode != 0 -> 1. */
    uint32_t fm[16]; size_t fp = 0;
    fp = append_inst(fm, fp, hdr, 5);
    const uint32_t fmd[] = { w_hdr(71, 4), 10, 40, 0x10u };  /* Fast */
    fp = append_inst(fm, fp, fmd, 4);
    if (spirv_has_fast_math(fm, fp) != 1) {
        fprintf(stderr, "FAIL: OpDecorate FPFastMathMode not detected\n");
        return 7;
    }
    uint32_t fmm[16]; size_t mp = 0;
    mp = append_inst(fmm, mp, hdr, 5);
    const uint32_t fmmd[] = { w_hdr(72, 5), 10, 0, 40, 0x1u }; /* Member NotNaN */
    mp = append_inst(fmm, mp, fmmd, 5);
    if (spirv_has_fast_math(fmm, mp) != 1) {
        fprintf(stderr, "FAIL: OpMemberDecorate FPFastMathMode not detected\n");
        return 8;
    }
    /* Truncated instruction claiming wc=9 must stop safely without OOB read. */
    uint32_t trunc[8] = { hdr[0], hdr[1], hdr[2], hdr[3], hdr[4], w_hdr(71, 9), 10, 40 };
    if (spirv_has_fast_math(trunc, 8) != 0) {
        fprintf(stderr, "FAIL: truncated SPIR-V flagged as fast math\n");
        return 9;
    }

    puts("test_spirv_bindings: OK (count=3, SB/UB/SI, set0 default, set1 ignored, b30 rejected, fast-math scanner OK)");
    return 0;
}
"""


def main() -> int:
    src_path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        "slime_gpu_vulkan.c",
    )
    src = open(src_path, encoding="utf-8").read()
    m = re.search(
        r"static int detect_spirv_bindings\(.*?\n\}\n",
        src,
        re.S,
    )
    m_fm = re.search(
        r"static int spirv_has_fast_math\(.*?\n\}\n",
        src,
        re.S,
    )
    if not m or not m_fm:
        print(f"FAIL: SPIR-V helpers not found in {src_path}", file=sys.stderr)
        return 2
    with tempfile.TemporaryDirectory(prefix="slime-vk-spv-") as td:
        c_file = os.path.join(td, "test.c")
        exe = os.path.join(td, "test")
        with open(c_file, "w", encoding="utf-8") as f:
            f.write(MOCK_VK_HDR + "\n" + m_fm.group(0) + "\n" + m.group(0) + "\n" + TEST_MAIN_C)
        subprocess.run(
            ["clang", "-std=c11", "-Wall", "-Wextra", "-Werror", c_file, "-o", exe],
            check=True,
        )
        res = subprocess.run([exe], text=True, capture_output=True)
        print(res.stdout, end="")
        if res.stderr:
            print(res.stderr, file=sys.stderr, end="")
        return res.returncode


if __name__ == "__main__":
    sys.exit(main())
