"""Disassemble the actual G03 masked LLVM fixture with a second CPU model.

Pass the masked_g03/masked.ll produced by g03_native_cpu_suite. A 16-lane
integer addition on the same attribute group distinguishes AVX2 from AVX.
"""

import argparse
from pathlib import Path
import re
import subprocess


PROBE = """
define void @probe_add(ptr %dst, ptr %a, ptr %b) #0 {
    %x = load <16 x i32>, ptr %a, align 4
    %y = load <16 x i32>, ptr %b, align 4
    %z = add <16 x i32> %x, %y
    store <16 x i32> %z, ptr %dst, align 4
    ret void
}
"""


def disassemble(ir: str) -> str:
    obj = subprocess.run(
        ["clang", "-target", "x86_64-unknown-linux-gnu", "-O2", "-ffp-contract=off",
         "-x", "ir", "-c", "-", "-o", "-"],
        input=ir.encode(), stdout=subprocess.PIPE, check=True,
    )
    code = subprocess.run(
        ["llvm-objdump", "-d", "-"], input=obj.stdout, stdout=subprocess.PIPE, check=True,
    )
    return code.stdout.decode()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    source = parser.parse_args().fixture.read_text()
    cpu = '"target-cpu"="znver4"'
    mask = '"target-features"="+sse2,+avx2,-avx512f"'
    if source.count(cpu) != 1 or source.count(mask) != 1:
        raise AssertionError("missing native CPU or feature exclusions on shared fixture")
    model = source.replace(cpu, '"target-cpu"="icelake-server"') + PROBE
    for label, module, width, excluded in [
        ("native mask", model, "ymm", ("zmm",)),
        ("model alone", model.replace(mask, ""), "zmm", ()),
        ("SSE only", model.replace("+avx2", "-avx,-avx2"), "xmm", ("ymm", "zmm")),
    ]:
        listing = disassemble(module)
        _, _, probe = listing.partition("<probe_add>:")
        if not re.search(rf"\bv?paddd\b.*%{width}\d+", probe):
            raise AssertionError(f"expected {width} integer addition for {label}\n{probe}")
        for register in excluded:
            if f"%{register}" in listing:
                raise AssertionError(f"masked {register} register present in {label}")
        print(f"{label} uses {width}")


if __name__ == "__main__":
    main()
