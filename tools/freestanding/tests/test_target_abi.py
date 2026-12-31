"""The emitted ABI belongs to the board, even on a 64-bit build host."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class TargetAbi(unittest.TestCase):
    def test_native_header_uses_device_pointer_width(self):
        for triple in ["thumbv7em-none-eabihf", "riscv32-unknown-none-elf"]:
            with self.subTest(triple=triple), tempfile.TemporaryDirectory(dir="target") as temp:
                source = Path(temp) / "unit.slime"
                source.write_text("pub fn value(x: u32) -> u32 { x }\n")
                subprocess.run(
                    [os.getenv("SLIME_BIN", "target/debug/slime"), "build", "--lib",
                     "--target", "native", "--target-triple", triple, "--out", temp, source],
                    check=True, capture_output=True,
                )
                subprocess.run(
                    ["clang", "-target", triple, "-ffreestanding", "-x", "c", "-I", temp,
                     "-fsyntax-only", "-"],
                    input='#include "unit.h"\n_Static_assert(SLIME_UNIT_PTR_BYTES == sizeof(void*), "width");\n',
                    check=True, text=True,
                )


if __name__ == "__main__":
    unittest.main()
