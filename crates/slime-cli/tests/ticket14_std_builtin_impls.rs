//! Verifies Ticket 14: `std/` built-in inherent `impl` methods work transparently
//! across `vm`, `jit`, and `native`, while user code (even inside `mod std`) is
//! rejected with `E0316`.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn user_cannot_define_inherent_impl_on_builtin_types() {
    let cases = [
        ("option", "impl<T> Option<T> { fn evil(self) -> bool { true } }\nfn main() {}\n"),
        ("result", "impl<T, E> Result<T, E> { fn evil(self) -> bool { true } }\nfn main() {}\n"),
        ("vec", "impl<T> Vec<T> { fn evil(self) -> bool { true } }\nfn main() {}\n"),
        ("string", "impl String { fn evil(self) -> bool { true } }\nfn main() {}\n"),
        ("str", "impl str { fn evil(self) -> bool { true } }\nfn main() {}\n"),
        ("mod_std", "mod std { impl<T> Option<T> { fn evil(self) -> bool { true } } }\nfn main() {}\n"),
    ];
    let dir = std::env::temp_dir().join("slime_t14_neg");
    let _ = fs::create_dir_all(&dir);
    for (name, src) in cases {
        let path = dir.join(format!("{name}.slime"));
        fs::write(&path, src).expect("write negative test");
        let out = Command::new(slime_bin())
            .args(["check"])
            .arg(&path)
            .output()
            .expect("run slime check");
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && (stderr.contains("E0316") || stdout.contains("E0316")),
            "case {name} should fail with E0316, got status={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
            out.status.code()
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn std_builtin_methods_work_on_vm_jit_and_native() {
    let src = r#"
fn main() -> i32 {
    // Option<T>
    let a: Option<i32> = Some(10)
    let b: Option<i32> = None
    assert a.map(|x| x + 5) == Some(15)
    assert b.map(|x| x + 5) == None
    assert a.and_then(|x| if x > 5 { Some(x * 2) } else { None }) == Some(20)
    assert b.and_then(|x| Some(x * 2)) == None
    assert a.unwrap_or_else(|| 99) == 10
    assert b.unwrap_or_else(|| 99) == 99
    assert a.filter(|x| x > 5) == Some(10)
    assert a.filter(|x| x > 20) == None
    assert b.or(Some(7)) == Some(7)
    assert a.or_else(|| Some(7)) == Some(10)
    assert b.or_else(|| Some(7)) == Some(7)
    assert a.ok_or(1).unwrap() == 10
    assert b.ok_or_else(|| 42).err() == Some(42)

    // Non-Copy Option<String>
    let sopt: Option<String> = Some(String.from("slime"))
    assert sopt.map(|s| s.len()) == Some(5usize)

    // Result<T, E>
    let good: Result<i32, i32> = Ok(12)
    let bad: Result<i32, i32> = Err(5)
    assert good.map(|x| x + 3).ok() == Some(15)
    assert bad.map(|x| x + 3).ok() == None
    assert bad.map_err(|e| e * 10).err() == Some(50)
    assert good.map_err(|e| e * 10).err() == None
    assert good.and_then(|x| Ok(x - 2)).ok() == Some(10)
    assert bad.and_then(|x| Ok(x)).err() == Some(5)
    assert good.unwrap_or_else(|e| e + 100) == 12
    assert bad.unwrap_or_else(|e| e + 100) == 105

    // Vec<T>
    let mut v: Vec<i32> = Vec.new()
    v.push(1)
    v.push(3)
    v.insert(1usize, 2)
    assert v.len() == 3usize && v[0] == 1 && v[1] == 2 && v[2] == 3
    let mut extra: Vec<i32> = Vec.new()
    extra.push(4)
    extra.push(5)
    v.extend(take extra)
    assert v.len() == 5usize && v[4] == 5
    v.reverse()
    assert v[0] == 5 && v[4] == 1
    let mid = v.drain(1usize, 3usize)
    assert mid.len() == 2usize && mid[0] == 4 && mid[1] == 3
    v.truncate(2usize)
    assert v.len() == 2usize && v[0] == 5 && v[1] == 2

    // String & str (including Option<str> == Some(...))
    assert "hello world".strip_prefix("hello ") == Some("world")
    assert "hello world".strip_prefix("bye") == None
    assert "file.slime".strip_suffix(".slime") == Some("file")
    assert "file.slime".strip_suffix(".rs") == None
    let parts = "  one\ttwo\nthree  ".split_whitespace()
    assert parts.len() == 3usize
    assert parts[0].as_str() == "one"
    assert parts[1].as_str() == "two"
    assert parts[2].as_str() == "three"
    assert "AbC!".to_lowercase().as_str() == "abc!"
    assert "aBc!".to_uppercase().as_str() == "ABC!"
    assert "ha".repeat(3usize).as_str() == "hahaha"
    let owned = String.from("Slime")
    assert owned.to_uppercase().as_str() == "SLIME"
    assert owned.strip_prefix("Sl") == Some("ime")
    let mut num = String.new()
    num.push_u64_dec(0u64)
    num.push_str(":")
    num.push_u64_dec(1234567890u64)
    assert num.as_str() == "0:1234567890"
    0
}
"#;
    let path = std::env::temp_dir().join("slime_t14_pos.slime");
    fs::write(&path, src).expect("write positive test");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend={backend} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_file(&path);
}
