"""Run the native server against an HTTP/3-only curl with a private test trust store."""
import os
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile
import base64


def compare(binary):
    with tempfile.TemporaryDirectory() as temp, subprocess.Popen(
        [binary], stdout=subprocess.PIPE, text=True
    ) as server:
        try:
            port, cert = server.stdout.readline().split()
            trust = Path(temp) / "root.pem"
            trust.write_text(ssl.DER_cert_to_PEM_cert(base64.b64decode(cert, validate=True)))
            payload = bytes(range(256)) * 61440
            proc = subprocess.run([
                os.getenv("CURL_H3", "curl"), "--disable", "--http3-only", "--fail",
                "--silent", "--show-error", "--max-time", "20", "--noproxy", "*",
                "--cacert", str(trust), "--resolve", f"localhost:{port}:127.0.0.1",
                "--header", "Expect:", "--data-binary", "@-",
                "--write-out", "HTTP/%{http_version}", f"https://localhost:{port}/echo",
            ], input=payload, stdout=subprocess.PIPE, timeout=25, check=True)
            assert proc.stdout == payload + b"HTTP/3", (len(proc.stdout),proc.stdout[-6:])
            assert server.wait(timeout=5) == 0
            print(f"Independent HTTP/3 POST and response: {len(payload)} bytes each")
        finally:
            if server.poll() is None:
                server.terminate()


if __name__ == '__main__':
    compare(sys.argv[1])
