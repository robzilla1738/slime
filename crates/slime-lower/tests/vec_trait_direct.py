"""Challenge direct built-in trait dispatch against generic and alias controls."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

APPEND = """
trait Append { fn add(mut self, x:u64) }
impl Append for Vec<u64> { fn add(mut self, x:u64) { self.push(x+1u64) } }
"""


def check(body, code=None):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "probe.slime"
        path.write_text(APPEND + body)
        run = subprocess.run([os.environ["SLIME_BIN"], "check", path, "--json"],
                             text=True, capture_output=True)
        if code is None:
            assert run.returncode == 0, run.stdout + run.stderr
        else:
            assert run.returncode and code in {d["code"] for d in json.loads(run.stdout)}, run.stdout


check("fn call<T:Append>(mut x:T){x.add(7u64)}")
check("fn call(mut x:Vec<u8>){x.add(7u64)}", "E0310")
check("fn call(mut x:Vec<u64>){x.add(7u64)}")
check("""
trait Second { fn add(mut self, x:u64) }
impl Second for Vec<u64> { fn add(mut self, x:u64){self.push(x)} }
fn call(mut x:Vec<u64>){x.add(7u64)}
""", "E0317")
check("fn call(mut x:Vec<u64>){let a=x.as_slice(); x.add(7u64); assert a.len()==3usize}", "E0409")
# A nested statement block reaches MIR, like its existing bounded form.
check("""
fn call<T:Append>(mut x:T){x.add({x.add(1u64); 2u64})}
fn main()->i32 {let mut v:Vec<u64> = Vec.new();call(mut v);0}
""", "E_ALIAS_CONFLICT")
check("fn call(mut x:Vec<u64>){x.add({x.push(1u64); 2u64})}", "E_ALIAS_CONFLICT")
check("fn call(x:view Vec<u64>){x.add(7u64)}", "E0405")
check("fn call(x:Vec<u64>){x.add(7u64)}", "E0405")
check("fn call(mut x:Vec<u64>){x.add.<i64>(7u64)}", "E0309")
check("fn call(mut x:Vec<u64>){x.add(7u8)}", "E0301")
check("fn call(mut x:Vec<u64>){x.add(7u64,8u64)}", "E0309")
