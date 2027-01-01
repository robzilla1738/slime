"""Use a clean extraction of the pinned Blood package as a second oracle."""
import os
from pathlib import Path
import subprocess
import tempfile

from test_hash import vectors


def test_merkle():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        archive = subprocess.check_output([
            "git", "-C", os.environ["BLOOD_SRC"], "archive",
            "b3b3ac58df3326d9992321c99a4e23195970d8d3", "LICENSE", "pkg/merkle"
        ])
        subprocess.run(["tar", "-x", "-C", root], input=archive, check=True)
        package = root / "pkg/merkle"
        source = ["""namespace merkle
    test "unkeyed leaves match reference digests across exact and partial chunks" {
        let data = Vec.new<u8>()
        for i in 0u64..8241u64 { data.push((i%251u64).to_u8()) }
        let bytes = data.view_of()
    """]
        for line in vectors(root):
            kind, n, offset, expected = line.split()
            if kind == "digest" and int(n):
                # hash_leaf prepends byte 0, which is already the first byte of our input.
                source.append(f'    assert HashAlg.Blake3.hash_leaf(bytes[1u64..{n}u64]).to_hex()=="{expected}"')
        (package / "hash_ref_tests.blood").write_text("\n".join([*source, "}\n"]))
        subprocess.run([os.environ["BLOOD_BIN"], "test", "--offline"], cwd=package, check=True)


if __name__ == "__main__":
    test_merkle()
