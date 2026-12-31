//! Focused CLI contract tests for `slime run --device` (X04).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn mobile_host_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/mobile_host")
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir");
    for entry in fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name();
        if name == ".build" || name == "build" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy file");
        }
    }
}

#[test]
fn run_device_list_and_dry_run_plans() {
    let list = Command::new(slime_bin())
        .args(["run", "--device", "list", "--json"])
        .output()
        .expect("run --device list");
    assert!(
        list.status.success(),
        "list failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list_out = String::from_utf8(list.stdout).expect("utf8");
    assert!(list_out.contains("\"tools\""), "{list_out}");
    assert!(list_out.contains("\"ios_sim\""), "{list_out}");

    let app = mobile_host_dir();
    let ios_plan = Command::new(slime_bin())
        .args(["run", "--device", "ios-sim", "--app"])
        .arg(&app)
        .args(["--dry-run", "--json"])
        .output()
        .expect("ios-sim dry-run");
    assert!(
        ios_plan.status.success(),
        "ios-sim dry-run failed: {}",
        String::from_utf8_lossy(&ios_plan.stderr)
    );
    let ios_out = String::from_utf8(ios_plan.stdout).expect("utf8");
    assert!(ios_out.contains("\"store_check_ok\":true"), "{ios_out}");
    assert!(ios_out.contains("--ios-sim"), "{ios_out}");

    let and_plan = Command::new(slime_bin())
        .args(["run", "--device", "android", "--app"])
        .arg(&app)
        .args([
            "--serial",
            "emu-5554",
            "--replay-pull",
            "crash.slimerun",
            "--dry-run",
            "--json",
        ])
        .output()
        .expect("android dry-run");
    assert!(
        and_plan.status.success(),
        "android dry-run failed: {}",
        String::from_utf8_lossy(&and_plan.stderr)
    );
    let and_out = String::from_utf8(and_plan.stdout).expect("utf8");
    assert!(and_out.contains("\"store_check_ok\":true"), "{and_out}");
    assert!(and_out.contains("\"stdout_redirects\":{\"3\":\"crash.slimerun\"}"), "{and_out}");
}

#[test]
fn run_device_rejects_invalid_targets_and_store_violations() {
    let bad_target = Command::new(slime_bin())
        .args(["run", "--device", "blackberry"])
        .output()
        .expect("bad target");
    assert_eq!(bad_target.status.code(), Some(2));

    let orphan_flag = Command::new(slime_bin())
        .args(["run", "app.slime", "--dry-run"])
        .output()
        .expect("orphan flag");
    assert_eq!(orphan_flag.status.code(), Some(2));

    let tmp = std::env::temp_dir().join(format!("slime_x04_store_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    copy_dir_recursive(&mobile_host_dir(), &tmp);

    // Inject unexpected INTERNET permission on Android.
    let manifest = tmp.join("android/app/src/main/AndroidManifest.xml");
    let mtxt = fs::read_to_string(&manifest).expect("read manifest");
    fs::write(
        &manifest,
        mtxt.replace(
            "android.permission.CAMERA",
            "android.permission.INTERNET\" />\n    <uses-permission android:name=\"android.permission.CAMERA",
        ),
    )
    .expect("write manifest");
    let and_fail = Command::new(slime_bin())
        .args(["run", "--device", "android", "--app"])
        .arg(&tmp)
        .args(["--dry-run"])
        .output()
        .expect("android store fail");
    assert_eq!(and_fail.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&and_fail.stderr).contains("unexpected_internet"),
        "{}",
        String::from_utf8_lossy(&and_fail.stderr)
    );

    // Remove NSCameraUsageDescription on iOS.
    let plist = tmp.join("ios/Info.plist");
    let ptxt = fs::read_to_string(&plist).expect("read plist");
    fs::write(&plist, ptxt.replace("NSCameraUsageDescription", "REMOVED_KEY"))
        .expect("write plist");
    let ios_fail = Command::new(slime_bin())
        .args(["run", "--device", "ios-sim", "--app"])
        .arg(&tmp)
        .args(["--dry-run"])
        .output()
        .expect("ios store fail");
    assert_eq!(ios_fail.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&ios_fail.stderr).contains("missing_NSCameraUsageDescription"),
        "{}",
        String::from_utf8_lossy(&ios_fail.stderr)
    );

    let _ = fs::remove_dir_all(&tmp);
}
