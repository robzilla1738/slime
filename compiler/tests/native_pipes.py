"""Exercise native runner pipes independently of the generated Slime driver."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

DRIVER = r"""
#include "slime_selfhost_rt.c"

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    uint8_t buf[262144];
    memset(buf, 'x', sizeof(buf));
    if (argv[1][0] == '_') {
        switch (argv[1][1]) {
        case 'D':
            fwrite(buf, 1, sizeof(buf), stderr);
            fwrite(buf, 1, sizeof(buf), stdout);
            return fread(buf, 1, sizeof(buf), stdin) == sizeof(buf) ? 0 : 3;
        case 'T':
            close(STDOUT_FILENO);
            close(STDERR_FILENO);
            sleep(1);
            return 0;
        case 'E':
            close(STDIN_FILENO);
            return 0;
        }
        fputs("abc", stdout);
        return 17;
    }
    char test = argv[1][0];
    uint8_t args[2] = {'_', test};
    size_t in_len = test == 'D' || test == 'E' ? sizeof(buf) : 0;
    uint64_t limit = test == 'Z' ? 0 : test == 'C' ? 2 : test == 'D' ? sizeof(buf) : 3;
    slime_res_u64 result = slime_process_child_run_piped(
        1, slime_str_lit(argv[0], strlen(argv[0])),
        (slime_bytes_slice){args, 2}, (slime_bytes_slice){buf, in_len},
        test == 'T' ? 50 : 1500, limit
    );
    if (result.tag) {
        printf("error %d\n", (int)result.err);
        return 0;
    }
    int code = slime_process_child_pipe_exit_code(result.ok);
    slime_string out = slime_process_child_pipe_stdout(result.ok);
    slime_string err = slime_process_child_pipe_stderr(result.ok);
    slime_process_child_pipe_free(result.ok);
    printf("ok %d %zu %zu\n", code, out.len, err.len);
    if (test == 'D' && (memcmp(out.ptr, buf, out.len) || memcmp(err.ptr, buf, err.len))) return 4;
    free(out.ptr);
    free(err.ptr);
    return 0;
}
"""


class NativePipes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.driver = Path(temp.name) / "driver"
        subprocess.run(
            [os.environ.get("SLIMEC_CC", "cc"), "-std=c11", "-I", "compiler/rt",
             "-x", "c", "-", "-lm", "-o", cls.driver],
            input=DRIVER, text=True, check=True,
        )

    def expect(self, case, expected, timeout=3):
        proc = subprocess.run(
            [self.driver, case], check=True, timeout=timeout, text=True, capture_output=True,
        )
        self.assertEqual(proc.stdout.strip(), expected)

    def test_exit_status_at_limit(self):
        self.expect("A", "ok 17 3 0")

    def test_duplex_and_separate_limits(self):
        self.expect("D", "ok 0 262144 262144")

    def test_early_stdin_close(self):
        self.expect("E", "ok 0 0 0")

    def test_truncation_is_an_error(self):
        self.expect("C", "error 14")

    def test_invalid_zero_limit(self):
        self.expect("Z", "error 9")

    def test_timeout_also_bounds_wait_after_streams_close(self):
        self.expect("T", "error 11", timeout=0.9)


if __name__ == "__main__":
    unittest.main()
