"""A recursive pair and its shared dependency all retain their Rust paths."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()
MIGRATE = Path(os.environ.get("SLIME_MIGRATE_BIN", ROOT / "target/debug/slime-migrate")).resolve()


class ModulePaths(unittest.TestCase):
    def test_occupied_shared_module_with_dependency_used_by_both_members(self):
        sources = {
            'lib.rs': """
                pub mod chain;
                #[test]
                fn branches() {
                    assert_eq!(chain::red::pulse(4), 66);
                    assert_eq!(chain::blue::flip(2), 33);
                    assert_eq!(chain::_blue_recursive::base(6), 15);
                }
            """,
            'chain/mod.rs': """
                pub mod red;
                pub mod blue;
                pub mod _blue_recursive;
                pub use blue::*;
                pub use red::*;
                pub use _blue_recursive::*;
            """,
            'chain/blue.rs': """
                use super::*;
                pub fn flip(n:i32)->i32 {
                    if n <= 0 { 0 } else { pulse(n-1) + base(10) }
                }
            """,
            'chain/red.rs': """
                use super::*;
                pub fn pulse(n:i32)->i32 {
                    if n <= 0 { 0 } else { flip(n-1) + base(5) }
                }
            """,
            'chain/_blue_recursive.rs': 'pub fn base(n:i32)->i32 { n + 9 }',
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            crate = root / 'fiber'
            (crate / 'src/chain').mkdir(parents=True)
            (crate / 'Cargo.toml').write_text(
                '[package]\nname="fiber"\nversion="0.1.0"\nedition="2021"\n[workspace]\n'
            )
            for rel, source in sources.items():
                (crate / 'src' / rel).write_text(source)
            test_binary = root / ('fiber-test.exe' if os.name == 'nt' else 'fiber-test')
            subprocess.run(['rustc', '--edition=2021', '--test', crate / 'src/lib.rs',
                            '-o', test_binary], check=True)
            subprocess.run([test_binary], check=True)
            result = subprocess.check_output(
                [MIGRATE, 'crate', crate, '-o', root / 'out',
                 '--check-with', SLIME, '--json'], text=True, timeout=90
            )
            report = json.loads(result)
            self.assertEqual(report['prod_fns_clean'], 3, report)
            self.assertEqual(report['obligations_count'], 0, report)
            check = report['slime_check']
            self.assertTrue(check['verify_ok'], check)
            self.assertEqual(check['tests_passed'], 1, check)
            self.assertEqual(check['tests_failed'], 0, check)


if __name__ == '__main__':
    unittest.main()
