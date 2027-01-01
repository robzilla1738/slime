"""A self-signed identity is created and used only in a temporary server root."""
import os
from pathlib import Path
import subprocess as sp
import tempfile
import time

HERE = Path(__file__).resolve().parent
BIN = Path(os.environ["SLIME_BIN"]).resolve()


def run(engine):
    return [BIN, "run", "--no-record", "--backend", engine]


def check_pair(server, client, prefix=""):
    assert sp.check_output(run(client) + [HERE / "denied.slime"], timeout=10).strip() == b"0"
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        trust = root / "trust"
        trust.mkdir()
        sp.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt",
                "ec_paramgen_curve:P-256", "-nodes", "-days", "1",
                "-subj", "/CN=loopback", "-addext", "subjectAltName=IP:127.0.0.1",
                "-addext", "basicConstraints=critical,CA:FALSE", "-outform", "DER",
                "-out", "cert.der", "-keyout", "key.pem"], check=True, cwd=root)
        sp.run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-in", "key.pem",
                "-outform", "DER", "-out", "identity.der"], check=True, cwd=root)
        (trust / "cert.der").write_bytes((root / "cert.der").read_bytes())
        with sp.Popen(run(server) + ["--grant-fs", root, "--grant-net", "listen:127.0.0.1:*",
                                    HERE / (prefix + "server.slime")], stdout=sp.PIPE) as child:
            try:
                deadline = time.monotonic() + 12
                while not (root / "bound").exists():
                    if child.poll() is not None:
                        raise RuntimeError(child.stdout.read())
                    if time.monotonic() >= deadline:
                        raise TimeoutError("server bind")
                    time.sleep(0.02)
                addr = (root / "bound").read_text()
                assert addr.startswith("127.0.0.1:") and addr.split(":")[1].isdigit()
                program = root / "peer.slime"
                program.write_text((HERE / (prefix + "client.slime")).read_text().replace("ENDPOINT", addr))
                result = sp.check_output(run(client) + ["--grant-fs", trust, "--grant-fs-ro",
                                         "--grant-net", "connect:" + addr, program], timeout=15)
                assert result.strip() == b"0", result
                result = child.communicate(timeout=10)[0]
                assert child.returncode == 0 and result.strip() == b"0", result
            finally:
                if child.poll() is None:
                    child.terminate()
        print(server, "server and", client, "client passed")


if __name__ == "__main__":
    check_pair("vm", "jit")
    check_pair("jit", "vm")
    check_pair("vm", "jit", "typed_")
    check_pair("jit", "vm", "typed_")
