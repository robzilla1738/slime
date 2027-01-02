"""Block imports apply before declaration and nested aliases stay local."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()
MIGRATE = Path(os.environ.get("SLIME_MIGRATE_BIN", ROOT / "target/debug/slime-migrate")).resolve()


class LateImports(unittest.TestCase):
    def test_opposite_shadowing(self):
        sources = {
            'lib.rs': """
                pub mod alpha;
                pub mod beta;
                pub fn total(n: i32) -> i32 {
                    let first = scale(n);
                    let second = {
                        let result = scale(n);
                        use crate::beta::adjust as scale;
                        result
                    };
                    use crate::alpha::adjust as scale;
                    first + second + scale(n)
                }
                #[test]
                fn choose() {
                    assert_eq!(total(7), 47);
                }
            """,
            'alpha.rs': 'pub fn adjust(n:i32)->i32 { n + 6 }',
            'beta.rs': 'pub fn adjust(n:i32)->i32 { n * 3 }',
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
