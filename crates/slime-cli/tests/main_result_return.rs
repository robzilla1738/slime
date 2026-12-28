//! End-to-end parity tests for `fn main() -> Result<T, E>` across VM, JIT,
//! native `slime run`, and standalone `slime build --target native` binaries.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_main_res_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn write_pkg(dir: &Path, name: &str, src: &str) -> PathBuf {
    let pkg = dir.join(name);
    fs::create_dir_all(pkg.join("src")).expect("mkdir src");
    fs::write(
        pkg.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n"),
    )
    .expect("write slime.toml");
    fs::write(pkg.join("src/main.slime"), src).expect("write main.slime");
    pkg
}

fn assert_all_backends(
    dir: &Path,
    name: &str,
    src: &str,
    expect_code: i32,
    expect_run_stdout: &str,
    expect_bin_stdout: &str,
    expect_stderr: &str,
) {
    let pkg = write_pkg(dir, name, src);
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run", "--backend", backend])
            .arg(&pkg)
            .output()
            .unwrap_or_else(|e| panic!("{name} ({backend}): {e}"));
        assert_eq!(
            out.status.code(),
            Some(expect_code),
            "{name} ({backend}) exit mismatch: stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expect_run_stdout,
            "{name} ({backend}) stdout mismatch"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            expect_stderr,
            "{name} ({backend}) stderr mismatch"
        );
    }

    let out_dir = dir.join(format!("{name}_out"));
    let build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("slime build");
    assert!(
        build.status.success(),
        "{name} build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    let bin_out = Command::new(out_dir.join(name))
        .output()
        .expect("run built binary");
    assert_eq!(
        bin_out.status.code(),
        Some(expect_code),
        "{name} (binary) exit mismatch: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&bin_out.stdout),
        String::from_utf8_lossy(&bin_out.stderr),
    );
    assert_eq!(
        String::from_utf8_lossy(&bin_out.stdout),
        expect_bin_stdout,
        "{name} (binary) stdout mismatch"
    );
    assert_eq!(
        String::from_utf8_lossy(&bin_out.stderr),
        expect_stderr,
        "{name} (binary) stderr mismatch"
    );
}

#[test]
fn main_result_ok_and_err_parity_across_all_backends() {
    let dir = temp_dir("parity");
    assert_all_backends(
        &dir,
        "ok_unit",
        "enum AppErr { Boom }\npub fn main() -> Result<(), AppErr> { Ok(()) }\n",
        0,
        "",
        "",
        "",
    );
    assert_all_backends(
        &dir,
        "ok_i32",
        "enum AppErr { Boom }\npub fn main() -> Result<i32, AppErr> { Ok(42i32) }\n",
        0,
        "42\n",
        "",
        "",
    );
    assert_all_backends(
        &dir,
        "ok_i32_print",
        "enum AppErr { Boom }\npub fn main() -> Result<i32, AppErr> {\n    println(\"hi\")\n    Ok(7i32)\n}\n",
        0,
        "hi\n7\n",
        "hi\n",
        "",
    );
    assert_all_backends(
        &dir,
        "err_enum_unit",
        "enum AppErr { Boom, Code(i32) }\npub fn main() -> Result<(), AppErr> {\n    println(\"before\")\n    Err(AppErr.Boom)\n}\n",
        1,
        "before\n",
        "before\n",
        "error: AppErr.Boom\n",
    );
    assert_all_backends(
        &dir,
        "err_enum_payload",
        "enum AppErr { Boom, Code(i32) }\npub fn main() -> Result<(), AppErr> { Err(AppErr.Code(-7i32)) }\n",
        1,
        "",
        "",
        "error: AppErr.Code(-7)\n",
    );
    assert_all_backends(
        &dir,
        "err_string",
        "pub fn main() -> Result<(), String> { Err(String.from(\"disk full\")) }\n",
        1,
        "",
        "",
        "error: disk full\n",
    );
    assert_all_backends(
        &dir,
        "err_str",
        "pub fn main() -> Result<(), str> { Err(\"bad config\") }\n",
        1,
        "",
        "",
        "error: bad config\n",
    );
    assert_all_backends(
        &dir,
        "err_i32",
        "pub fn main() -> Result<(), i32> { Err(13i32) }\n",
        1,
        "",
        "",
        "error: 13\n",
    );
    assert_all_backends(
        &dir,
        "err_struct",
        "struct ErrInfo { code: u32, msg: String }\npub fn main() -> Result<(), ErrInfo> {\n    Err(ErrInfo { code: 404u32, msg: String.from(\"missing\") })\n}\n",
        1,
        "",
        "",
        "error: ErrInfo { code: 404, msg: missing }\n",
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ticket21_main_result_http_error_shape_and_minimal_binary() {
    let dir = temp_dir("http_shape");
    // Exact Ticket 21 `main() -> Result<(), HttpError>` shape using `std.http.get` + `try_json_decode` + `for (item, left) in stock`.
    let http_src = r#"
use std.http.{get, HttpError}
use std.serde.{try_json_decode}

pub fn main() -> Result<(), HttpError> uses { Net, Http, Tls, Clock } {
    let page = get("https://api.example.com/stock.json")?
    let stock: Map<String, u32> = match try_json_decode.<Map<String, u32>>(page.body.as_str()) {
        Ok(m) => m,
        Err(_) => { return Err(HttpError.Malformed) }
    }
    for (item, left) in stock {
        println("{item}: {left}")
    }
    Ok(())
}
"#;
    let http_pkg = write_pkg(&dir, "http_stock_shape", http_src);
    let run_out = Command::new(slime_bin())
        .args(["run", "--backend", "native"])
        .arg(&http_pkg)
        .output()
        .expect("slime run native http_stock_shape");
    assert_eq!(run_out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&run_out.stderr), "error: HttpError.Denied\n");

    let out_dir = dir.join("http_out");
    let build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .arg(&http_pkg)
        .output()
        .expect("build http_stock_shape");
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    let bin_out = Command::new(out_dir.join("http_stock_shape"))
        .output()
        .expect("run http_stock_shape");
    assert_eq!(bin_out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&bin_out.stderr), "error: HttpError.Denied\n");

    // Verify `HttpError` enum return matches identically across vm/jit/native.
    assert_all_backends(
        &dir,
        "http_err_enum",
        "use std.http.{HttpError}\npub fn main() -> Result<(), HttpError> { Err(HttpError.Timeout) }\n",
        1,
        "",
        "",
        "error: HttpError.Timeout\n",
    );

    // Minimal `main() -> i32 { 0 }` emits zero result-wrapper symbols.
    let min_pkg = write_pkg(&dir, "min_i32", "pub fn main() -> i32 { 0 }\n");
    let min_out = dir.join("min_out");
    let min_build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "--opt", "size", "--emit-llvm", "-o"])
        .arg(&min_out)
        .arg(&min_pkg)
        .output()
        .expect("build min_i32");
    assert!(min_build.status.success());
    let ll = fs::read_to_string(min_out.join("min_i32.ll")).expect("read min_i32.ll");
    assert!(!ll.contains("__slime_result_main") && !ll.contains("__slime_cli_fmt"));

    let _ = fs::remove_dir_all(&dir);
}
