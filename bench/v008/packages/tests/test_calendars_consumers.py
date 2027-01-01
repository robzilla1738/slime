"""External calendar and timing clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"iso_week":"week_dates","business_days":"counts","month_schedule":"schedule","clock_unwrap":"unwrap_ticks","ntp_era":"expand","drop_frame":"labels","sample_clock":"boundaries","time_bucket":"rollup","session_gaps":"sessions","duration_parse":"millis"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    import calendar
    from datetime import date,timedelta
    from fractions import Fraction
    from itertools import accumulate, groupby
    xs = [rng.randrange(130000) for _ in range(n)]
    start = date(1900,1,1)
    epoch = date(1970,1,1)
    dates = [start+timedelta(days=x) for x in xs]
    kind = "i64"
    if name == "iso_week":
        values = [int(d.strftime("%Y%m%d")) for d in dates]
        out = [y*1000+w*10+d for y,w,d in (x.isocalendar() for x in dates)]
        call = f"week_dates({literal(values)}, mut dst)"
        kind = "i32"
    elif name == "business_days":
        days = [(d-epoch).days for d in dates]
        holidays = sorted(set(days[::2]))
        spans = [(d,d+rng.randrange(80)) for d in days]
        mask = rng.randrange(1,128)
        out = [sum(bool(mask & (1 << (epoch+timedelta(days=i)).weekday())) and i not in holidays
                   for i in range(a,b)) for a,b in spans]
        call = f"counts({literal([v for t in spans for v in t])}, {mask}u8, {literal(holidays)}, mut dst)"
    elif name == "month_schedule":
        d = dates[0].replace(day=28+n%4, month=1)
        step = rng.randrange(1,14)
        out = []
        for i in range(n):
            y,m = divmod(12*d.year+step*i,12)
            out.append(y*10000+(m+1)*100+min(d.day,calendar.monthrange(y,m+1)[1]))
        call = f"schedule({int(d.strftime('%Y%m%d'))}i32, {step}u32, {n}usize, mut dst)"
        kind = "i32"
    elif name == "clock_unwrap":
        kind = "u64"
        out = list(accumulate([65530]+[i%30000 for i in xs[1:]]))
        call = f"unwrap_ticks({literal([v%65536 for v in out], 'u16')}, mut dst)"
    elif name == "ntp_era":
        pivot = rng.randint(-1000000000,7600000000)
        out = [pivot+rng.randrange(-(1<<31),1<<31) for _ in xs]
        words = [(s+2208988800)%(1<<32) for s in out]
        call = f"expand({literal(words,'u32')}, {pivot}i64, mut dst)"
    elif name == "drop_frame":
        kind = "u32"
        frames = [i*19 for i in xs]
        out = []
        for f in frames:
            # Consume variable-length labelled minutes instead of applying a closed formula.
            m = 0
            while f >= (size:=1798 if m%10 else 1800):
                f -= size
                m += 1
            s,ff = divmod(f+(2 if m%10 else 0),30)
            out.append(m//60*1000000 + m%60*10000 + s*100 + ff)
        call = f"labels({literal(frames,'u32')}, mut dst)"
    elif name == "sample_clock":
        kind = "u64"
        sizes = [x%4096 for x in xs]
        out = [int(Fraction(x*1000000000,44100)) for x in accumulate(sizes)]
        call = f"boundaries({literal(sizes,'u32')}, 44100u32, mut dst)"
    elif name == "time_bucket":
        values = sorted(x-65000 for x in xs)
        anchor = rng.randrange(-300,300)
        width = rng.randrange(1,7000)
        out = [k for key,g in groupby(values,lambda x:(x-anchor)//width)
               for k in (key*width+anchor,len(list(g)))]
        call = f"rollup({literal(values)}, {anchor}i32, {width}i32, mut dst)"
    elif name == "session_gaps":
        kind = "usize"
        values = sorted(xs)
        gap = rng.randrange(300,20000)
        starts = [0]+[i for i in range(1,n) if values[i]-values[i-1]>gap]
        out = [v for a,b in zip(starts,starts[1:]+[n]) for v in [a,b]]
        call = f"sessions({literal(values,'u64')}, {gap}u64, mut dst)"
    elif name == "duration_parse":
        units = {"d":86400000, "h":3600000, "m":60000, "s":1000, "ms":1}
        parts = [(x,rng.choice(list(units))) for x in xs]
        raw = "".join(str(x)+unit for x,unit in parts)
        total = sum(x*units[unit] for x,unit in parts)
        return f'assert millis("{raw}")? == {total}u64'
    else:
        raise ValueError(name)
    return f"""let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""



def cases(name):
    rng = random.Random(307112)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class CalendarClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "calendars_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), 7))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
