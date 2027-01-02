"""Differentiate process setup errors from real program exit statuses."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

DRIVER = r"""
#include "slime_selfhost_rt.c"

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    if (!strcmp(argv[1], "worker")) {
        if (getpid() != getpgrp()) return 3;
        if (getchar() != 'A') return 4;
        fputs("out", stdout);
        fputs("err", stderr);
        return 126;
    }
    const char *cmd = argv[1][0] == 'M' ? "./unavailable" : argv[0];
    if (argv[1][0] == 'C') {
        close(STDIN_FILENO);
        close(STDOUT_FILENO);
        close(STDERR_FILENO);
    }
    char *args[] = {(char *)cmd, "worker", NULL};
    slime_pipe_rec result = {0};
    int error = slime_run_child(args, (slime_bytes_slice){(uint8_t *)"A", 1}, &result, 1500, 3);
    if (argv[1][0] == 'M') return error == 1 ? 0 : 5;
    if (error || result.exit_code != 126) return 6;
    if (result.out.len != 3 || memcmp(result.out.ptr, "out", 3)) return 7;
    if (result.err.len != 3 || memcmp(result.err.ptr, "err", 3)) return 8;
    free(result.out.ptr);
    free(result.err.ptr);
    return 0;
}
"""


class Spawn(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        work = tempfile.TemporaryDirectory()
        cls.addClassCleanup(work.cleanup)
        cls.driver = Path(work.name) / "spawn"
        subprocess.run([os.environ.get("SLIMEC_CC", "cc"), "-std=c11", "-I", "compiler/rt",
                        "-x", "c", "-", "-lm", "-o", cls.driver], input=DRIVER, text=True, check=True)

    def check_case(self, arg):
        subprocess.run([self.driver, arg], cwd=self.driver.parent, check=True, timeout=3)

    def test_program_exit_126(self):
        self.check_case("Real")

    def test_closed_standard_descriptors(self):
        self.check_case("Closed")

    def test_missing_program(self):
        self.check_case("Missing")


if __name__ == "__main__":
    unittest.main()
