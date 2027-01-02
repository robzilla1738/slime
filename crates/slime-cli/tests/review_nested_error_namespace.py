"""Exercise shorthand routing through nominal variants with overlapping error names."""
from pathlib import Path
import subprocess
import sys
import tempfile

PROGRAM = """
enum Event {
    Read(Result<i32, IoError>),
    Write(Result<i32, DbError>),
}

fn classify(event: Event) -> i32 {
    match event {
        .Read(Err(.StaleHandle)) => 1i32,
        .Read(Err(IoError.Cancelled)) => 2i32,
        .Write(Err(.StaleHandle)) => 3i32,
        .Write(Err(DbError.Cancelled)) => 4i32,
        .Read(Err(.Other)) => 5i32,
        .Write(Err(.Other)) => 6i32,
        .Read(Ok(value)) => value,
        _ => 7i32,
    }
}

pub fn main() -> i32 {
    if classify(.Read(Err(IoError.StaleHandle))) != 1i32 { return 1i32 }
    if classify(.Read(Err(IoError.Cancelled))) != 2i32 { return 2i32 }
    if classify(.Write(Err(DbError.StaleHandle))) != 3i32 { return 3i32 }
    if classify(.Write(Err(DbError.Cancelled))) != 4i32 { return 4i32 }
    if classify(.Read(Err(IoError.Other))) != 5i32 { return 5i32 }
    if classify(.Write(Err(DbError.Other))) != 6i32 { return 6i32 }
    if classify(.Read(Ok(31i32))) != 31i32 { return 7i32 }
    if classify(.Write(Err(DbError.TimedOut))) != 7i32 { return 8i32 }
    if classify(.Read(Err(IoError.LimitExceeded))) != 7i32 { return 9i32 }
    0i32
}
"""


def check(cli, root):
    src = root / "events.slime"
    src.write_text(PROGRAM)
    for engine in ("vm", "jit", "tiered"):
        result = subprocess.run([cli, "run", src, "--backend", engine, "--no-record"],
                                text=True, capture_output=True)
        assert result.returncode == 0 and result.stdout.strip() == "0", result
    for foreign in ("DbError.Cancelled", "DbError.NoSpace", ".TxAlreadyClosed"):
        src.write_text(PROGRAM.replace("IoError.Cancelled", foreign, 1))
        result = subprocess.run([cli, "check", src, "--offline"], text=True, capture_output=True)
        assert result.returncode == 1 and "error" in result.stderr, (foreign, result)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
