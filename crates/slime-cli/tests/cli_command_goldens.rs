//! Golden help and machine-readable output for every registered command.
//!
//! Each `src/commands/<name>/` folder has a matching
//! `tests/golden/commands/<name>/` directory with `help.txt` and either
//! `json.txt` (JSON/protocol output) or `output.txt` (text output), plus the
//! `args` and optional fixtures used to reproduce that output. Adding a
//! command only adds new folders and files; no existing file changes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn golden_root() -> PathBuf {
    manifest_dir().join("tests/golden")
}

fn normalize(raw: &str, temp: &Path, plain: bool) -> String {
    let mut text = raw.replace("\r\n", "\n");
    if plain {
        text = text.replace('\\', "/");
    } else {
        text = text.replace("\\\\", "/");
    }
    text = replace_timing(&text, "\"elapsed_ms\":");
    text = replace_timing(&text, "\"total_elapsed_ms\":");
    text = replace_timing(&text, "\"init_ms\":");
    if !temp.as_os_str().is_empty() {
        let temp = temp.to_string_lossy();
        let temp_slash = temp.replace('\\', "/");
        text = text.replace(temp_slash.as_str(), "<TMP>");
        text = text.replace(temp.as_ref(), "<TMP>");
    }
    text
}

/// Replaces the numeric value after a timing key with `0` so goldens stay
/// valid JSON while remaining strict about every other byte.
fn replace_timing(text: &str, key: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(key) {
        out.push_str(&rest[..index + key.len()]);
        rest = &rest[index + key.len()..];
        let bytes = rest.as_bytes();
        let mut end = 0;
        while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
            end += 1;
        }
        if end > 0 {
            out.push('0');
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

fn copy_fixtures(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
    for entry in fs::read_dir(src).expect("read fixtures") {
        let entry = entry.expect("fixture entry");
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let out = dst.join(&name);
            fs::create_dir_all(&out).expect("create fixture dir");
            copy_fixtures(&path, &out);
        } else if let Some(hex_name) = name.strip_suffix(".hex") {
            let text = fs::read_to_string(&path).expect("read hex fixture");
            let bytes = decode_hex(text.trim()).expect("valid hex fixture");
            fs::write(dst.join(hex_name), bytes).expect("write decoded fixture");
        } else {
            let bytes = fs::read(&path).expect("read fixture");
            let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
            fs::write(dst.join(&name), text).expect("write fixture");
        }
    }
}

fn decode_hex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("odd hex length".into());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("invalid hex digit".to_owned()),
    };
    for pair in bytes.as_chunks::<2>().0 {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Ok(out)
}

fn unique_tmp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_h13_golden_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn read_normalized(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

#[test]
fn every_command_has_golden_help_and_output() {
    let commands_dir = manifest_dir().join("src/commands");
    let golden_dir = golden_root().join("commands");
    let mut folders: Vec<String> = fs::read_dir(&commands_dir)
        .expect("read src/commands")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    folders.sort();
    assert!(!folders.is_empty());
    let mut golden_folders: Vec<String> = fs::read_dir(&golden_dir)
        .expect("read golden commands")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    golden_folders.sort();
    assert_eq!(folders, golden_folders, "command folders and golden folders disagree");

    let bin = env!("CARGO_BIN_EXE_slime");
    for folder in &folders {
        let cli_name = folder.replace('_', "-");
        let dir = golden_dir.join(folder);
        // Help golden.
        let help = Command::new(bin).args([&cli_name, "--help"]).output().expect("run help");
        assert!(help.status.success(), "{cli_name} --help failed: {help:?}");
        assert!(help.stderr.is_empty(), "{cli_name} --help wrote stderr: {help:?}");
        let help_expected = normalize(&read_normalized(&dir.join("help.txt")), Path::new(""), false);
        let help_actual = normalize(&String::from_utf8(help.stdout).expect("UTF-8 help"), Path::new(""), false);
        assert_eq!(help_actual, help_expected, "{cli_name} --help golden mismatch");

        // Output golden.
        let args: Vec<String> = read_normalized(&dir.join("args"))
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(!args.is_empty(), "{folder} has empty args");
        let json_path = dir.join("json.txt");
        let output_path = dir.join("output.txt");
        assert_ne!(
            json_path.is_file(),
            output_path.is_file(),
            "{folder} must have exactly one of json.txt or output.txt"
        );
        let plain = output_path.is_file();
        let expected_path = if plain { &output_path } else { &json_path };
        if !plain && !matches!(folder.as_str(), "lsp" | "dap") {
            let text = read_normalized(&json_path);
            slime_lsp::json::parse_json(&text)
                .unwrap_or_else(|e| panic!("{folder} golden json.txt is not valid JSON: {e}"));
        }
        let expected_exit = fs::read_to_string(dir.join("expected_exit"))
            .ok()
            .map(|s| s.trim().parse::<i32>().expect("numeric expected_exit"))
            .unwrap_or(0);
        let temp = unique_tmp(folder);
        copy_fixtures(&dir.join("fixtures"), &temp);
        let stdin_bytes = if dir.join("stdin.hex").is_file() {
            decode_hex(read_normalized(&dir.join("stdin.hex")).trim()).expect("stdin hex")
        } else if dir.join("stdin").is_file() {
            fs::read(dir.join("stdin")).expect("read stdin")
        } else {
            Vec::new()
        };
        let mut child = Command::new(bin)
            .current_dir(&temp)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn slime");
        if !stdin_bytes.is_empty() {
            use std::io::Write;
            let mut stdin = child.stdin.take().expect("stdin");
            stdin.write_all(&stdin_bytes).expect("write stdin");
        } else {
            drop(child.stdin.take());
        }
        let output = child.wait_with_output().expect("wait slime");
        assert_eq!(
            output.status.code(),
            Some(expected_exit),
            "{folder} exit mismatch: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stderr.is_empty(),
            "{folder} unexpected stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = normalize(&String::from_utf8_lossy(&output.stdout), &temp, plain);
        let expected = normalize(&read_normalized(expected_path), &temp, plain);
        assert_eq!(
            actual, expected,
            "{folder} golden mismatch for args {args:?}"
        );
        let _ = fs::remove_dir_all(&temp);
    }
}

#[test]
fn global_help_and_version_match_goldens() {
    let bin = env!("CARGO_BIN_EXE_slime");
    for (args, golden) in [
        (vec!["--help"], "help.txt"),
        (vec!["-h"], "help.txt"),
        (vec!["help"], "help.txt"),
        (vec!["--version"], "version.txt"),
        (vec!["-V"], "version.txt"),
    ] {
        let out = Command::new(bin).args(&args).output().expect("run slime");
        assert!(out.status.success(), "{args:?} failed");
        assert!(out.stderr.is_empty(), "{args:?} wrote stderr");
        let actual = normalize(&String::from_utf8(out.stdout).expect("UTF-8"), Path::new(""), false);
        let expected = normalize(&read_normalized(&golden_root().join(golden)), Path::new(""), false);
        assert_eq!(actual, expected, "{args:?} golden mismatch");
    }
}
