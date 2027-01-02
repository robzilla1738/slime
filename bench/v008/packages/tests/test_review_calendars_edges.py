"""Calendar extremes, discontinuities and explicit output guarantees."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class CalendarReview(unittest.TestCase):
    def client(self, package, names, body):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            path = Path(tmp)
            (path / "slime.toml").write_text(f"""
[package]
name = "probe"
edition = "0.5"
version = "0.1.0"
[lib]
path = "client.slime"
[dependencies]
{package} = {{ path = "../packages/{package}", capabilities = [] }}
""")
            (path / "client.slime").write_text(f"""
use {package}.{{{names}}}
test "external" {{
    {body}
}}
""")
            run = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                 cwd=tmp, text=True, capture_output=True, timeout=20)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            result = json.loads(run.stdout)
            self.assertEqual((result["passed"], result["executed"]), (1, 1))

    def test_skip_missing_seconds(self):
        self.client("drop_frame", "labels", """
    let mut d = [0u32; 5]
    assert labels([2589407u32,2589408u32,2591207u32,2591208u32,2607389u32],mut d)? == 5usize
    assert d[0usize] == 23595929u32 && d[1usize] == 0u32
    assert d[2usize] == 5929u32 && d[3usize] == 10002u32 && d[4usize] == 95929u32
""")

    def test_duration_ceiling(self):
        self.client("duration_parse", "millis", """
    assert millis("18446744073709551s615ms0d")? == 18446744073709551615u64
    assert millis("18446744073709551s616ms").is_err()
    assert millis("1ms1s0001ms")? == 1002u64
    assert millis("1mss").is_err()
""")

    def test_iso_endpoints(self):
        self.client("iso_week", "week_dates", """
    let mut dst = [-1i32; 6]
    assert week_dates([10101i32,15821015i32,20000101i32,20181231i32,99991231i32,21000229i32],mut dst).is_err()
    assert dst[0usize] == 1011i32 && dst[1usize] == 1582415i32
    assert dst[2usize] == 1999526i32 && dst[3usize] == 2019011i32
    assert dst[4usize] == 9999525i32 && dst[5usize] == -1i32
""")

    def test_cross_nonleap_century(self):
        self.client("month_schedule", "schedule", """
    let mut d = [0i32; 3]
    assert schedule(20960229i32,48u32,3usize,mut d)? == 3usize
    assert schedule(99991030i32,2u32,3usize,mut d).is_err()
    assert d[0usize] == 20960229i32 && d[1usize] == 21000228i32 && d[2usize] == 21040229i32
""")

    def test_mondays(self):
        self.client("business_days", "counts", """
    let mut d = [0i64; 3]
    assert counts([-10i32,4i32,4i32,5i32,5i32,5i32],1u8,[-10i32,-9i32,4i32],mut d)? == 3usize
    assert d[0usize] == 1i64 && d[1usize] == 0i64 && d[2usize] == 0i64
    assert counts([0i32,8i32],31u8,[1i32,1i32],mut d).is_err()
""")

    def test_clock_halfway(self):
        self.client("clock_unwrap", "unwrap_ticks", """
    let mut d = [9u64; 5]
    assert unwrap_ticks([32769u16,0u16,0u16,32767u16,65535u16],mut d).is_err()
    assert d[0usize] == 32769u64 && d[1usize] == 65536u64
    assert d[2usize] == 65536u64 && d[3usize] == 98303u64 && d[4usize] == 9u64
""")

    def test_era_tie(self):
        self.client("ntp_era", "expand", """
    let mut d = [1i64; 2]
    assert expand([0u32,4294967295u32],-61505152i64,mut d)? == 2usize
    assert d[0usize] == -2208988800i64 && d[1usize] == 2085978495i64
""")

    def test_fraction_carry(self):
        self.client("sample_clock", "boundaries", """
    let mut d = [0u64; 4]
    assert boundaries([4294967295u32,0u32,1u32,4u32],4294967294u32,mut d)? == 4usize
    assert d[0usize] == 1000000000u64 && d[1usize] == d[0usize] && d[2usize] == d[1usize]
    assert d[3usize] == 1000000001u64
""")

    def test_duplicate_tick_boundary(self):
        self.client("session_gaps", "sessions", """
    let mut d = [97usize; 5]
    assert sessions([0u64,0u64,18446744073709551615u64],0u64,mut d)? == 4usize
    assert d[0usize] == 0usize && d[1usize] == 2usize
    assert d[2usize] == 2usize && d[3usize] == 3usize && d[4usize] == 97usize
""")

    def test_signed_floor_beyond_i32(self):
        self.client("time_bucket", "rollup", """
    let mut d = [0i64; 6]
    assert rollup([-2147483648i32,-2147483647i32,-1i32,0i32],2147483647i32,2147483647i32,mut d)? == 6usize
    assert d[0usize] == -4294967294i64 && d[1usize] == 1i64
    assert d[2usize] == -2147483647i64 && d[3usize] == 2i64
    assert d[4usize] == 0i64 && d[5usize] == 1i64
""")


if __name__ == "__main__":
    unittest.main()
