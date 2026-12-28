//! Integration tests for Ticket 28 Stage E (`slime package`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_t28e_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn parse_ar_members(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    assert_eq!(&bytes[..8], b"!<arch>\n");
    let mut pos = 8usize;
    let mut members = Vec::new();
    while pos < bytes.len() {
        let hdr = &bytes[pos..pos + 60];
        assert_eq!(&hdr[58..60], b"`\n");
        let name = std::str::from_utf8(&hdr[..16]).unwrap().trim().to_owned();
        let size: usize = std::str::from_utf8(&hdr[48..58]).unwrap().trim().parse().unwrap();
        pos += 60;
        members.push((name, bytes[pos..pos + size].to_vec()));
        pos += size + (size % 2);
    }
    members
}

#[test]
fn packages_deb_appdir_and_macos_app_with_valid_metadata() {
    let work = temp_dir("formats");
    let out = work.join("out");
    let bin = work.join("notes_app");
    fs::write(&bin, b"\x7fELFdemo-notes-binary").unwrap();
    let src = work.join("main.slime");
    fs::write(&src, "pub fn main() -> i32 { 0 }\n").unwrap();

    let run = Command::new(slime_bin())
        .args([
            "package",
            src.to_str().unwrap(),
            "--binary",
            bin.to_str().unwrap(),
            "--name",
            "Notes App",
            "--id",
            "dev.slime.notes",
            "--version",
            "0.9.0",
            "--description",
            "Fast Slime notes",
            "--format",
            "deb,appdir,app",
            "--out",
            out.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "slime package failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains(r#""command":"package""#), "unexpected json: {stdout}");
    assert!(stdout.contains(r#""slug":"notes-app""#), "unexpected json: {stdout}");

    // 1. Validate `.deb` ar container and gzip+tar payloads via Python.
    let deb = out
        .read_dir()
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "deb"))
        .expect("missing .deb");
    let members = parse_ar_members(&fs::read(&deb).unwrap());
    let names: Vec<&str> = members.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["debian-binary", "control.tar.gz", "data.tar.gz"]);
    assert_eq!(members[0].1, b"2.0\n");

    let py = Command::new("python3")
        .args([
            "-c",
            r#"
import io, sys, tarfile, gzip
ctrl_gz = open(sys.argv[1], "rb").read()
data_gz = open(sys.argv[2], "rb").read()
with tarfile.open(fileobj=io.BytesIO(gzip.decompress(ctrl_gz)), mode="r:") as ct:
    ctrl = ct.extractfile("./control").read().decode()
    assert "Package: notes-app\n" in ctrl, ctrl
    assert "Version: 0.9.0\n" in ctrl, ctrl
    assert "Description: Fast Slime notes\n" in ctrl, ctrl
with tarfile.open(fileobj=io.BytesIO(gzip.decompress(data_gz)), mode="r:") as dt:
    names = set(dt.getnames())
    for need in (
        "./usr/bin/notes-app",
        "./usr/share/applications/dev.slime.notes.desktop",
        "./usr/share/icons/hicolor/256x256/apps/notes-app.png",
    ):
        assert need in names, (need, sorted(names))
    info = dt.getmember("./usr/bin/notes-app")
    assert info.mode & 0o111 == 0o111, oct(info.mode)
    desktop = dt.extractfile("./usr/share/applications/dev.slime.notes.desktop").read().decode()
    assert "Name=Notes App\n" in desktop and "Exec=/usr/bin/notes-app\n" in desktop, desktop
    icon = dt.extractfile("./usr/share/icons/hicolor/256x256/apps/notes-app.png").read()
    assert icon[:8] == b"\x89PNG\r\n\x1a\n"
print("DEB_OK")
"#,
        ])
        .arg({
            let p = work.join("control.tar.gz");
            fs::write(&p, &members[1].1).unwrap();
            p
        })
        .arg({
            let p = work.join("data.tar.gz");
            fs::write(&p, &members[2].1).unwrap();
            p
        })
        .output()
        .unwrap();
    assert!(
        py.status.success() && String::from_utf8_lossy(&py.stdout).contains("DEB_OK"),
        "deb check failed:\n{}\n{}",
        String::from_utf8_lossy(&py.stdout),
        String::from_utf8_lossy(&py.stderr)
    );

    // 2. If `dpkg-deb` is installed, verify real Debian tooling accepts the package.
    if Command::new("dpkg-deb").arg("--version").output().is_ok() {
        let info = Command::new("dpkg-deb").args(["--info"]).arg(&deb).output().unwrap();
        assert!(info.status.success(), "dpkg-deb --info failed: {}", String::from_utf8_lossy(&info.stderr));
        let info_txt = String::from_utf8_lossy(&info.stdout);
        assert!(info_txt.contains("Package: notes-app"), "unexpected dpkg info:\n{info_txt}");
        let contents = Command::new("dpkg-deb").args(["--contents"]).arg(&deb).output().unwrap();
        assert!(contents.status.success(), "dpkg-deb --contents failed");
        let list = String::from_utf8_lossy(&contents.stdout);
        assert!(list.contains("./usr/bin/notes-app") && list.contains("dev.slime.notes.desktop"), "{list}");
    }

    // 3. Validate AppDir layout (and real AppImage when `appimagetool` is installed).
    let appdir = out.join("notes-app.AppDir");
    assert!(appdir.join("AppRun").is_file());
    assert!(appdir.join("dev.slime.notes.desktop").is_file());
    assert!(appdir.join("notes-app.png").is_file());
    assert!(appdir.join(".DirIcon").is_file());
    assert!(appdir.join("usr/bin/notes-app").is_file());
    if Command::new("appimagetool").arg("--version").output().is_ok() {
        let img = Command::new(slime_bin())
            .args([
                "package",
                src.to_str().unwrap(),
                "--binary",
                bin.to_str().unwrap(),
                "--name",
                "Notes App",
                "--id",
                "dev.slime.notes",
                "--version",
                "0.9.0",
                "--format",
                "appimage",
                "--out",
                out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            img.status.success(),
            "appimage failed:\n{}\n{}",
            String::from_utf8_lossy(&img.stdout),
            String::from_utf8_lossy(&img.stderr)
        );
        let appimage = out
            .read_dir()
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "AppImage"))
            .expect("missing .AppImage");
        let head = fs::read(&appimage).unwrap();
        assert_eq!(&head[..4], b"\x7fELF", "AppImage must be an ELF executable");
    }

    // 4. Validate macOS `.app` bundle layout + Info.plist + ICNS.
    let app = out.join("Notes App.app");
    assert!(app.join("Contents/MacOS/notes-app").is_file());
    assert!(app.join("Contents/Resources/notes-app.icns").is_file());
    assert!(app.join("Contents/Info.plist").is_file());
    #[cfg(target_os = "macos")]
    {
        let pl = Command::new("plutil")
            .args(["-lint"])
            .arg(app.join("Contents/Info.plist"))
            .output()
            .unwrap();
        assert!(pl.status.success(), "plutil failed: {}", String::from_utf8_lossy(&pl.stderr));
    }

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn builds_windows_nsis_installer_when_makensis_present_and_rejects_bad_inputs() {
    let work = temp_dir("nsis");
    let out = work.join("out");
    let src = work.join("main.slime");
    fs::write(&src, "pub fn main() -> i32 { 0 }\n").unwrap();

    // Security rejections: path traversal, newline injection, missing --binary.
    for bad_args in [
        vec!["package", src.to_str().unwrap(), "--name", "../escape", "--format", "deb"],
        vec!["package", src.to_str().unwrap(), "--id", "dev.slime..bad", "--format", "deb"],
        vec!["package", src.to_str().unwrap(), "--version", "1.0\nEvil: 1", "--format", "deb"],
        vec!["package", src.to_str().unwrap(), "--binary", "/nonexistent/app", "--format", "deb"],
    ] {
        let out_bad = Command::new(slime_bin()).args(&bad_args).output().unwrap();
        assert!(!out_bad.status.success(), "expected failure for {bad_args:?}");
    }

    // Build real Windows NSIS installer if a working `makensis` is installed
    // (Homebrew makensis 3.13 on arm64 macOS aborts with std::bad_alloc on any script).
    let probe_nsi = work.join("probe.nsi");
    fs::write(&probe_nsi, "Unicode True\nName \"p\"\nOutFile \"p.exe\"\nSection\nSectionEnd\n").unwrap();
    let has_makensis = Command::new("makensis")
        .current_dir(&work)
        .arg(&probe_nsi)
        .output()
        .is_ok_and(|o| o.status.success());
    if has_makensis || std::env::var_os("SLIME_REQUIRE_MAKENSIS").is_some() {
        let exe = work.join("notes.exe");
        fs::write(&exe, b"MZfake-pe-payload-for-nsis-test").unwrap();
        let dll = work.join("SDL3.dll");
        fs::write(&dll, b"MZfake-sdl3-dll").unwrap();
        let run = Command::new(slime_bin())
            .args([
                "package",
                src.to_str().unwrap(),
                "--binary",
                exe.to_str().unwrap(),
                "--name",
                "Notes App",
                "--id",
                "dev.slime.notes",
                "--version",
                "0.9.0",
                "--triple",
                "x86_64-pc-windows-gnu",
                "--format",
                "nsis",
                "--out",
                out.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "nsis package failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        let setup = out
            .read_dir()
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().ends_with("-setup.exe"))
            .expect("missing NSIS setup.exe");
        let setup_bytes = fs::read(&setup).unwrap();
        assert_eq!(&setup_bytes[..2], b"MZ", "NSIS installer must be a PE executable");
        let nsi = fs::read_to_string(out.join(".nsis-notes-app/notes-app.nsi")).unwrap();
        assert!(nsi.contains(r#"File "SDL3.dll""#), "companion DLL missing from NSIS script");
        assert!(nsi.contains("WriteUninstaller"), "uninstaller missing from NSIS script");
        assert!(nsi.contains("CreateShortcut"), "Start Menu shortcut missing from NSIS script");
        assert!(nsi.contains("CurrentVersion\\Uninstall\\dev.slime.notes"), "ARP key missing");

        // Regression test: relative `--out` must resolve `nsi_name` inside `stage`, not twice.
        let rel_run = Command::new(slime_bin())
            .current_dir(&work)
            .args([
                "package",
                "main.slime",
                "--binary",
                "notes.exe",
                "--name",
                "Rel Test",
                "--id",
                "dev.slime.rel-test",
                "--version",
                "0.9.0",
                "--triple",
                "x86_64-pc-windows-gnu",
                "--format",
                "nsis",
                "--out",
                "rel_out",
            ])
            .output()
            .unwrap();
        assert!(
            rel_run.status.success(),
            "relative --out nsis failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&rel_run.stdout),
            String::from_utf8_lossy(&rel_run.stderr)
        );
        let rel_setup = work.join("rel_out/rel-test-0.9.0-amd64-setup.exe");
        assert!(rel_setup.is_file(), "missing relative setup exe: {}", rel_setup.display());
    }

    // Signing hook test (verifies SLIME_PACKAGE_ARTIFACT env and signed=true in JSON).
    #[cfg(unix)]
    {
        let bin = work.join("signed_app");
        fs::write(&bin, b"\x7fELFdemo").unwrap();
        let marker = work.join("signed.marker");
        let cmd = format!(r#"printf '%s' "$SLIME_PACKAGE_ARTIFACT" > "{}""#, marker.display());
        let run = Command::new(slime_bin())
            .args([
                "package",
                src.to_str().unwrap(),
                "--binary",
                bin.to_str().unwrap(),
                "--name",
                "Signed App",
                "--format",
                "deb",
                "--sign-cmd",
                &cmd,
                "--out",
                out.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap();
        assert!(run.status.success(), "signed package failed: {}", String::from_utf8_lossy(&run.stderr));
        assert!(String::from_utf8_lossy(&run.stdout).contains(r#""signed":true"#));
        let marked = fs::read_to_string(&marker).unwrap();
        assert!(marked.ends_with(".deb"), "unexpected marker: {marked}");
    }

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn packages_real_slime_binary_end_to_end() {
    let work = temp_dir("real_e2e");
    let pkg = work.join("my_app");
    fs::create_dir_all(pkg.join("src")).unwrap();
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"my_app\"\nversion = \"0.2.0\"\nedition = \"0.5\"\n",
    )
    .unwrap();
    fs::write(pkg.join("src/main.slime"), "pub fn main() -> i32 { 0 }\n").unwrap();
    let out = work.join("dist");
    let fmt = if cfg!(target_os = "macos") { "app" } else { "deb" };
    let run = Command::new(slime_bin())
        .args([
            "package",
            pkg.to_str().unwrap(),
            "--no-window",
            "--format",
            fmt,
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "real slime package failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let _ = fs::remove_dir_all(&work);
}
