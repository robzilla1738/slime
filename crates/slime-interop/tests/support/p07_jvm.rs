//! JVM discovery for the two live P07 Kotlin consumers.
use std::{env, fs, path::PathBuf};

pub fn jdk_bin() -> Option<PathBuf> {
    let java_home = env::var_os("JAVA_HOME").map(|home| PathBuf::from(home).join("bin"));
    let java_path = env::var_os("PATH").unwrap_or_default();
    let javac = format!("javac{}", env::consts::EXE_SUFFIX);
    let java = format!("java{}", env::consts::EXE_SUFFIX);
    let mut dirs = java_home
        .into_iter()
        .chain([
            PathBuf::from("/opt/homebrew/opt/openjdk@21/bin"),
            PathBuf::from("/usr/lib/jvm/java-21-openjdk-amd64/bin"),
            PathBuf::from("/usr/lib/jvm/default-java/bin"),
        ])
        .chain(env::split_paths(&java_path));
    dirs.find_map(|dir| {
        let compiler = dir.join(&javac);
        if !compiler.is_file() {
            return None;
        }
        let resolved = fs::canonicalize(&compiler).unwrap_or(compiler);
        let bin = resolved.parent()?;
        (bin.join(&java).is_file() && bin.parent()?.join("include/jni.h").is_file())
            .then(|| bin.to_owned())
    })
}

pub fn jni_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

pub fn kotlin_launcher() -> PathBuf {
    // The Windows distribution installs kotlinc.bat next to the POSIX script.
    // where.exe follows PATHEXT, but Rust's Command only adds .exe.
    if cfg!(windows) {
        let path = env::var_os("PATH").unwrap_or_default();
        if let Some(file) = windows_launcher(env::split_paths(&path)) {
            return file;
        }
    }
    PathBuf::from("kotlinc")
}

fn windows_launcher(dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.flat_map(|dir| ["kotlinc.exe", "kotlinc.bat", "kotlinc.cmd"].map(|name| dir.join(name)))
        .find(|path| path.is_file())
}

#[test]
fn windows_launcher_selects_the_batch_file_and_respects_path_order() {
    let root = env::temp_dir().join(format!("slime kotlin launch {}", std::process::id()));
    let first = root.join("Kotlin SDK");
    let second = root.join("later");
    fs::create_dir_all(&first).expect("create Kotlin SDK");
    fs::create_dir_all(&second).expect("create later path");
    fs::write(first.join("kotlinc"), b"#!/bin/sh\n").expect("write POSIX launcher");
    assert!(windows_launcher(std::iter::once(first.clone())).is_none());
    let batch = first.join("kotlinc.bat");
    fs::write(&batch, b"@echo %~1\r\n").expect("write batch launcher");
    fs::write(second.join("kotlinc.exe"), b"").expect("write later launcher");
    let selected = windows_launcher([first, second].into_iter()).expect("resolve Windows launcher");
    assert_eq!(selected, batch);
    #[cfg(windows)]
    {
        let output = std::process::Command::new(selected)
            .arg("source path.kt")
            .output()
            .expect("run batch launcher");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "source path.kt"
        );
    }
    fs::remove_dir_all(root).expect("clean up Kotlin SDK");
}
