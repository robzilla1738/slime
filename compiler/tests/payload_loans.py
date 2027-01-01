"""Collection payload projections keep their owner's lifetime and ownership mode."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import buffer_lifetime


class PayloadLoans(unittest.TestCase):
    check_balance = buffer_lifetime.BufferLifetime.check_balance
    setup = """
        let mut names: Vec<String> = Vec.new()
        names.push(String.from("item"))
    """

    def test_rejected(self):
        cases = [
            ("let p = names.get(0usize); names.clear(); assert p.is_some()", "E_ALIAS_CONFLICT"),
            ("let Some(n) = names.get(0usize) else { return }; names.clear(); assert n.len() == 4usize", "E_ALIAS_CONFLICT"),
            ("if let Some(n) = names.get(0usize) { names.clear(); assert n.len() == 4usize }", "E_ALIAS_CONFLICT"),
            ("let n = match names.get(0usize) { Some(s) => s, None => String.new() }", "E0301"),
            ("let n = names.get(0usize).unwrap(); let mut out: Vec<String> = Vec.new(); out.push(n)", "E0301"),
            ("let n = names.get(0usize).unwrap(); let p = Some(n); names.clear(); assert p.is_some()", "E_ALIAS_CONFLICT"),
            ("let mut n = String.from(\"x\"); n = names.get(0usize).unwrap()", "E0301"),
            ("let n = names[0usize]; assert n.len() == 4usize", "E0401"),
            ("let n = names.get(0usize).unwrap_or(String.new())", "E0301"),
        ]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for code, diag in cases:
                path.write_text("pub fn main() {" + self.setup + code + "}")
                for engine in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(program=code, engine=engine):
                        proc = subprocess.run([os.environ[engine], "check", path],
                                              capture_output=True, text=True, timeout=10)
                        self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                        if engine == "Z03_SLIMEC":
                            self.assertIn(diag, proc.stdout + proc.stderr)

    def test_loan_crosses_branch(self):
        self.check_balance("pub fn main() {" + self.setup + """
            let more = names.get(0usize)
            let name = match more { Some(s) => s, None => return }
            assert name.as_str() == "item"
            names.clear()
            assert names.is_empty()
        }""")

    def test_none_branch_has_no_owner(self):
        self.check_balance("pub fn main() {" + self.setup + """
            let more = if true { names.get(0usize) } else { None }
            let wrapper = Some(more.unwrap())
            assert wrapper.unwrap().len() == 4usize
            names.clear()
        }""")

    def test_independent_copy(self):
        self.check_balance("pub fn main() {" + self.setup + """
            let name = names.get(0usize).unwrap().clone()
            names.clear()
            assert name.as_str() == "item"
        }""")


if __name__ == "__main__":
    unittest.main()
