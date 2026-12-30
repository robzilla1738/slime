//! L06 proof: a generic pure callback (including an effect-row type parameter `<E>`)
//! adds zero capability imports to the package Trust Card.

use std::fs;
use std::path::PathBuf;

use slime_pkg::{compute_trust_card_from_dir, TargetKind};

fn temp_pkg(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_l06_pkg_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn generic_pure_callback_with_effect_param_adds_zero_capability_import() {
    let dir = temp_pkg("pure_cb");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"pure_cb\"\nversion = \"0.1.0\"\n",
    )
    .expect("write manifest");
    fs::write(
        dir.join("lib.slime"),
        r#"
pub fn apply<T, E>(cb: fn(T) -> T uses { E }, x: T) -> T uses { E } {
    cb(x)
}

fn inc(x: i32) -> i32 { x + 1 }

pub fn run() -> i32 {
    apply(inc, 41)
}
"#,
    )
    .expect("write lib.slime");

    let card = compute_trust_card_from_dir(&dir, TargetKind::Native).expect("trust card");
    assert!(
        card.direct_capabilities.is_empty(),
        "effect param E must not appear as a capability import: {:?}",
        card.direct_capabilities
    );
    assert!(
        card.transitive_capabilities.is_empty(),
        "generic pure callback must add zero transitive capabilities: {:?}",
        card.transitive_capabilities
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn concrete_capability_still_appears_in_trust_card() {
    let dir = temp_pkg("clock_cap");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"clock_cap\"\nversion = \"0.1.0\"\n",
    )
    .expect("write manifest");
    fs::write(
        dir.join("lib.slime"),
        r#"
pub fn read_dt() -> f32 uses { Clock } {
    Clock.delta_secs()
}
"#,
    )
    .expect("write lib.slime");

    let card = compute_trust_card_from_dir(&dir, TargetKind::Native).expect("trust card");
    assert_eq!(card.direct_capabilities, vec!["Clock".to_owned()]);
    assert_eq!(card.transitive_capabilities, vec!["Clock".to_owned()]);
    let _ = fs::remove_dir_all(&dir);
}
