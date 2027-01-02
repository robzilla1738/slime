"""Independent clients written using only the calendar package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "business_days": ("counts", """
    let mut n = [9i64; 3]
    assert counts([-7i32,0i32, 0i32,14i32, 14i32,14i32], 96u8, [-5i32,3i32,14i32], mut n)? == 3usize
    assert n[0usize] == 1i64 && n[1usize] == 3i64 && n[2usize] == 0i64
    """),
    "clock_unwrap": ("unwrap_ticks", """
    let mut out = [0u64; 5]
    assert unwrap_ticks([65530u16,3u16,3u16,32770u16,1u16], mut out)? == 5usize
    assert out[1usize] == 65539u64 && out[2usize] == out[1usize]
    assert out[4usize] == 131073u64
    """),
    "drop_frame": ("labels", """
    let mut stamps = [0u32; 4]
    assert labels([107891u32,107892u32,2589407u32,2589408u32], mut stamps)? == 4usize
    assert stamps[0usize] == 595929u32 && stamps[1usize] == 1000000u32
    assert stamps[2usize] == 23595929u32 && stamps[3usize] == 0u32
    """),
    "duration_parse": ("millis", """
    assert millis("005ms1h6ms1s2h")? == 10801011u64
    assert millis("18446744073709551615ms")? == 18446744073709551615u64
    """),
    "iso_week": ("week_dates", """
    let mut dates = [0i32; 3]
    assert week_dates([10101i32,20000101i32,20241231i32], mut dates)? == 3usize
    assert dates[0usize] == 1011i32 && dates[1usize] == 1999526i32 && dates[2usize] == 2025012i32
    """),
    "month_schedule": ("schedule", """
    let mut due = [0i32; 3]
    assert schedule(18960229i32,48u32,3usize,mut due)? == 3usize
    assert due[1usize] == 19000228i32 && due[2usize] == 19040229i32
    """),
    "ntp_era": ("expand", """
    let mut times = [0i64; 2]
    assert expand([2208988800u32,2208988799u32],2147483648i64,mut times)? == 2usize
    assert times[0usize] == 0i64 && times[1usize] == 4294967295i64
    """),
    "sample_clock": ("boundaries", """
    let mut ts = [0u64; 4]
    assert boundaries([1u32,0u32,44099u32,44100u32],44100u32,mut ts)? == 4usize
    assert ts[0usize] == 22675u64 && ts[1usize] == ts[0usize]
    assert ts[2usize] == 1000000000u64 && ts[3usize] == 2000000000u64
    """),
    "session_gaps": ("sessions", """
    let mut spans = [0usize; 4]
    assert sessions([2u64,2u64,2u64,4u64,4u64],0u64,mut spans)? == 4usize
    assert spans[0usize] == 0usize && spans[1usize] == 3usize
    assert spans[2usize] == 3usize && spans[3usize] == 5usize
    """),
    "time_bucket": ("rollup", """
    let mut windows = [0i64; 6]
    assert rollup([-12i32,-11i32,-5i32,-4i32,2i32],-4i32,7i32,mut windows)? == 6usize
    assert windows[0usize] == -18i64 && windows[1usize] == 1i64
    assert windows[2usize] == -11i64 && windows[3usize] == 2i64
    assert windows[4usize] == -4i64 && windows[5usize] == 2i64
    """),
}


class CalendarDocs(unittest.TestCase):
    def test_external_clients(self):
        for name, (imports, body) in CASES.items():
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                path = Path(folder)
                (path / "src").mkdir()
                manifest = ['[package]', 'name = "edge_client"', 'version = "0.1.0"',
                            'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]',
                            f'{name} = {{ path = "{ROOT / "packages" / name}", capabilities = [] }}']
                (path / "slime.toml").write_text("\n".join(manifest) + "\n")
                source = f'use {name}.{{{imports}}}\n\ntest "edge" {{\n{body}\n}}\n'
                (path / "src/lib.slime").write_text(source)
                result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                         "test", path, "--offline", "--no-record", "--json"],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertEqual(json.loads(result.stdout)["passed"], 1)


if __name__ == "__main__":
    unittest.main()
