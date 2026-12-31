//! Independent blind adversarial tests for X03 (`slime package` R2).

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_x03_adv_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create adversarial test directory");
    dir
}

#[cfg(target_os = "linux")]
fn find_cc() -> Option<&'static str> {
    ["clang", "cc", "gcc"].into_iter().find(|&cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

#[test]
fn long_app_ids_sharing_48_char_prefix_stay_isolated_in_appdir() -> Result<(), Box<dyn Error>> {
    let work = temp_dir("long_ids");
    let src = work.join("main.slime");
    fs::write(&src, "pub fn main() -> i32 { 0 }\n")?;
    let bin = work.join("app_bin");
    fs::write(&bin, b"#!/bin/sh\nexit 0\n")?;
    let id_a = format!("dev.slime.{}.notes", "a".repeat(40));
    let id_b = format!("dev.slime.{}.dispatch", "a".repeat(40));

    let out_a = work.join("out_a");
    let out_b = work.join("out_b");
    for (id, name, out) in [(&id_a, "Alpha", &out_a), (&id_b, "Beta", &out_b)] {
        let run = Command::new(slime_bin())
            .args([
                "package",
                src.to_str().ok_or("utf8")?,
                "--binary",
                bin.to_str().ok_or("utf8")?,
                "--name",
                name,
                "--id",
                id,
                "--version",
                "0.1.0",
                "--format",
                "appdir",
                "--out",
                out.to_str().ok_or("utf8")?,
            ])
            .output()?;
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    }
    let apprun_a = fs::read_to_string(out_a.join("alpha.AppDir/AppRun"))?;
    let apprun_b = fs::read_to_string(out_b.join("beta.AppDir/AppRun"))?;
    let extract_id = |s: &str| -> String {
        s.lines()
            .find_map(|l| l.strip_prefix("export SLIME_DESKTOP_APP_ID=\"")?.strip_suffix('"'))
            .unwrap_or("")
            .to_owned()
    };
    let state_a = extract_id(&apprun_a);
    let state_b = extract_id(&apprun_b);
    assert!(!state_a.is_empty() && !state_b.is_empty());
    assert!(state_a.len() <= 48 && state_b.len() <= 48);
    assert_ne!(state_a, state_b, "long app IDs collided: {state_a}");
    let _ = fs::remove_dir_all(&work);
    Ok(())
}

#[test]
fn package_rejects_traversal_and_control_injection_inputs() -> Result<(), Box<dyn Error>> {
    let work = temp_dir("bad_inputs");
    let src = work.join("main.slime");
    fs::write(&src, "pub fn main() -> i32 { 0 }\n")?;
    let bin = work.join("app_bin");
    fs::write(&bin, b"#!/bin/sh\nexit 0\n")?;
    for extra in [
        vec!["--id", "dev.slime..notes"],
        vec!["--id", "-leading"],
        vec!["--version", "0.1.0\nDepends: evil"],
        vec!["--include", "/nonexistent/libharfbuzz.so.0"],
    ] {
        let mut args = vec![
            "package",
            src.to_str().ok_or("utf8")?,
            "--binary",
            bin.to_str().ok_or("utf8")?,
            "--format",
            "deb",
        ];
        args.extend(extra.iter().copied());
        let out = Command::new(slime_bin()).args(&args).output()?;
        assert!(!out.status.success(), "expected failure for {extra:?}");
    }
    let _ = fs::remove_dir_all(&work);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn linux_elf_cyclic_deps_rpath_precedence_debug_split_and_objcopy_fail_closed() -> Result<(), Box<dyn Error>> {
    let Some(cc) = find_cc() else {
        return Ok(());
    };
    let work = temp_dir("linux_elf");
    let libs_dir = work.join("libs");
    let decoy_dir = work.join("decoy");
    let sys_like_out = work.join("out_rpath");
    fs::create_dir_all(&libs_dir)?;
    fs::create_dir_all(&decoy_dir)?;

    // Build cyclic libs (libcyc_a <-> libcyc_b) + transitive leaf with debug info (-g).
    fs::write(work.join("leaf.c"), "int leaf_val(void) { return 9; }\n")?;
    fs::write(work.join("decoy_leaf.c"), "int leaf_val(void) { return 1; }\n")?;
    fs::write(work.join("mid.c"), "int leaf_val(void); int cyc_b(void); int mid_val(void) { return leaf_val() + cyc_b(); }\n")?;
    fs::write(work.join("cyc_b.c"), "int cyc_a_helper(void); int cyc_b(void) { return cyc_a_helper(); }\n")?;
    fs::write(work.join("cyc_a.c"), "int cyc_a_helper(void) { return 3; } int cyc_b(void); int cyc_a(void) { return cyc_b(); }\n")?;
    fs::write(work.join("main.c"), "int mid_val(void); int main(void) { return mid_val() != 12; }\n")?;

    let leaf_so = libs_dir.join("libleaf.so.0");
    let decoy_so = decoy_dir.join("libleaf.so.0");
    let cyc_b_so = libs_dir.join("libcycb.so.0");
    let cyc_a_so = libs_dir.join("libcyca.so.0");
    let mid_so = libs_dir.join("libmid.so.0");
    let exe = work.join("cyc_app");

    let sh_ok = |cmd: &mut Command| -> Result<(), Box<dyn Error>> {
        let out = cmd.output()?;
        assert!(out.status.success(), "cmd failed: {cmd:?}\n{}", String::from_utf8_lossy(&out.stderr));
        Ok(())
    };
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libleaf.so.0"]).arg(work.join("leaf.c")).arg("-o").arg(&leaf_so))?;
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libleaf.so.0"]).arg(work.join("decoy_leaf.c")).arg("-o").arg(&decoy_so))?;
    fs::write(libs_dir.join("libleaf.so.0.LICENSE"), "REAL_LEAF_LICENSE")?;
    fs::write(decoy_dir.join("libleaf.so.0.LICENSE"), "DECOY_LEAF_LICENSE")?;

    // Cyclic link via -Wl,--allow-shlib-undefined.
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libcyca.so.0", "-Wl,--allow-shlib-undefined"]).arg(work.join("cyc_a.c")).arg("-o").arg(&cyc_a_so))?;
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libcycb.so.0", "-Wl,--no-as-needed", "-L", libs_dir.to_str().ok_or("utf8")?, "-l:libcyca.so.0"]).arg(work.join("cyc_b.c")).arg("-o").arg(&cyc_b_so))?;
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libcyca.so.0", "-Wl,--no-as-needed", "-L", libs_dir.to_str().ok_or("utf8")?, "-l:libcycb.so.0"]).arg(work.join("cyc_a.c")).arg("-o").arg(&cyc_a_so))?;
    fs::write(libs_dir.join("libcyca.so.0.LICENSE"), "CYC_A_LICENSE")?;
    fs::write(libs_dir.join("libcycb.so.0.LICENSE"), "CYC_B_LICENSE")?;

    // mid_so has NO RPATH or RUNPATH of its own; exe has DT_RPATH ($ORIGIN/libs) beating LD_LIBRARY_PATH decoy.
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libmid.so.0", "-Wl,--no-as-needed", "-L", libs_dir.to_str().ok_or("utf8")?, "-l:libleaf.so.0", "-l:libcycb.so.0"]).arg(work.join("mid.c")).arg("-o").arg(&mid_so))?;
    fs::write(libs_dir.join("libmid.so.0.LICENSE"), "MID_LICENSE")?;
    let rpath_link_flag = format!("-Wl,-rpath-link,{}", libs_dir.display());
    sh_ok(Command::new(cc).args(["-g", "-Wl,--disable-new-dtags", "-Wl,-rpath,$ORIGIN/libs", &rpath_link_flag, "-Wl,--no-as-needed", "-L", libs_dir.to_str().ok_or("utf8")?, "-l:libmid.so.0"]).arg(work.join("main.c")).arg("-o").arg(&exe))?;

    let src_dir = work.join("proj");
    fs::create_dir_all(&src_dir)?;
    fs::write(src_dir.join("slime.toml"), "[package]\nname = \"cyc_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n")?;
    fs::write(src_dir.join("main.slime"), "pub fn main() -> i32 { 0 }\n")?;

    // 1. Fail-closed control: missing objcopy/llvm-objcopy on PATH must reject unstripped ELF.
    let empty_path_dir = work.join("empty_bin");
    fs::create_dir_all(&empty_path_dir)?;
    // Symlink only objdump so dependency resolution succeeds while objcopy is absent.
    for cand in ["llvm-objdump", "objdump"] {
        if let Ok(out) = Command::new("which").arg(cand).output() {
            if out.status.success() {
                let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
                let _ = std::os::unix::fs::symlink(p, empty_path_dir.join(cand));
                break;
            }
        }
    }
    if empty_path_dir.read_dir()?.next().is_some() {
        let no_objcopy = Command::new(slime_bin())
            .env("PATH", &empty_path_dir)
            .env("LD_LIBRARY_PATH", &decoy_dir)
            .args([
                "package",
                src_dir.to_str().ok_or("utf8")?,
                "--binary",
                exe.to_str().ok_or("utf8")?,
                "--name",
                "CycApp",
                "--id",
                "dev.slime.cycapp",
                "--format",
                "deb",
                "--out",
                work.join("out_no_objcopy").to_str().ok_or("utf8")?,
            ])
            .output()?;
        assert!(!no_objcopy.status.success(), "expected failure without objcopy");
        assert!(
            String::from_utf8_lossy(&no_objcopy.stderr).contains("objcopy"),
            "unexpected stderr: {}",
            String::from_utf8_lossy(&no_objcopy.stderr)
        );
    }

    // 2. Full package with LD_LIBRARY_PATH decoy: DT_RPATH inheritance must beat decoy,
    // cyclic deps must terminate cleanly, and all .debug_* sections must be stripped from exe + .so.
    let pkg = Command::new(slime_bin())
        .env("LD_LIBRARY_PATH", &decoy_dir)
        .args([
            "package",
            src_dir.to_str().ok_or("utf8")?,
            "--binary",
            exe.to_str().ok_or("utf8")?,
            "--name",
            "CycApp",
            "--id",
            "dev.slime.cycapp",
            "--format",
            "deb,appdir",
            "--out",
            sys_like_out.to_str().ok_or("utf8")?,
        ])
        .output()?;
    assert!(pkg.status.success(), "{}", String::from_utf8_lossy(&pkg.stderr));

    let appdir = sys_like_out.join("cycapp.AppDir");
    for lib in ["libmid.so.0", "libleaf.so.0", "libcyca.so.0", "libcycb.so.0"] {
        assert!(appdir.join("usr/lib").join(lib).is_file(), "missing bundled {lib}");
    }
    let notice = fs::read_to_string(appdir.join("usr/share/doc/cycapp/copyright"))?;
    assert!(notice.contains("REAL_LEAF_LICENSE"), "{notice}");
    assert!(!notice.contains("DECOY_LEAF_LICENSE"), "{notice}");
    assert!(notice.contains("CYC_A_LICENSE") && notice.contains("CYC_B_LICENSE"), "{notice}");

    // Move build dirs aside and run AppRun self-contained.
    fs::rename(&libs_dir, work.join("libs_moved"))?;
    fs::rename(&decoy_dir, work.join("decoy_moved"))?;
    let run_app = Command::new(appdir.join("AppRun")).output()?;
    assert!(run_app.status.success(), "self-contained AppRun failed: {}", String::from_utf8_lossy(&run_app.stderr));

    // Confirm zero .debug_* sections remain in exe or any staged .so via readelf.
    if Command::new("readelf").arg("--version").output().is_ok_and(|o| o.status.success()) {
        for f in [
            appdir.join("usr/bin/cycapp"),
            appdir.join("usr/lib/libmid.so.0"),
            appdir.join("usr/lib/libleaf.so.0"),
            appdir.join("usr/lib/libcyca.so.0"),
            appdir.join("usr/lib/libcycb.so.0"),
        ] {
            let secs = Command::new("readelf").args(["-S", "-W"]).arg(&f).output()?;
            let s = String::from_utf8_lossy(&secs.stdout);
            assert!(!s.contains(".debug_"), "leaked .debug_ section in {}:\n{s}", f.display());
            let link = Command::new("readelf").args(["-p", ".gnu_debuglink"]).arg(&f).output()?;
            let l = String::from_utf8_lossy(&link.stdout);
            assert!(!l.contains("/tmp/") && !l.contains("/home/"), "host path in debuglink of {}: {l}", f.display());
        }
    }

    // 3. DT_RUNPATH must yield to LD_LIBRARY_PATH per ld.so(8).
    let runpath_libs = work.join("rp_libs");
    let runpath_ld = work.join("rp_ld");
    fs::create_dir_all(&runpath_libs)?;
    fs::create_dir_all(&runpath_ld)?;
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libleaf.so.0"]).arg(work.join("leaf.c")).arg("-o").arg(runpath_libs.join("libleaf.so.0")))?;
    sh_ok(Command::new(cc).args(["-g", "-shared", "-fPIC", "-Wl,-soname,libleaf.so.0"]).arg(work.join("decoy_leaf.c")).arg("-o").arg(runpath_ld.join("libleaf.so.0")))?;
    fs::write(runpath_libs.join("libleaf.so.0.LICENSE"), "RP_ORIGIN_LICENSE")?;
    fs::write(runpath_ld.join("libleaf.so.0.LICENSE"), "LD_ENV_OVERRIDE_LICENSE")?;
    let rp_exe = work.join("rp_app");
    fs::write(work.join("rp_main.c"), "int leaf_val(void); int main(void) { return leaf_val() != 1; }\n")?;
    sh_ok(Command::new(cc).args(["-g", "-Wl,--enable-new-dtags", "-Wl,-rpath,$ORIGIN/rp_libs", "-Wl,--no-as-needed", "-L", runpath_libs.to_str().ok_or("utf8")?, "-l:libleaf.so.0"]).arg(work.join("rp_main.c")).arg("-o").arg(&rp_exe))?;
    let rp_out = work.join("out_runpath");
    let rp_pkg = Command::new(slime_bin())
        .env("LD_LIBRARY_PATH", &runpath_ld)
        .args([
            "package",
            src_dir.to_str().ok_or("utf8")?,
            "--binary",
            rp_exe.to_str().ok_or("utf8")?,
            "--name",
            "RpApp",
            "--id",
            "dev.slime.rpapp",
            "--format",
            "appdir",
            "--out",
            rp_out.to_str().ok_or("utf8")?,
        ])
        .output()?;
    assert!(rp_pkg.status.success(), "{}", String::from_utf8_lossy(&rp_pkg.stderr));
    let rp_notice = fs::read_to_string(rp_out.join("rpapp.AppDir/usr/share/doc/rpapp/copyright"))?;
    assert!(rp_notice.contains("LD_ENV_OVERRIDE_LICENSE"), "expected LD_LIBRARY_PATH to beat DT_RUNPATH: {rp_notice}");
    assert!(!rp_notice.contains("RP_ORIGIN_LICENSE"), "{rp_notice}");

    let _ = fs::remove_dir_all(&work);
    Ok(())
}
