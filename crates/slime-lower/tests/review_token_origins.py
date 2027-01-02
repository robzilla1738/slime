"""Independent checks for a borrowed enum and user-defined with_capacity."""
from pathlib import Path
import subprocess
import sys
import tempfile

CLIENT = """
enum Token { Name(String), Empty }
fn word(token: Token) -> str {
    match token { .Name(text) => text.as_str(), .Empty => "untitled" }
}
view struct Label { title: str, count: usize }
impl Label {
    fn with_capacity(text: str) -> Label {
        Label { title: text, count: 0usize }
    }
}
fn visit(mut label: Label) { label.count += label.title.len() }

fn main() -> i32 {
    let pair = Token.Name(String.from("reed"))
    let mut label = Label.with_capacity(word(pair))
    visit(mut label)
    let title = label.title
    visit(mut label)
    if title != "reed" || label.count != 8usize { return 1 }
    let label2 = Label.with_capacity(word(Token.Empty))
    if label2.title != "untitled" { return 2 }
    0
}
"""


def check(slime, folder):
    source = folder / "borrow.slime"
    source.write_text(CLIENT)
    for backend in ("vm", "jit", "tiered"):
        result = subprocess.run([slime, "run", source, "--no-record", "--backend", backend],
                                capture_output=True, text=True)
        assert result.returncode == 0 and result.stdout.strip() == "0", result
    for challenge in (
        "fn expose(take token: Token) -> str { word(token) }",
        "fn expose() -> str { let t = Token.Name(String.from(\"local\"))\n word(t) }",
        "fn expose() -> Label { Label.with_capacity(String.from(\"short\").as_str()) }",
    ):
        source.write_text(CLIENT + challenge)
        result = subprocess.run([slime, "check", source], capture_output=True, text=True)
        assert result.returncode == 1 and "E0409" in result.stderr, result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
