//! Independent blind adversarial tests for `slime expand` CLI and target-width `slime check`.

use std::process::Command;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_l08_cli_rev_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn adv_cli_expand_standalone_fmt_check_run_and_reorder_sizes() {
    let dir = temp_dir("expand_ok");
    let src_a = dir.join("a.slime");
    let src_b = dir.join("b.slime");
    let out_a = dir.join("a_expanded.slime");

    let common_derive = r#"
derive fn field_count_fn(info: TypeInfo) -> Items {
    let mut out = items_new()
    out.items.push(item_const("{info.name}_FIELDS", true, "usize", "{info.fields.len()}usize", ""))
    out
}
"#;
    let body_a = format!(
        "{common_derive}\n@derive(field_count_fn)\nstruct First {{ a: i32, b: i32 }}\nstruct Unrelated1 {{ x: i32 }}\nstruct Unrelated2 {{ y: f64 }}\npub fn main() {{ if First_FIELDS != 2usize {{ assert(false) }} }}\n"
    );
    let body_b = format!(
        "struct Unrelated2 {{ y: f64 }}\nstruct Unrelated1 {{ x: i32 }}\n{common_derive}\n@derive(field_count_fn)\nstruct First {{ a: i32, b: i32 }}\npub fn main() {{ if First_FIELDS != 2usize {{ assert(false) }} }}\n"
    );
    std::fs::write(&src_a, &body_a).expect("review test");
    std::fs::write(&src_b, &body_b).expect("review test");

    let exp_a = Command::new(slime_bin())
        .args(["expand", src_a.to_str().expect("review test"), "--json", "--out", out_a.to_str().expect("review test")])
        .output()
        .expect("review test");
    assert!(exp_a.status.success(), "expand a failed: {}", String::from_utf8_lossy(&exp_a.stderr));
    let json_a = String::from_utf8_lossy(&exp_a.stdout);
    assert!(json_a.contains("\"expanded\":true"), "json a: {json_a}");
    assert!(json_a.contains("\"origins\":[{"), "origins missing: {json_a}");

    let exp_b = Command::new(slime_bin())
        .args(["expand", src_b.to_str().expect("review test"), "--json"])
        .output()
        .expect("review test");
    assert!(exp_b.status.success(), "expand b failed: {}", String::from_utf8_lossy(&exp_b.stderr));
    let json_b = String::from_utf8_lossy(&exp_b.stdout);
    // Extract cache_key from both JSON blobs: reordering unrelated structs must keep cache_key identical!
    let extract_key = |j: &str| -> String {
        let idx = j.find("\"cache_key\":\"").expect("cache_key present") + 13;
        let end = j[idx..].find('"').expect("review test") + idx;
        j[idx..end].to_owned()
    };
    assert_eq!(
        extract_key(&json_a),
        extract_key(&json_b),
        "reordering unrelated structs altered derive cache_key"
    );

    // Expanded standalone file must format cleanly, check cleanly, and run cleanly.
    let fmt = Command::new(slime_bin())
        .args(["fmt", "--check", out_a.to_str().expect("review test")])
        .output()
        .expect("review test");
    assert!(fmt.status.success(), "fmt --check failed:\n{}", String::from_utf8_lossy(&fmt.stderr));

    let chk = Command::new(slime_bin())
        .args(["check", out_a.to_str().expect("review test")])
        .output()
        .expect("review test");
    assert!(chk.status.success(), "check failed:\n{}", String::from_utf8_lossy(&chk.stderr));

    let run = Command::new(slime_bin())
        .args(["run", out_a.to_str().expect("review test")])
        .output()
        .expect("review test");
    assert!(run.status.success(), "run failed:\n{}", String::from_utf8_lossy(&run.stderr));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn adv_cli_expand_target_web_usize_overflow_refused() {
    let dir = temp_dir("web_usize");
    let src = dir.join("big.slime");
    std::fs::write(
        &src,
        "pub fn main() -> usize { comptime { 4000000000usize + 500000000usize } }\n",
    )
    .expect("review test");
    let web = Command::new(slime_bin())
        .args(["build", src.to_str().expect("review test"), "--target", "web", "--out", dir.join("out_w").to_str().expect("review test")])
        .output()
        .expect("review test");
    assert!(
        !web.status.success(),
        "building 4.5B comptime usize for --target web must fail"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn adv_cli_expand_space_in_derive_attr() {
    let dir = temp_dir("space_attr");
    let src = dir.join("sp.slime");
    std::fs::write(
        &src,
        r#"derive fn emit_one(info: TypeInfo) -> Items {
    let mut out = items_new()
    out.items.push(item_const("ONE_VAL", true, "i32", "1i32", ""))
    out
}

@derive (emit_one)
struct S { x: i32 }

pub fn main() -> i32 { ONE_VAL }
"#,
    )
    .expect("review test");
    let out = Command::new(slime_bin())
        .args(["expand", src.to_str().expect("review test"), "--json"])
        .output()
        .expect("review test");
    assert!(out.status.success(), "expand failed: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\"expanded\":true") && stdout.contains("ONE_VAL"),
        "`@derive (emit_one)` was silently skipped by `slime expand`:\n{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
