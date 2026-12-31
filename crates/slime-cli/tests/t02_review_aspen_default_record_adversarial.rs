//! Independent blind adversarial test for T02 default-on flight recording on native builds.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_t02_rev_aspen_{tag}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn t02_default_record_on_effectful_erased_on_pure_and_opt_out() {
    let dir = temp_dir("modes");
    let eff = dir.join("eff.slime");
    let pure = dir.join("pure.slime");
    fs::write(
        &eff,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    0i32\n}\n",
    )
    .expect("write eff");
    fs::write(&pure, "pub fn main() -> i32 { 7i32 }\n").expect("write pure");
    let eff_s = eff.to_str().expect("eff utf8");
    let pure_s = pure.to_str().expect("pure utf8");

    // 1. Effectful native build WITHOUT --record => defaults ON ("record":true)
    let out_eff_def = dir.join("out_eff_def");
    let eff_def = Command::new(slime_bin())
        .args([
            "build",
            eff_s,
            "--target",
            "native",
            "--json",
            "--out",
            out_eff_def.to_str().expect("out_eff_def utf8"),
        ])
        .output()
        .expect("run eff default");
    assert!(
        eff_def.status.success(),
        "eff default failed: {}",
        String::from_utf8_lossy(&eff_def.stderr)
    );
    let eff_def_j = String::from_utf8_lossy(&eff_def.stdout);
    assert!(
        eff_def_j.contains("\"record\":true"),
        "expected default record=true on effectful native: {eff_def_j}"
    );

    // 2. Effectful native build WITH --no-record => disabled (no "record":true)
    let out_eff_off = dir.join("out_eff_off");
    let eff_off = Command::new(slime_bin())
        .args([
            "build",
            eff_s,
            "--target",
            "native",
            "--no-record",
            "--json",
            "--out",
            out_eff_off.to_str().expect("out_eff_off utf8"),
        ])
        .output()
        .expect("run eff --no-record");
    assert!(
        eff_off.status.success(),
        "eff --no-record failed: {}",
        String::from_utf8_lossy(&eff_off.stderr)
    );
    assert!(!String::from_utf8_lossy(&eff_off.stdout).contains("\"record\":true"));

    // 3. Effectful native build WITH --record=off => disabled
    let out_eff_eq_off = dir.join("out_eff_eq_off");
    let eff_eq_off = Command::new(slime_bin())
        .args([
            "build",
            eff_s,
            "--target",
            "native",
            "--record=off",
            "--json",
            "--out",
            out_eff_eq_off.to_str().expect("out_eff_eq_off utf8"),
        ])
        .output()
        .expect("run eff --record=off");
    assert!(
        eff_eq_off.status.success(),
        "eff --record=off failed: {}",
        String::from_utf8_lossy(&eff_eq_off.stderr)
    );
    assert!(!String::from_utf8_lossy(&eff_eq_off.stdout).contains("\"record\":true"));

    // 4. Pure native release build WITHOUT --record => erased (+0 B vs --no-record, no "record":true)
    let out_pure_def = dir.join("out_pure_def");
    let out_pure_off = dir.join("out_pure_off");
    let pure_def = Command::new(slime_bin())
        .args([
            "build",
            pure_s,
            "--target",
            "native",
            "--release",
            "--json",
            "--out",
            out_pure_def.to_str().expect("out_pure_def utf8"),
        ])
        .output()
        .expect("run pure default");
    let pure_off = Command::new(slime_bin())
        .args([
            "build",
            pure_s,
            "--target",
            "native",
            "--release",
            "--no-record",
            "--json",
            "--out",
            out_pure_off.to_str().expect("out_pure_off utf8"),
        ])
        .output()
        .expect("run pure --no-record");
    assert!(pure_def.status.success() && pure_off.status.success());
    assert!(!String::from_utf8_lossy(&pure_def.stdout).contains("\"record\":true"));
    let sz_def = fs::metadata(out_pure_def.join("pure"))
        .expect("stat pure def")
        .len();
    let sz_off = fs::metadata(out_pure_off.join("pure"))
        .expect("stat pure off")
        .len();
    assert_eq!(sz_def, sz_off, "pure native release must stay +0 B vs --no-record");

    // 5. Explicit --record / --record=on on non-native (--target web) MUST fail closed
    for flag in ["--record", "--record=on"] {
        let bad_web = dir.join("bad_web");
        let bad = Command::new(slime_bin())
            .args([
                "build",
                eff_s,
                "--target",
                "web",
                flag,
                "--out",
                bad_web.to_str().expect("bad_web utf8"),
            ])
            .output()
            .expect("run bad web");
        assert!(!bad.status.success(), "expected {flag} --target web to fail closed");
    }

    // 6. Invalid --record=bogus MUST fail closed
    let bad_rec = dir.join("bad_rec");
    let bogus = Command::new(slime_bin())
        .args([
            "build",
            eff_s,
            "--target",
            "native",
            "--record=bogus",
            "--out",
            bad_rec.to_str().expect("bad_rec utf8"),
        ])
        .output()
        .expect("run bogus record");
    assert!(!bogus.status.success(), "expected --record=bogus to fail closed");

    let _ = fs::remove_dir_all(&dir);
}
