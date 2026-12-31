"""Desktop contract probes must use the installed SDK, including paths with spaces."""
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "runtime/contracts"))
from contract_parser import service_probe_flags  # noqa: E402


class DesktopProbe(unittest.TestCase):
    def test_installed_sdk_requires_header_and_uses_one_include_argument(self):
        with TemporaryDirectory(prefix="SDL3 SDK ") as sdk, patch.dict(
            os.environ, {"SLIME_WINDOWS_SDL3_DIR": sdk}
        ):
            with self.assertRaisesRegex(FileNotFoundError, "SDL3/SDL.h"):
                service_probe_flags(ROOT, "slime-rt-desktop")
            include = Path(sdk) / "include"
            (include / "SDL3").mkdir(parents=True)
            (include / "SDL3/SDL.h").touch()
            flags = service_probe_flags(ROOT, "slime-rt-desktop")
            self.assertIn("-I" + str(include), flags)
            self.assertIn("-DSLIME_HAS_SDL3", flags)
            self.assertNotIn("-I" + str(include), service_probe_flags(ROOT, "slime-rt-io"))


if __name__ == "__main__":
    unittest.main()
