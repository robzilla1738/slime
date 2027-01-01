"""A nested package module should retain its explicit capability provider."""
import json
import os
from pathlib import Path
import subprocess
import shutil
import tempfile

root = Path(__file__).parent / 'fixtures/package_provider'
cli = os.environ.get('SLIME_BIN', 'target/debug/slime')
for src in (root / 'src/child.slime', root):
    run = subprocess.run([cli, 'check', str(src), '--json'], capture_output=True, text=True)
    if run.returncode:
        errors = json.loads(run.stdout)
        raise AssertionError((src, [(e['code'], e['message']) for e in errors]))
with tempfile.TemporaryDirectory() as td:
    bad = Path(td) / 'no_declaration'
    shutil.copytree(root, bad)
    child = bad / 'src/child.slime'
    child.write_text(child.read_text().replace('capability Tasks {}\n', ''))
    run = subprocess.run([cli, 'check', str(bad), '--json'], capture_output=True, text=True)
    assert run.returncode != 0, run.stdout
    assert any(e['code'] == 'E0315' for e in json.loads(run.stdout)), run.stdout
print('nested package scope and undeclared provider rejection passed')
