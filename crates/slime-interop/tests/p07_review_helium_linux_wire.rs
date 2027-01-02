//! Independent adversarial review tests for Linux `slime-bindgen-sandbox` wiring
//! in `slime-interop` (`c_sandbox.rs`, `bind.rs`, `cpp_bind.rs`).
use slime_interop::bind::{bind_header, BindOptions};
use slime_interop::cpp_bind::{bind_cpp_header, CppBindOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime rev p07 wire {tag} {} {id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn c_opts(header: &Path, include_dirs: Vec<PathBuf>, out_dir: &Path, sandbox: bool) -> BindOptions {
    let mut opts = BindOptions::new(header, "revpkg", out_dir);
    opts.include_dirs = include_dirs;
    opts.sandbox_bindgen = sandbox;
    opts
}

fn cpp_opts(header: &Path, include_dirs: Vec<PathBuf>, sandbox: bool) -> CppBindOptions {
    let mut opts = CppBindOptions::new(header, "revcpp");
    opts.include_dirs = include_dirs;
    opts.std = "c++20".to_owned();
    opts.sandbox_bindgen = sandbox;
    opts
}

#[cfg(target_os = "linux")]
#[test]
fn linux_wire_fail_closed_spaces_symlinks_and_include_denials() {
    let dir = TempDir::new("linux");
    let hdr_dir = dir.0.join("headers with spaces");
    let real_hdr_dir = dir.0.join("real target dir");
    let inc_target = dir.0.join("inc target with spaces");
    let inc_link = dir.0.join("inc link");
    let secret_dir = dir.0.join("secret dir");
    let out_dir = dir.0.join("out dir");
    let non_exec = dir.0.join("not_exec_helper");
    let sym_non_exec = dir.0.join("sym_non_exec");
    let dangling_sym = dir.0.join("dangling_sym");
    for d in [&hdr_dir, &real_hdr_dir, &inc_target, &secret_dir, &out_dir] {
        fs::create_dir_all(d).expect("mkdir");
    }
    std::os::unix::fs::symlink(&inc_target, &inc_link).expect("symlink inc");
    fs::write(&non_exec, "#!/bin/sh\nexit 0\n").expect("write non_exec");
    std::os::unix::fs::symlink(&non_exec, &sym_non_exec).expect("symlink non_exec");
    std::os::unix::fs::symlink(dir.0.join("does_not_exist"), &dangling_sym).expect("dangling");

    fs::write(inc_target.join("extra.h"), "typedef int rev_i32;\n").expect("write extra");
    fs::write(hdr_dir.join("sym_sib.h"), "int rev_sib(int x);\n").expect("write sym_sib");
    let real_hdr = real_hdr_dir.join("real_api.h");
    fs::write(
        &real_hdr,
        "#include \"extra.h\"\n#include \"sym_sib.h\"\nrev_i32 rev_add(rev_i32 a, rev_i32 b);\n",
    )
    .expect("write real_hdr");
    let sym_hdr = hdr_dir.join("sym_api.h");
    std::os::unix::fs::symlink(&real_hdr, &sym_hdr).expect("symlink hdr");

    let secret_hdr = secret_dir.join("secret.h");
    fs::write(&secret_hdr, "typedef int secret_t;\nint leaked_secret(void);\n").expect("write secret");
    let link_to_secret = inc_target.join("link_to_secret.h");
    std::os::unix::fs::symlink(&secret_hdr, &link_to_secret).expect("symlink secret");
    let esc_abs = hdr_dir.join("esc_abs.h");
    fs::write(
        &esc_abs,
        format!("#include \"{}\"\nsecret_t use_secret(void);\n", secret_hdr.display()),
    )
    .expect("esc_abs");
    let esc_rel = hdr_dir.join("esc_rel.h");
    fs::write(
        &esc_rel,
        "#include \"../secret dir/secret.h\"\nsecret_t use_secret(void);\n",
    )
    .expect("esc_rel");
    let esc_link = hdr_dir.join("esc_link.h");
    fs::write(&esc_link, "#include \"link_to_secret.h\"\nsecret_t use_secret(void);\n")
        .expect("esc_link");
    let esc_passwd = hdr_dir.join("esc_passwd.h");
    fs::write(&esc_passwd, "#include \"/etc/passwd\"\n").expect("esc_passwd");
    let esc_hosts = hdr_dir.join("esc_hosts.h");
    fs::write(&esc_hosts, "#include \"/etc/hosts\"\n").expect("esc_hosts");
    let out_secret = out_dir.join("out_secret.h");
    fs::write(&out_secret, "typedef int out_secret_t;\nout_secret_t out_dir_secret(void);\n")
        .expect("write out_secret");
    let esc_out = hdr_dir.join("esc_out.h");
    fs::write(
        &esc_out,
        format!("#include \"{}\"\nout_secret_t use_out_secret(void);\n", out_secret.display()),
    )
    .expect("esc_out");

    let cpp_hdr = hdr_dir.join("api.hpp");
    fs::write(
        &cpp_hdr,
        "#include <span>\nint rev_sum(std::span<const int> xs);\n",
    )
    .expect("write cpp_hdr");
    let cpp_esc = hdr_dir.join("esc.hpp");
    fs::write(
        &cpp_esc,
        format!("#include \"{}\"\nsecret_t use_cpp_secret(void);\n", secret_hdr.display()),
    )
    .expect("cpp_esc");
    let cpp_esc_rel = hdr_dir.join("esc_rel.hpp");
    fs::write(
        &cpp_esc_rel,
        "#include \"../secret dir/secret.h\"\nsecret_t use_cpp_secret(void);\n",
    )
    .expect("cpp_esc_rel");

    let orig = std::env::var_os("SLIME_BINDGEN_SANDBOX");
    let restore = |v: Option<&std::ffi::OsStr>| match v {
        Some(val) => std::env::set_var("SLIME_BINDGEN_SANDBOX", val),
        None => std::env::remove_var("SLIME_BINDGEN_SANDBOX"),
    };

    // 1. Missing helper when unset must fail closed (never silently run unconfined).
    std::env::remove_var("SLIME_BINDGEN_SANDBOX");
    let missing_c = bind_header(&c_opts(&sym_hdr, vec![inc_link.clone()], &out_dir, true))
        .expect_err("unset helper must fail closed for C");
    assert!(
        missing_c.to_string().contains("slime-bindgen-sandbox"),
        "unexpected missing-helper C error: {missing_c}"
    );
    let missing_cpp = bind_cpp_header(&cpp_opts(&cpp_hdr, vec![inc_link.clone()], true))
        .expect_err("unset helper must fail closed for C++");
    assert!(
        missing_cpp.to_string().contains("slime-bindgen-sandbox"),
        "unexpected missing-helper C++ error: {missing_cpp}"
    );

    // 2. Invalid SLIME_BINDGEN_SANDBOX overrides must fail closed without fallback.
    let rel = "tools/toolchain/slime-bindgen-sandbox";
    let nonexistent = dir.0.join("missing-sandbox");
    for bad in [
        std::ffi::OsStr::new(""),
        std::ffi::OsStr::new(rel),
        nonexistent.as_os_str(),
        dir.0.as_os_str(),
        non_exec.as_os_str(),
        sym_non_exec.as_os_str(),
        dangling_sym.as_os_str(),
    ] {
        std::env::set_var("SLIME_BINDGEN_SANDBOX", bad);
        let err = bind_header(&c_opts(&sym_hdr, vec![inc_link.clone()], &out_dir, true))
            .expect_err("invalid SLIME_BINDGEN_SANDBOX must fail closed for C");
        assert!(
            err.to_string().contains("SLIME_BINDGEN_SANDBOX"),
            "unexpected C override error for {bad:?}: {err}"
        );
        let cpp_err = bind_cpp_header(&cpp_opts(&cpp_hdr, vec![inc_link.clone()], true))
            .expect_err("invalid SLIME_BINDGEN_SANDBOX must fail closed for C++");
        assert!(
            cpp_err.to_string().contains("SLIME_BINDGEN_SANDBOX"),
            "unexpected C++ override error for {bad:?}: {cpp_err}"
        );
    }

    // 3. Unconfined control proves escape headers are valid C/C++ when sandbox is off.
    for ctrl in [&esc_abs, &esc_rel, &esc_link] {
        let ctrl_bound = bind_header(&c_opts(ctrl, vec![inc_link.clone()], &out_dir, false))
            .expect("unconfined control header should parse");
        assert!(
            ctrl_bound.header.functions.iter().any(|f| f.name == "use_secret"),
            "control header {} did not expose use_secret: {}",
            ctrl.display(),
            ctrl_bound.slime_source
        );
    }
    for ctrl_cpp in [&cpp_esc, &cpp_esc_rel] {
        let ctrl_bound = bind_cpp_header(&cpp_opts(ctrl_cpp, vec![inc_link.clone()], false))
            .expect("unconfined C++ control header should parse");
        assert!(
            ctrl_bound.functions.iter().any(|f| f.name == "use_cpp_secret"),
            "control C++ header {} did not expose use_cpp_secret: {}",
            ctrl_cpp.display(),
            ctrl_bound.slime_source
        );
    }

    // 4. With a valid helper, spaces + symlinked header (+ sibling) + symlinked -I + C++20 succeed.
    let valid_helper = orig
        .as_deref()
        .expect("set SLIME_BINDGEN_SANDBOX to compiled slime-bindgen-sandbox for live E2B check");
    std::env::set_var("SLIME_BINDGEN_SANDBOX", valid_helper);

    let bound = bind_header(&c_opts(&sym_hdr, vec![inc_link.clone()], &out_dir, true))
        .expect("confined symlinked header with spaces and symlinked -I");
    assert!(bound.slime_source.contains("rev_add"), "{}", bound.slime_source);

    let cpp_bound = bind_cpp_header(&cpp_opts(&cpp_hdr, vec![inc_link.clone()], true))
        .expect("confined C++20 header with std::span");
    assert!(cpp_bound.slime_source.contains("rev_sum"), "{}", cpp_bound.slime_source);

    // 5. Out-of-scope #includes (secret abs, ../ rel, symlink escape, /etc/passwd, /etc/hosts, C++)
    //    must be denied by Landlock (not merely fail for unrelated reasons).
    for blocked in [&esc_abs, &esc_rel, &esc_link, &esc_passwd, &esc_hosts] {
        let err = bind_header(&c_opts(blocked, vec![inc_link.clone()], &out_dir, true))
            .expect_err(&format!("expected out-of-scope include denial for {}", blocked.display()));
        let msg = err.to_string();
        eprintln!("DENIED_C {}: {msg}", blocked.file_name().and_then(|s| s.to_str()).unwrap_or("?"));
        assert!(
            msg.contains("Permission denied")
                || msg.contains("Operation not permitted")
                || msg.contains("cannot open"),
            "expected OS denial error for {}, got: {msg}",
            blocked.display()
        );
    }
    for blocked_cpp in [&cpp_esc, &cpp_esc_rel] {
        let cpp_err = bind_cpp_header(&cpp_opts(blocked_cpp, vec![inc_link.clone()], true))
            .expect_err(&format!("expected C++ out-of-scope include denial for {}", blocked_cpp.display()));
        let msg = cpp_err.to_string();
        eprintln!("DENIED_CPP {}: {msg}", blocked_cpp.file_name().and_then(|s| s.to_str()).unwrap_or("?"));
        assert!(
            msg.contains("Permission denied")
                || msg.contains("Operation not permitted")
                || msg.contains("cannot open"),
            "expected C++ OS denial error for {}, got: {msg}",
            blocked_cpp.display()
        );
    }

    // 6. Report whether out_dir (passed as --rw by bind.rs) lets clang #include from it.
    let out_res = bind_header(&c_opts(&esc_out, vec![inc_link], &out_dir, true));
    eprintln!("OUT_DIR_INCLUDE_CHECK_IS_OK={}", out_res.is_ok());

    restore(orig.as_deref());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_sandbox_exec_non_regression_spaces_symlinks_and_cpp20() {
    let dir = TempDir::new("macos");
    let hdr_dir = dir.0.join("headers with spaces");
    let inc_target = dir.0.join("inc target with spaces");
    let inc_link = dir.0.join("inc link");
    let out_dir = dir.0.join("out dir");
    for d in [&hdr_dir, &inc_target, &out_dir] {
        fs::create_dir_all(d).expect("mkdir");
    }
    std::os::unix::fs::symlink(&inc_target, &inc_link).expect("symlink inc");
    fs::write(inc_target.join("extra.h"), "typedef int rev_i32;\n").expect("write extra");
    let hdr = hdr_dir.join("api.h");
    fs::write(&hdr, "#include \"extra.h\"\nrev_i32 rev_add(rev_i32 a, rev_i32 b);\n").expect("write hdr");
    let bound = bind_header(&c_opts(&hdr, vec![inc_link.clone()], &out_dir, true))
        .expect("macOS confined bind_header");
    assert!(bound.slime_source.contains("rev_add"), "{}", bound.slime_source);

    let cpp_hdr = hdr_dir.join("api.hpp");
    fs::write(&cpp_hdr, "#include <span>\nint rev_sum(std::span<const int> xs);\n").expect("write cpp");
    let cpp_bound = bind_cpp_header(&cpp_opts(&cpp_hdr, vec![inc_link], true))
        .expect("macOS confined bind_cpp_header");
    assert!(cpp_bound.slime_source.contains("rev_sum"), "{}", cpp_bound.slime_source);
}
