"""Out-of-order, bidirectional typed HTTP/3 over a single loopback session."""
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


SERVER = """
use std.http.{H3Listener, H3Fields}
use std.io_stream.{FileWriter}

fn exchange() -> Result<(), IoError> uses { Fs, Net } {
    let cert = Fs.read_bytes("cert.der")?
    let key = Fs.read_bytes("key.der")?
    let listener = H3Listener.listen("ADDR", cert.as_slice(), key.as_slice())?
    let addr = listener.address()?
    if addr.as_str() != "ADDR" { return Err(IoError.InvalidInput) }
    let signal = FileWriter.create("ready")?
    signal.close()?
    let session = listener.accept()?
    let a = session.receive()?
    let b = session.receive()?
    let ah = a.head()?
    let bh = b.head()?
    if ah.line.as_str() != "PUT https://ADDR/file?x=%2F" { return Err(IoError.InvalidInput) }
    if bh.line.as_str() != "POST https://ADDR/next" { return Err(IoError.InvalidInput) }
    let Some(meta) = ah.fields.get("X-bin", 1usize) else { return Err(IoError.InvalidInput) }
    if meta.len() != 2usize || meta[0usize] != 255u8 || meta[1usize] != 128u8 {
        return Err(IoError.InvalidInput)
    }
    if !b.respond(101u32, H3Fields.new()).is_err() { return Err(IoError.InvalidInput) }
    b.respond(202u32, H3Fields.new())?
    b.write([7u8, 8u8])?
    b.finish(H3Fields.new())?
    a.respond(201u32, ah.fields)?
    let Some(body) = a.read()? else { return Err(IoError.InvalidInput) }
    if body.len() != 1usize || body[0usize] != 42u8 || a.read()?.is_some() {
        return Err(IoError.InvalidInput)
    }
    let trailing = a.trailers()?
    a.write(body.as_slice())?
    if b.read()?.is_some() { return Err(IoError.InvalidInput) }
    a.finish(trailing)?
    a.close()?
    b.close()?
    if session.receive().is_ok() { return Err(IoError.InvalidInput) }
    session.close()?
    listener.close()
}
"""

CLIENT = """
use std.http.{H3Client, H3Fields}

fn exchange() -> Result<(), IoError> uses { Fs, Net } {
    let cert = Fs.read_bytes("cert.der")?
    let session = H3Client.connect("ADDR", cert.as_slice())?
    let mut fields = H3Fields.new()
    if !fields.add("x-bin", [0u8]).is_err() { return Err(IoError.InvalidInput) }
    fields.add("X-Bin", [65u8])?
    fields.add("x-bin", [255u8, 128u8])?
    if !session.open("GET", "/#fragment", fields).is_err() { return Err(IoError.InvalidInput) }
    let a = session.open("PUT", "/file?x=%2F", fields)?
    let b = session.open("POST", "/next", H3Fields.new())?
    if !b.head().is_err() { return Err(IoError.InvalidInput) }
    b.response()?
    let bh = b.head()?
    if bh.line.as_str() != "202" { return Err(IoError.InvalidInput) }
    let Some(data) = b.read()? else { return Err(IoError.InvalidInput) }
    if data.len() != 2usize || data[1usize] != 8u8 || b.read()?.is_some() {
        return Err(IoError.InvalidInput)
    }
    a.response()?
    let ah = a.head()?
    if ah.line.as_str() != "201" { return Err(IoError.InvalidInput) }
    let Some(value) = ah.fields.get("X-BIN", 1usize) else { return Err(IoError.InvalidInput) }
    if value.len() != 2usize || value[0usize] != 255u8 { return Err(IoError.InvalidInput) }
    let mut trailer = H3Fields.new()
    trailer.add("X-end", [75u8])?
    a.write([42u8])?
    a.finish(trailer)?
    b.finish(H3Fields.new())?
    if !a.write([9u8]).is_err() { return Err(IoError.InvalidInput) }
    let Some(body) = a.read()? else { return Err(IoError.InvalidInput) }
    if body.len() != 1usize || body[0usize] != 42u8 || a.read()?.is_some() {
        return Err(IoError.InvalidInput)
    }
    let trailers = a.trailers()?
    let Some(tag) = trailers.get("x-END", 0usize) else { return Err(IoError.InvalidInput) }
    if tag.len() != 1usize || tag[0usize] != 75u8 { return Err(IoError.InvalidInput) }
    a.close()?
    b.close()?
    session.close()
}
"""

MAIN = """
pub fn main() uses { Fs, Net, Console, Process } {
    match exchange() {
        Ok(_) => println("exchange complete"),
        Err(_) => { Process.exit(42i32) }
    }
}
"""


def exercise(slime, backend, work):
    for cmd in [
        ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
         "-keyout", "key.pem", "-outform", "DER", "-out", "cert.der", "-days", "1",
         "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
         "-addext", "basicConstraints=critical,CA:FALSE"],
        ["pkcs8", "-topk8", "-nocrypt", "-in", "key.pem", "-outform", "DER", "-out", "key.der"]
    ]:
        subprocess.run(["openssl", *cmd], cwd=work, check=True)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(("127.0.0.1", 0))
        addr = "127.0.0.1:" + str(sock.getsockname()[1])
    for name, code in (("server", SERVER), ("client", CLIENT)):
        (work / f"{name}.slime").write_text(code.replace("ADDR", addr) + MAIN)

    trust = work / "trust"
    trust.mkdir()
    (trust / "cert.der").write_bytes((work / "cert.der").read_bytes())

    def command(name):
        grant = ["--grant-fs", work, "--grant-net", "listen:" + addr] if name == "server" else [
            "--grant-fs", trust, "--grant-fs-ro", "--grant-net", "connect:" + addr]
        return [slime, "run", "--backend", backend, "--no-record", *grant, f"{name}.slime"]

    with subprocess.Popen(command("server"), cwd=work) as server:
        try:
            deadline = time.monotonic() + 15
            while not (work / "ready").exists():
                assert server.poll() is None and time.monotonic() < deadline, server.poll()
                time.sleep(.02)
            subprocess.run(command("client"), cwd=work, check=True, timeout=15)
            assert server.wait(timeout=15) == 0
        finally:
            if server.poll() is None:
                server.terminate()
    print(backend, "overlapping HTTP/3 requests with reverse-order replies passed")


if __name__ == "__main__":
    for engine in ("vm", "jit"):
        with tempfile.TemporaryDirectory() as folder:
            exercise(Path(sys.argv[1]).resolve(), engine, Path(folder))
