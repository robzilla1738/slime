"""Import unmodified installed library headers and type-check every generated package."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest


def bind(work, name, path, include):
    env = {"PATH": str(work / "empty"), "HOME": str(work),
           "SDKROOT": str(ARGS.sdk), "C_INCLUDE_PATH": str(include)}
    result = subprocess.run([ARGS.slime, "bind", path, "--umbrella", "--json", "--out", name],
                            cwd=work, env=env, capture_output=True, text=True, timeout=60)
    if result.returncode:
        raise RuntimeError(result.stderr)
    summary = json.loads(result.stdout)
    print(name, summary["functions"], "functions,", summary["linear_handles"], "linear handles")
    checked = subprocess.run([ARGS.slime, "check", name], cwd=work, env=env,
                             capture_output=True, text=True, timeout=60)
    if checked.returncode:
        raise RuntimeError(checked.stderr)
    return (work / name / "src/lib.slime").read_text()


class Headers(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory(prefix="slime headers ")
        self.addCleanup(work.cleanup)
        self.work = Path(work.name)

    def test_real_headers(self):
        system = ARGS.sdk / "usr/include"
        for name, include, header, symbol in [
            ("sqlite", system, "sqlite3.h", "sqlite3_libversion_number"),
            ("zlib", system, "zlib.h", "zlibVersion"),
            ("stdio", system, "stdio.h", "putchar"),
            ("png", ARGS.png, "png.h", "png_destroy_read_struct"),
            ("ssl", ARGS.ssl, "openssl/ssl.h", "BIO_meth_set_destroy"),
            ("sdl", ARGS.sdl, "SDL3/SDL.h", "SDL_GetVersion"),
        ]:
            with self.subTest(header=header):
                source = bind(self.work, name, include / header, include)
                self.assertIn(f"pub fn {symbol}(", source)

    def test_lifecycle_signatures(self):
        header = self.work / "lifecycle.h"
        header.write_text("""
typedef struct Widget Widget;
typedef Widget *WidgetRef;
WidgetRef panel_create(void);
void panel_destroy(WidgetRef);
typedef struct Session { int active; } Session;
int session_open(Session *);
void session_close(Session *);
typedef struct Buffer Buffer;
typedef Buffer *BufferRef;
BufferRef image_create(void);
void image_destroy(BufferRef *);
typedef struct Table Table;
void hooks_create(Table *, void (*create)(void));
void hooks_destroy(Table *, void (*destroy)(void));
typedef struct Resource Resource;
Resource *resource_new(void);
void resource_free(Resource *);
""")
        source = bind(self.work, "lifecycle", header, self.work)
        destructors = re.findall(r"-> dtor `(\w+)`", source)
        self.assertCountEqual(destructors, ["panel_destroy", "resource_free", "session_close"])
        self.assertIn("pub fn image_destroy(", source)
        self.assertIn("pub fn hooks_destroy(", source)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("slime", "sdk", "ssl", "sdl", "png"):
        parser.add_argument("--" + flag, type=lambda p: Path(p).resolve(strict=True), required=True)
    ARGS = parser.parse_args()
    unittest.main(argv=[__file__, "-v"])
