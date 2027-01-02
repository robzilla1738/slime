"""An explicit parent alias takes priority over a competing glob."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/debug/slime")).resolve()
MIGRATE = Path(os.environ.get("SLIME_MIGRATE_BIN", ROOT / "target/debug/slime-migrate")).resolve()


class ParentShadow(unittest.TestCase):
    def test_private_alias_over_glob_with_child_rename(self):
        sources = {
            'lib.rs': """
                pub mod red;
                pub mod blue;
                pub mod chain;
                #[test]
                fn choose() {
                    assert_eq!(chain::leaf::total(7), 53);
                    assert_eq!(red::scale(7), 700);
                }
            """,
            'red.rs': """
                pub fn scale(n:i32)->i32 { n * 100 }
                pub fn tick(n:i32)->i32 { n + 11 }
            """,
            'blue.rs': 'pub fn adjust(n:i32)->i32 { n * 5 }',
            'chain/mod.rs': """
                use crate::red::*;
                use crate::blue::adjust as scale;
                pub mod leaf;
            """,
            'chain/leaf.rs': """
                use super::{scale as selected, tick};
                pub fn total(n:i32)->i32 { selected(n) + tick(n) }
            """,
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
            self.assertEqual(report['prod_fns_clean'], 4, report)
            self.assertEqual(report['obligations_count'], 0, report)
            check = report['slime_check']
            self.assertTrue(check['verify_ok'], check)
            self.assertEqual(check['tests_passed'], 1, check)
            self.assertEqual(check['tests_failed'], 0, check)


if __name__ == '__main__':
    unittest.main()
