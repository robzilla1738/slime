//! End-to-end tests for `sandbox_bindgen = true` wiring (`sandbox-exec` on macOS,
//! `slime-bindgen-sandbox` on Linux).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::bind::{bind_header, BindOptions};
use slime_interop::cpp_bind::{bind_cpp_header, CppBindOptions};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_p07_linux_wire_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bindgen_sandbox_control_and_linux_wiring() {
    let dir = TempDir::new("ctrl");
    let hdr_dir = dir.0.join("hdr");
    let inc_dir = dir.0.join("inc");
    let out_dir = dir.0.join("out");
    fs::create_dir_all(&hdr_dir).expect("mkdir hdr");
    fs::create_dir_all(&inc_dir).expect("mkdir inc");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    fs::write(hdr_dir.join("local.h"), "typedef int local_int;\nint local_fn(int x);\n")
        .expect("write local.h");
    fs::write(inc_dir.join("ext.h"), "typedef int ext_int;\nint ext_fn(int y);\n")
        .expect("write ext.h");
    let hdr = hdr_dir.join("api.h");
    fs::write(
        &hdr,
        "#include \"local.h\"\n#include \"ext.h\"\nlocal_int api_fn(ext_int z);\n",
    )
    .expect("write api.h");

    #[cfg(target_os = "macos")]
    {
        let mut opts = BindOptions::new(&hdr, "wire_ctrl", &out_dir);
        opts.include_dirs.push(inc_dir.clone());
        opts.sandbox_bindgen = true;
        let bound = bind_header(&opts).expect("macOS sandbox-exec bind_header must pass");
        assert!(bound.header.functions.iter().any(|f| f.name == "api_fn"));
        assert!(!bound.header.functions.iter().any(|f| f.name == "local_fn"));
        assert!(!bound.header.functions.iter().any(|f| f.name == "ext_fn"));

        let cpp_hdr = hdr_dir.join("api.hpp");
        fs::write(
            &cpp_hdr,
            "#include <string_view>\ninline int cpp_len(std::string_view s) noexcept { return (int)s.size(); }\n",
        )
        .expect("write api.hpp");
        let mut cpp_opts = CppBindOptions::new(&cpp_hdr, "wire_cpp");
        cpp_opts.std = "c++20".to_owned();
        cpp_opts.sandbox_bindgen = true;
        let cpp_bound =
            bind_cpp_header(&cpp_opts).expect("macOS sandbox-exec bind_cpp_header must pass");
        assert!(cpp_bound.functions.iter().any(|f| f.name == "cpp_len"));
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;
        use std::sync::Mutex;

        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK.lock().expect("env lock");

        struct EnvRestore {
            prev: Option<std::ffi::OsString>,
        }
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                match &self.prev {
                    Some(v) => std::env::set_var("SLIME_BINDGEN_SANDBOX", v),
                    None => std::env::remove_var("SLIME_BINDGEN_SANDBOX"),
                }
            }
        }
        let _restore = EnvRestore {
            prev: std::env::var_os("SLIME_BINDGEN_SANDBOX"),
        };

        let mut opts = BindOptions::new(&hdr, "wire_linux", &out_dir);
        opts.include_dirs.push(inc_dir.clone());
        opts.sandbox_bindgen = true;

        let cpp_hdr = hdr_dir.join("api.hpp");
        fs::write(
            &cpp_hdr,
            "#include <span>\n#include <string_view>\ninline int cpp_len(std::string_view s) noexcept { return (int)s.size(); }\n",
        )
        .expect("write api.hpp");
        let mut cpp_opts = CppBindOptions::new(&cpp_hdr, "wire_cpp");
        cpp_opts.std = "c++20".to_owned();
        cpp_opts.sandbox_bindgen = true;

        // 1. Missing helper fails closed with clear message mentioning slime-bindgen-sandbox.
        std::env::remove_var("SLIME_BINDGEN_SANDBOX");
        let err = bind_header(&opts)
            .expect_err("missing slime-bindgen-sandbox must fail closed")
            .to_string();
        assert!(
            err.contains("slime-bindgen-sandbox"),
            "unexpected missing-helper error: {err}"
        );
        let cpp_err = bind_cpp_header(&cpp_opts)
            .expect_err("missing slime-bindgen-sandbox must fail closed for bind_cpp_header")
            .to_string();
        assert!(
            cpp_err.contains("slime-bindgen-sandbox"),
            "unexpected missing-helper C++ error: {cpp_err}"
        );

        // 2. Invalid explicit SLIME_BINDGEN_SANDBOX overrides fail closed.
        let non_exec = dir.0.join("not_exec");
        fs::write(&non_exec, "#!/bin/sh\nexit 0\n").expect("write non_exec");
        let mut perms = fs::metadata(&non_exec).expect("meta").permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&non_exec, perms).expect("chmod 644");
        for bad in [
            std::ffi::OsString::from(""),
            std::ffi::OsString::from("relative/slime-bindgen-sandbox"),
            dir.0.join("missing-sandbox").into_os_string(),
            non_exec.into_os_string(),
        ] {
            std::env::set_var("SLIME_BINDGEN_SANDBOX", &bad);
            let err = bind_header(&opts)
                .expect_err("invalid SLIME_BINDGEN_SANDBOX must fail closed")
                .to_string();
            assert!(
                err.contains("SLIME_BINDGEN_SANDBOX"),
                "expected SLIME_BINDGEN_SANDBOX error for {bad:?}, got: {err}"
            );
        }

        // 3. Build real tools/toolchain/slime_bindgen_sandbox.c and wrap it to capture argv.
        let sbx_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/toolchain/slime_bindgen_sandbox.c");
        let sbx_bin = dir.0.join("slime-bindgen-sandbox");
        let cc_status = Command::new("clang")
            .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror"])
            .arg(&sbx_src)
            .arg("-o")
            .arg(&sbx_bin)
            .status()
            .expect("compile slime_bindgen_sandbox.c");
        assert!(cc_status.success(), "slime_bindgen_sandbox.c build failed");

        let argv_log = dir.0.join("sandbox_argv.log");
        let wrapper = dir.0.join("wrap-sandbox.sh");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\n: > '{}'\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\nexec '{}' \"$@\"\n",
                argv_log.display(),
                argv_log.display(),
                sbx_bin.display(),
            ),
        )
        .expect("write wrapper");
        let mut wperms = fs::metadata(&wrapper).expect("meta").permissions();
        wperms.set_mode(0o755);
        fs::set_permissions(&wrapper, wperms).expect("chmod 755");

        // 4. Confined bind_header succeeds with local.h and -I ext.h.
        std::env::set_var("SLIME_BINDGEN_SANDBOX", &wrapper);
        let bound = bind_header(&opts).expect("confined Linux bind_header must pass");
        assert!(bound.header.functions.iter().any(|f| f.name == "api_fn"));
        assert!(!bound.header.functions.iter().any(|f| f.name == "local_fn"));
        assert!(!bound.header.functions.iter().any(|f| f.name == "ext_fn"));

        // Inspect exact --ro / --rw arguments emitted for bind_header.
        let logged: Vec<String> = fs::read_to_string(&argv_log)
            .expect("read argv log")
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        let mut ro_args = Vec::new();
        let mut rw_args = Vec::new();
        let mut i = 0;
        while i < logged.len() && logged[i] != "--" {
            match logged[i].as_str() {
                "--ro" => {
                    ro_args.push(logged[i + 1].clone());
                    i += 2;
                }
                "--rw" => {
                    rw_args.push(logged[i + 1].clone());
                    i += 2;
                }
                other => panic!("unexpected sandbox flag: {other}"),
            }
        }
        assert!(ro_args.contains(&hdr_dir.to_string_lossy().into_owned()));
        assert!(ro_args.contains(&inc_dir.to_string_lossy().into_owned()));
        assert!(rw_args.contains(&out_dir.to_string_lossy().into_owned()));
        assert!(rw_args.contains(&"/dev/null".to_owned()));
        assert!(!rw_args.contains(&hdr_dir.to_string_lossy().into_owned()));
        assert!(!rw_args.contains(&inc_dir.to_string_lossy().into_owned()));
        assert!(!ro_args.contains(&"/".to_owned()));
        assert!(!rw_args.contains(&"/".to_owned()));
        assert!(!rw_args.contains(&"/tmp".to_owned()));

        // 5. Out-of-scope #include is blocked by Landlock.
        let secret_dir = dir.0.join("secret");
        fs::create_dir_all(&secret_dir).expect("mkdir secret");
        let secret_hdr = secret_dir.join("secret.h");
        fs::write(&secret_hdr, "int leaked(void);\n").expect("write secret.h");
        let evil_hdr = hdr_dir.join("evil.h");
        fs::write(
            &evil_hdr,
            format!("#include \"{}\"\n", secret_hdr.display()),
        )
        .expect("write evil.h");
        let mut evil_opts = BindOptions::new(&evil_hdr, "evil_linux", &out_dir);
        evil_opts.sandbox_bindgen = true;
        let evil_err = bind_header(&evil_opts)
            .expect_err("out-of-scope #include must be denied under Landlock")
            .to_string();
        assert!(
            evil_err.contains("secret.h")
                && (evil_err.contains("Permission denied")
                    || evil_err.contains("not found")
                    || evil_err.contains("cannot open")),
            "unexpected out-of-scope include error: {evil_err}"
        );

        // 6. Replay the exact --ro/--rw policy emitted by slime-interop to prove
        //    read, write, truncate, and network escapes are all blocked.
        let policy_args: Vec<&str> = logged[..i].iter().map(String::as_str).collect();
        let ro_target = hdr_dir.join("local.h");
        let ro_before = fs::read_to_string(&ro_target).expect("read local.h");
        let secret_before = fs::read_to_string(&secret_hdr).expect("read secret.h");
        let probe = Command::new(&sbx_bin)
            .args(&policy_args)
            .args([
                "--",
                "python3",
                "-c",
                r#"import errno, os, socket, sys
secret, ro_file, out_dir = sys.argv[1:4]

def must_block(label, fn):
    try:
        fn()
    except OSError as e:
        assert e.errno in (errno.EACCES, errno.EPERM), (label, e)
    else:
        raise AssertionError(label + " was not blocked")

must_block("read_secret", lambda: open(secret, "r").read())
must_block("write_secret", lambda: open(secret, "w").write("pwn"))
must_block("truncate_secret", lambda: os.truncate(secret, 0))
must_block("write_ro", lambda: open(ro_file, "w").write("pwn"))
must_block("truncate_ro", lambda: os.truncate(ro_file, 0))
must_block("tcp_bind", lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM).bind(("127.0.0.1", 0)))
must_block("tcp_connect", lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM).connect(("127.0.0.1", 1)))
open(os.path.join(out_dir, "ok.txt"), "w").write("ok")
print("LINUX_BINDGEN_POLICY_DENY_OK")
"#,
            ])
            .arg(&secret_hdr)
            .arg(&ro_target)
            .arg(&out_dir)
            .output()
            .expect("run sandbox policy probe");
        assert!(
            probe.status.success(),
            "policy probe failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&probe.stdout),
            String::from_utf8_lossy(&probe.stderr)
        );
        assert!(String::from_utf8_lossy(&probe.stdout).contains("LINUX_BINDGEN_POLICY_DENY_OK"));
        assert_eq!(fs::read_to_string(&ro_target).expect("re-read"), ro_before);
        assert_eq!(
            fs::read_to_string(&secret_hdr).expect("re-read"),
            secret_before
        );
        assert_eq!(
            fs::read_to_string(out_dir.join("ok.txt")).expect("read ok.txt"),
            "ok"
        );

        // 7. Confined C++20 bind_cpp_header succeeds via SLIME_BINDGEN_SANDBOX.
        let cpp_bound =
            bind_cpp_header(&cpp_opts).expect("confined Linux bind_cpp_header must pass");
        assert!(cpp_bound.functions.iter().any(|f| f.name == "cpp_len"));
    }
}
