//! Independent cross-package adversarial tests for S01 (`s01-reviewer`).

use std::fs;
use std::path::PathBuf;

use slime_pkg::{compile_package, CompilePkgOptions};

fn make_pkg(case: &str, dep_src: &str, client_src: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "slime_s01_review_{case}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    for (name, source, deps, trusted) in [
        ("dep", dep_src, "", "trusted = true\n"),
        (
            "client",
            client_src,
            "[dependencies.dep]\npath = \"../dep\"\nallow_trusted = true",
            "",
        ),
    ] {
        let root = base.join(name);
        fs::create_dir_all(root.join("src")).expect("create pkg dir");
        fs::write(
            root.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\n{trusted}{deps}\n"),
        )
        .expect("write slime.toml");
        fs::write(root.join("src/lib.slime"), source).expect("write lib.slime");
    }
    base.join("client")
}

#[test]
fn cross_package_nested_structs_reject_and_name_blocking_field() {
    let dep = r#"
pub struct Leaf { pub ok: i32, pub blocker: Ptr<i32> }
pub struct Mid { pub pad: i32, pub inner: Leaf }
pub struct Top { pub tag: i32, pub mid: Mid }
pub view struct Packet { pub id: i32, pub text: str }
pub fn relay<T>(ch: Chan<T>, take val: T) -> bool {
    ch.send(take val)
}
pub fn share_text(s: str) -> usize {
    let mut n = 0usize
    tasks {
        spawn { let _k = s.len() }
    }
    n = s.len()
    n
}
"#;

    let bad_nested = r#"
use dep.{Top, relay}
pub fn bad(ch: Chan<Top>, take top: Top) -> bool {
    relay(ch, take top)
}
"#;
    let err = compile_package(&make_pkg("nested_ptr", dep, bad_nested), &CompilePkgOptions::default())
        .expect_err("nested Ptr<i32> relayed across packages must be rejected");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("E0425") && msg.contains("mid") && msg.contains("inner") && msg.contains("blocker"),
        "expected E0425 naming mid/inner/blocker, got: {msg}"
    );

    let bad_view = r#"
use dep.{Packet, relay}
pub fn bad(ch: Chan<Packet>, p: Packet) -> bool {
    relay(ch, p)
}
"#;
    let err2 = compile_package(&make_pkg("nested_view", dep, bad_view), &CompilePkgOptions::default())
        .expect_err("view struct relayed across packages must be rejected");
    let msg2 = format!("{err2:?}");
    assert!(
        msg2.contains("E0425") && msg2.contains("text"),
        "expected E0425 naming `text`, got: {msg2}"
    );

    let legal = r#"
use dep.{share_text}
pub fn ok(s: str) -> usize {
    share_text(s)
}
"#;
    let ok_res = compile_package(&make_pkg("legal_borrow", dep, legal), &CompilePkgOptions::default());
    assert!(ok_res.is_ok(), "legal cross-package scoped borrow failed: {ok_res:?}");
}
