"""Exercise Clang’s include selection across consecutive desktop probes."""
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "runtime/contracts"))
from contract_parser import service_probe_flags  # noqa: E402


class DesktopProbeTests(unittest.TestCase):
    def test_switching_sdks_cannot_leak_a_previous_include(self):
        with tempfile.TemporaryDirectory() as temp:
            for name in ("first", "second"):
                sdk = pathlib.Path(temp) / f"SDK {name} (x64)"
                header = sdk / "include/SDL3/SDL.h"
                header.parent.mkdir(parents=True)
                header.write_text(f"#define PROBE_SDK_{name} 1\n", encoding="ascii")
                with patch.dict(os.environ, SLIME_WINDOWS_SDL3_DIR=str(sdk)):
                    flags = service_probe_flags(ROOT, "slime-rt-desktop")
                    io_flags = service_probe_flags(ROOT, "slime-rt-io")
                self.assertNotIn("-I" + str(sdk / "include"), io_flags)
                source = (
                    "#include <SDL3/SDL.h>\n"
                    f"#if !defined(PROBE_SDK_{name}) || !defined(SLIME_HAS_SDL3)\n"
                    '#error "wrong desktop SDK"\n#endif\n'
                )
                subprocess.run(
                    ["clang", *flags, "-x", "c", "-fsyntax-only", "-"],
                    input=source, text=True, check=True,
                )


if __name__ == "__main__":
    unittest.main()
