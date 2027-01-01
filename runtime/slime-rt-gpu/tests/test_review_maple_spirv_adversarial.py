#!/usr/bin/env python3
"""Blind adversarial test for PR #586 detect_spirv_bindings (helium-maple)."""

from __future__ import annotations

import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
VULKAN_C = ROOT / "runtime/slime-rt-gpu/slime_gpu_vulkan.c"


def extract_detect_fn() -> str:
    lines = VULKAN_C.read_text(encoding="utf-8").splitlines()
    start_id = next(i for i, ln in enumerate(lines) if ln.startswith("static int id_in_list("))
    end = next(i for i, ln in enumerate(lines[start_id:], start_id) if ln.startswith("static const char *vk_device_class("))
    return "\n".join(lines[start_id:end])


def main() -> int:
    fn_src = extract_detect_fn()
    c_src = f"""
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#define SLIME_GPU_MAX_DISPATCH_BUFS 30u
typedef enum {{ VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER = 6, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER = 7, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE = 3 }} VkDescriptorType;
{fn_src}

static size_t emit_hdr(uint32_t *w) {{
    w[0] = 0x07230203u; w[1] = 0x00010300u; w[2] = 0u; w[3] = 100u; w[4] = 0u;
    return 5u;
}}
static size_t op(uint32_t *w, size_t n, uint32_t opcode, const uint32_t *args, uint32_t argc) {{
    w[n++] = ((argc + 1u) << 16) | opcode;
    for (uint32_t i = 0; i < argc; i++) w[n++] = args[i];
    return n;
}}
int main(void) {{
    VkDescriptorType types[SLIME_GPU_MAX_DISPATCH_BUFS];
    uint32_t count = 99u;
    uint32_t w[256];

    /* 1. Short header (<5 words) returns ok with count=0. */
    assert(detect_spirv_bindings(w, 4u, types, &count) == 1 && count == 0u);

    /* 2. Max valid binding 29 (count=30), high-bit DescriptorSet ignored, Function var ignored, truncated OpDecorate safe. */
    size_t n = emit_hdr(w);
    uint32_t d_b29[] = {{ 10u, 33u, 29u }}; n = op(w, n, 71u, d_b29, 3u);
    uint32_t d_fn[]  = {{ 11u, 33u, 30u }}; n = op(w, n, 71u, d_fn, 3u);   /* Function SC=7 must be ignored */
    uint32_t d_ds[]  = {{ 12u, 34u, 0x80000000u }}; n = op(w, n, 71u, d_ds, 3u);
    uint32_t d_b30[] = {{ 12u, 33u, 30u }}; n = op(w, n, 71u, d_b30, 3u);  /* set != 0 must be ignored */
    uint32_t d_tr[]  = {{ 10u, 33u }}; n = op(w, n, 71u, d_tr, 2u);        /* wc=3 ignored safely */
    uint32_t ptr_sb[] = {{ 1u, 12u, 2u }}; n = op(w, n, 32u, ptr_sb, 3u);
    uint32_t v_ok[]   = {{ 1u, 10u, 12u }}; n = op(w, n, 59u, v_ok, 3u);
    uint32_t v_fn[]   = {{ 1u, 11u, 7u }};  n = op(w, n, 59u, v_fn, 3u);
    uint32_t v_hi[]   = {{ 1u, 12u, 2u }};  n = op(w, n, 59u, v_hi, 3u);
    assert(detect_spirv_bindings(w, n, types, &count) == 1 && count == 30u);
    assert(types[29] == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER);

    /* 3. Binding 30 on set 0 (even omitted DescriptorSet) must fail closed (return 0). */
    n = emit_hdr(w);
    uint32_t bad30[] = {{ 20u, 33u, 30u }}; n = op(w, n, 71u, bad30, 3u);
    uint32_t v_bad[] = {{ 1u, 20u, 12u }};  n = op(w, n, 59u, v_bad, 3u);
    assert(detect_spirv_bindings(w, n, types, &count) == 0);

    puts("MAPLE_SPIRV_ADV_OK");
    return 0;
}}
"""
    with tempfile.TemporaryDirectory() as td:
        src = Path(td) / "adv.c"
        exe = Path(td) / "adv"
        src.write_text(c_src, encoding="utf-8")
        subprocess.run(["clang", "-std=c11", "-O1", "-Wall", "-Wextra", "-Werror", str(src), "-o", str(exe)], check=True)
        out = subprocess.run([str(exe)], check=True, text=True, capture_output=True)
        assert "MAPLE_SPIRV_ADV_OK" in out.stdout, out.stdout
    print("MAPLE_SPIRV_ADV_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
