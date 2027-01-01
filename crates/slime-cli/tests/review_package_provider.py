"""A nested package module should retain its explicit capability provider."""
import json
import os
from pathlib import Path
import subprocess

root = Path(__file__).parent / 'fixtures/package_provider'
cli = os.environ.get('SLIME_BIN', 'target/debug/slime')
for src in (root / 'src/child.slime', root):
    run = subprocess.run([cli, 'check', str(src), '--json'], capture_output=True, text=True)
    if run.returncode:
        errors = json.loads(run.stdout)
        raise AssertionError((src, [(e['code'], e['message']) for e in errors]))
print('nested package and standalone provider passed')
