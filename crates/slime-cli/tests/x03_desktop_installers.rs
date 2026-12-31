//! Integration tests for X03 desktop installer packaging (`slime package` + dependencies + notices).

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_x03_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create x03 test directory");
    dir
}

#[test]
fn deb_preserves_identity_notices_and_rejects_bad_ids() -> Result<(), Box<dyn Error>> {
    let work = temp_dir("deb_id");
    let out = work.join("out");
    let src = work.join("main.slime");
    fs::write(&src, "pub fn main() -> i32 { 0 }\n")?;
    let bin = work.join("notes_bin");
    fs::write(&bin, b"#!/bin/sh\nexit 0\n")?;
    let hb = work.join("libharfbuzz.so.0");
    fs::write(&hb, b"fake-harfbuzz-so")?;
    fs::write(work.join("libharfbuzz.so.0.LICENSE"), "HarfBuzz Old MIT License")?;

    let bad = Command::new(slime_bin())
        .args(["package", src.to_str().ok_or("utf8")?, "--id", "../bad", "--format", "deb"])
        .output()?;
    assert!(!bad.status.success());

    let run = Command::new(slime_bin())
        .args([
            "package",
            src.to_str().ok_or("utf8")?,
            "--binary",
            bin.to_str().ok_or("utf8")?,
            "--name",
            "Notes",
            "--id",
            "dev.slime.notes",
            "--version",
            "0.1.0",
            "--format",
            "deb,appdir",
            "--include",
            hb.to_str().ok_or("utf8")?,
            "--out",
            out.to_str().ok_or("utf8")?,
            "--json",
        ])
        .output()?;
    assert!(
        run.status.success(),
        "slime package failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let deb = out
        .read_dir()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "deb"))
        .ok_or("missing .deb")?;

    let verifier = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/dist/desktop_installers.py");
    let py = Command::new("python3")
        .args([
            "-B",
            verifier.to_str().ok_or("utf8")?,
            "verify-origin",
            "deb",
            deb.to_str().ok_or("utf8")?,
            "--app",
            "notes",
            "--version",
            "0.1.0",
        ])
        .output()?;
    assert!(
        py.status.success(),
        "desktop_installers verify-origin failed:\n{}\n{}",
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&py.stderr)
    );

    let appdir = out.join("notes.AppDir");
    assert!(appdir.join("usr/lib/libharfbuzz.so.0").is_file());
    let notice = fs::read_to_string(appdir.join("usr/share/doc/notes/copyright"))?;
    assert!(notice.contains("HarfBuzz Old MIT License"), "{notice}");
    assert!(deb.metadata()?.len() > 0);

    let _ = fs::remove_dir_all(&work);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn macos_bundle_canonicalizes_symlinked_homebrew_license_notices() -> Result<(), Box<dyn Error>> {
    let work = temp_dir("mac_brew_lic");
    let shared_lib = work.join("brew/lib");
    let cellar_lib = work.join("brew/Cellar/harfbuzz/1.0/lib");
    fs::create_dir_all(&shared_lib)?;
    fs::create_dir_all(&cellar_lib)?;
    fs::write(work.join("brew/LICENSE.txt"), "WRONG SHARED PREFIX LICENSE")?;
    fs::write(work.join("brew/Cellar/harfbuzz/1.0/INSTALL_RECEIPT.json"), "{}")?;
    fs::write(work.join("brew/Cellar/harfbuzz/1.0/COPYING"), "REAL CELLAR HARFBUZZ MIT")?;

    fs::write(work.join("hb.c"), "int hb_fn(void) { return 7; }")?;
    fs::write(work.join("main.c"), "int hb_fn(void); int main(void) { return hb_fn() != 7; }")?;
    let real_dylib = cellar_lib.join("libharfbuzz.0.dylib");
    let link_dylib = shared_lib.join("libharfbuzz.0.dylib");
    let exe = work.join("notes_mac");
    assert!(Command::new("clang")
        .args(["-Wl,-headerpad_max_install_names", "-dynamiclib"])
        .arg(work.join("hb.c"))
        .arg("-o")
        .arg(&real_dylib)
        .status()?
        .success());
    std::os::unix::fs::symlink(&real_dylib, &link_dylib)?;
    assert!(Command::new("clang")
        .args(["-Wl,-headerpad_max_install_names"])
        .arg(work.join("main.c"))
        .arg(&link_dylib)
        .arg("-o")
        .arg(&exe)
        .status()?
        .success());

    let out = work.join("out");
    let run = Command::new(slime_bin())
        .args([
            "package",
            "--binary",
            exe.to_str().ok_or("utf8")?,
            "--name",
            "Notes",
            "--id",
            "dev.slime.notes",
            "--version",
            "0.1.0",
            "--format",
            "app",
            "--out",
            out.to_str().ok_or("utf8")?,
        ])
        .output()?;
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let app = out.join("Notes.app");
    let notices = fs::read_to_string(app.join("Contents/Resources/ThirdPartyNotices.txt"))?;
    assert!(notices.contains("REAL CELLAR HARFBUZZ MIT"), "{notices}");
    assert!(!notices.contains("WRONG SHARED PREFIX LICENSE"), "{notices}");
    assert!(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app)
        .status()?
        .success());
    assert!(Command::new(app.join("Contents/MacOS/notes")).status()?.success());
    let _ = fs::remove_dir_all(&work);
    Ok(())
}
