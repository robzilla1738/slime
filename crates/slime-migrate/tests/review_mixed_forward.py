"""One private forwarding module, a public alias and an item through a nested glob."""
import os
from pathlib import Path
import subprocess
import tempfile


def verify():
    tool = Path(os.environ["CARGO_TARGET_DIR"]) / "debug/slime-migrate"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        source = root / "sample/src"
        source.mkdir(parents=True)
        (source.parent / "Cargo.toml").write_text(
            '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n')
        (source / "lib.rs").write_text("""
mod relay;
pub mod values;
pub use relay::double as twice;
pub mod prelude {
    pub use crate::values as numbers;
    pub use crate::twice;
}
pub mod client {
    use crate::prelude::*;
    pub fn value(x: i32) -> i32 { twice(x) - numbers::one() }
}
""")
        (source / "relay.rs").write_text("pub use crate::values::double;\n")
        (source / "values.rs").write_text("""
pub fn double(v: i32) -> i32 { v + v }
pub fn one() -> i32 { 1 }
""")
        main = root / "client.rs"
        main.write_text('fn main() { println!("{}", sample::client::value(32)); }')
        subprocess.run(["rustc", "--edition=2021", "--crate-type=lib", "--crate-name=sample",
                        source / "lib.rs", "-o", root / "libsample.rlib"], check=True)
        subprocess.run(["rustc", "--edition=2021", main, "--extern", f"sample={root}/libsample.rlib",
                        "-o", root / "client"], check=True)
        assert subprocess.check_output([root / "client"]) == b"63\n"
        target = root / "translated"
        subprocess.run([tool, "crate", source.parent, "-o", target, "--json"],
                       check=True, stdout=subprocess.PIPE)
        app = root / "app"
        (app / "src").mkdir(parents=True)
        (app / "slime.toml").write_text(
            '[package]\nname="consumer"\nversion="0.1.0"\nedition="2026"\n'
            '[dependencies]\nsample={path="../translated"}\n')
        entry = app / "src/main.slime"
        entry.write_text("use sample.client.{value}\nfn main() -> i32 { value(32i32) }\n")
        assert subprocess.check_output([os.environ["SLIME_BIN"], "run", entry,
                                        "--no-record"]).strip() == b"63"


if __name__ == "__main__":
    verify()
