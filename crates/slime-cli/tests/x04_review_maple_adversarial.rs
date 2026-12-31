//! Blind adversarial review tests for PR #525 (X04 `slime run --device` & Android JNI).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_x04_maple_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn copy_dir_skip_build(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir dst");
    for entry in fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name();
        if name == ".build" || name == "build" || name == ".gradle" {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(&name);
        if sp.is_dir() {
            copy_dir_skip_build(&sp, &dp);
        } else {
            fs::copy(&sp, &dp).expect("copy");
        }
    }
}

#[test]
fn x04_device_cli_rejects_bad_targets_missing_app_and_host_leaks() {
    let bin = slime_bin();
    let root = repo_root();

    // Invalid target name.
    let bad = Command::new(&bin)
        .args(["run", "--device", "blackberry"])
        .output()
        .expect("run");
    assert!(!bad.status.success(), "invalid --device must fail");

    // Device sub-flags without --device.
    for flag in [
        vec!["run", "--app", "apps/mobile_host"],
        vec!["run", "--udid", "ABC"],
        vec!["run", "--serial", "emu-1"],
        vec!["run", "--replay-pull", "out.slimerun"],
        vec!["run", "--dry-run"],
    ] {
        let out = Command::new(&bin).args(&flag).output().expect("run");
        assert!(!out.status.success(), "{flag:?} without --device must fail");
    }

    // Missing --app path.
    let miss = Command::new(&bin)
        .args(["run", "--device", "ios-sim", "--app", "/nonexistent/slime_x04_missing", "--dry-run"])
        .output()
        .expect("run");
    assert!(!miss.status.success(), "missing --app must fail");

    // List returns valid JSON shape.
    let list = Command::new(&bin)
        .args(["run", "--device", "list", "--json"])
        .output()
        .expect("run list");
    assert!(list.status.success(), "list failed: {}", String::from_utf8_lossy(&list.stderr));
    let list_txt = String::from_utf8_lossy(&list.stdout);
    assert!(list_txt.contains("\"tools\"") && list_txt.contains("\"devices\""), "{list_txt}");

    // Shell metacharacters stay literal in argv JSON plan (no shell execution).
    let dir = temp_dir("inj");
    let marker = dir.join("pwned");
    let inj_id = format!("DEV;touch {}", marker.display());
    let inj_pull = format!("{}/out.slimerun$(touch {})", dir.display(), marker.display());
    let plan = Command::new(&bin)
        .args([
            "run",
            "--device",
            "ios-sim",
            "--app",
            &root.join("apps/mobile_host").display().to_string(),
            "--udid",
            &inj_id,
            "--replay-pull",
            &inj_pull,
            "--dry-run",
            "--json",
        ])
        .output()
        .expect("run dry-run");
    assert!(plan.status.success(), "dry-run failed: {}", String::from_utf8_lossy(&plan.stderr));
    assert!(!marker.exists(), "shell injection executed!");
    let plan_txt = String::from_utf8_lossy(&plan.stdout);
    assert!(plan_txt.contains("\"store_check_ok\":true"), "{plan_txt}");
    assert!(plan_txt.contains("DEV;touch "), "literal udid missing: {plan_txt}");

    // Physical iOS deploy fails closed.
    let ios_blk = Command::new(&bin)
        .args([
            "run",
            "--device",
            "ios",
            "--app",
            &root.join("apps/mobile_host").display().to_string(),
        ])
        .output()
        .expect("run ios");
    assert!(!ios_blk.status.success());
    assert!(String::from_utf8_lossy(&ios_blk.stderr).contains("BLOCKED"));

    // Android deploy without adb on PATH fails closed.
    let and_blk = Command::new(&bin)
        .env("PATH", dir.display().to_string())
        .args([
            "run",
            "--device",
            "android",
            "--app",
            &root.join("apps/mobile_host").display().to_string(),
        ])
        .output()
        .expect("run android");
    assert!(!and_blk.status.success());
    assert!(String::from_utf8_lossy(&and_blk.stderr).contains("BLOCKED"));

    // Store validation catches /Users/ host-path leaks in Info.plist and AndroidManifest.xml.
    let app_copy = dir.join("mobile_host");
    copy_dir_skip_build(&root.join("apps/mobile_host"), &app_copy);
    let plist_p = app_copy.join("ios/Info.plist");
    let plist_orig = fs::read_to_string(&plist_p).expect("read plist");
    fs::write(&plist_p, format!("{plist_orig}\n<!-- /Users/alice/secret -->\n")).expect("write plist");
    let leak_ios = Command::new(&bin)
        .args(["run", "--device", "ios-sim", "--app", &app_copy.display().to_string(), "--dry-run"])
        .output()
        .expect("run leak ios");
    assert!(!leak_ios.status.success(), "Info.plist host path leak must fail");
    assert!(String::from_utf8_lossy(&leak_ios.stderr).contains("host_path_leak"));

    let man_p = app_copy.join("android/app/src/main/AndroidManifest.xml");
    let man_orig = fs::read_to_string(&man_p).expect("read manifest");
    fs::write(&man_p, format!("{man_orig}\n<!-- /Users/alice/secret -->\n")).expect("write manifest");
    let leak_and = Command::new(&bin)
        .args(["run", "--device", "android", "--app", &app_copy.display().to_string(), "--dry-run"])
        .output()
        .expect("run leak android");
    assert!(!leak_and.status.success(), "AndroidManifest host path leak must fail");
    assert!(String::from_utf8_lossy(&leak_and.stderr).contains("host_path_leak"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn x04_ios_build_script_is_self_contained_and_targets_simulator() {
    let script_path = repo_root().join("apps/mobile_host/ios/build_ios.sh");
    let src = fs::read_to_string(&script_path).expect("read build_ios.sh");
    assert!(src.contains("--emit-llvm"), "must emit LLVM IR from packages/mobile_core");
    assert!(src.contains("arm64-apple-ios17.0-simulator"), "must retarget simulator triple");
    assert!(src.contains("libmobile_core_sim.a"), "must build libmobile_core_sim.a");
    assert!(!src.contains("/Users/"), "build_ios.sh must not embed personal paths");
    let syn = Command::new("sh").arg("-n").arg(&script_path).output().expect("sh -n");
    assert!(syn.status.success(), "sh -n failed: {}", String::from_utf8_lossy(&syn.stderr));
}

#[test]
fn x04_android_jni_five_bindings_adversarial_edge_cases_xcheck_jni() {
    let root = repo_root();
    let slime = slime_bin();
    let dir = temp_dir("jni_adv");
    let c_out = dir.join("core");
    fs::create_dir_all(&c_out).expect("mkdir core");

    let b = Command::new(&slime)
        .args(["build", "packages/mobile_core", "--lib", "--release", "--target", "c", "--out"])
        .arg(&c_out)
        .current_dir(&root)
        .output()
        .expect("build mobile_core");
    assert!(b.status.success(), "build failed:\n{}", String::from_utf8_lossy(&b.stderr));

    let inc_jdk = PathBuf::from("/opt/homebrew/opt/openjdk@21/include");
    let inc_os = inc_jdk.join("darwin");
    let dylib = dir.join("libslime_mobile_host.dylib");
    let cc = Command::new("clang")
        .args([
            "-std=c11",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-shared",
            "-fPIC",
            &format!("-I{}", inc_jdk.display()),
            &format!("-I{}", inc_os.display()),
            &format!("-I{}", c_out.display()),
            &format!("-I{}", root.join("apps/mobile_host/shared").display()),
        ])
        .arg(root.join("apps/mobile_host/shared/mobile_bridge.c"))
        .arg(root.join("apps/mobile_host/android/app/src/main/cpp/mobile_jni.c"))
        .arg(c_out.join("libmobile_core.a"))
        .args(["-lm", "-o"])
        .arg(&dylib)
        .output()
        .expect("clang jni");
    assert!(
        cc.status.success(),
        "clang jni failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );

    let pkg_dir = dir.join("com/slime/mobilehost");
    fs::create_dir_all(&pkg_dir).expect("mkdir pkg");
    fs::copy(
        root.join("apps/mobile_host/android/tests/jni_host_check/com/slime/mobilehost/SlimeNative.java"),
        pkg_dir.join("SlimeNative.java"),
    )
    .expect("copy SlimeNative.java");
    let driver = r#"
package com.slime.mobilehost;
public class AdvCheck {
    public static void main(String[] args) {
        System.load(args[0]);
        // Null handle & invalid args must fail safely without crashes or JNI warnings.
        if (SlimeNative.gameSummary(0L) != null) throw new AssertionError("gameSummary(0)");
        if (SlimeNative.a11yRole(0L, new float[51], 0) != null) throw new AssertionError("a11yRole(0)");
        if (SlimeNative.hitTest(null, 0, 10f, 10f) != 0) throw new AssertionError("hitTest(null)");
        if (SlimeNative.hitTest(new float[50], 0, 10f, 10f) != 0) throw new AssertionError("hitTest(50)");
        if (SlimeNative.hitTest(new float[52], 0, 10f, 10f) != 0) throw new AssertionError("hitTest(52)");
        if (SlimeNative.hitTest(new float[51], -1, 10f, 10f) != 0) throw new AssertionError("hitTest(-1)");
        if (SlimeNative.capRequest(0L, 0) != 5) throw new AssertionError("capRequest(0L)");

        long h = SlimeNative.create(args[1]);
        if (h == 0L) throw new AssertionError("create failed");
        try {
            if (SlimeNative.a11yRole(h, null, 0) != null) throw new AssertionError("a11yRole(null)");
            if (SlimeNative.a11yRole(h, new float[50], 0) != null) throw new AssertionError("a11yRole(50)");
            if (SlimeNative.a11yRole(h, new float[51], -1) != null) throw new AssertionError("a11yRole(-1)");
            if (SlimeNative.capRequest(h, -1) != 5) throw new AssertionError("capRequest(-1)");
            if (SlimeNative.capRequest(h, 6) != 5) throw new AssertionError("capRequest(6)");

            float[] layout = SlimeNative.computeLayout(390f, 844f, 47f, 34f, 0f, 0f, 0f, 1f, 0);
            if (layout == null || layout.length != 51) throw new AssertionError("layout len");
            // NaN coordinates must not crash or match controls.
            if (SlimeNative.hitTest(layout, 0, Float.NaN, Float.NaN) != 0) throw new AssertionError("hitTest(NaN)");
            float[] nanLayout = SlimeNative.computeLayout(Float.NaN, 844f, 0f, 0f, 0f, 0f, 0f, 1f, -5);
            if (nanLayout == null || nanLayout.length != 51) throw new AssertionError("nanLayout");

            int[] g = SlimeNative.gameSummary(h);
            if (g == null || g.length != 10) throw new AssertionError("gameSummary len");
            for (int i = 0; i < 5; i++) {
                float f = Float.intBitsToFloat(g[i]);
                if (Float.isNaN(f)) throw new AssertionError("unexpected NaN in gameSummary[" + i + "]");
            }
            int[] role = SlimeNative.a11yRole(h, layout, 1);
            if (role == null || role.length != 7) throw new AssertionError("a11yRole len");
        } finally {
            SlimeNative.destroy(h);
        }
        System.out.println("X04_JNI_ADV_OK");
    }
}
"#;
    fs::write(pkg_dir.join("AdvCheck.java"), driver).expect("write AdvCheck.java");

    let jc = Command::new("/opt/homebrew/opt/openjdk@21/bin/javac")
        .arg("-d")
        .arg(&dir)
        .arg(pkg_dir.join("SlimeNative.java"))
        .arg(pkg_dir.join("AdvCheck.java"))
        .output()
        .expect("javac");
    assert!(jc.status.success(), "javac failed:\n{}", String::from_utf8_lossy(&jc.stderr));

    let state_dir = dir.join("state");
    fs::create_dir_all(&state_dir).expect("mkdir state");
    let jr = Command::new("/opt/homebrew/opt/openjdk@21/bin/java")
        .args(["-Xcheck:jni", &format!("-Djava.library.path={}", dir.display()), "-cp"])
        .arg(&dir)
        .arg("com.slime.mobilehost.AdvCheck")
        .arg(&dylib)
        .arg(&state_dir)
        .output()
        .expect("java");
    let _ = fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&jr.stdout);
    let stderr = String::from_utf8_lossy(&jr.stderr);
    assert!(jr.status.success(), "java failed: stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("X04_JNI_ADV_OK"), "{stdout}");
    assert!(!stderr.contains("WARNING"), "JNI warnings: {stderr}");
}
