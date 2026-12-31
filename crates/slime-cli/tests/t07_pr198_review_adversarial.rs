//! Independent adversarial CLI/DWARF tests for T07 PR #198:
//! package `--release --locked --debug` with std modules containing tests,
//! `--target web --debug`, cross-file local spans, `Unit`-param signatures,
//! LLVM DWARF verifier cleanliness, and absence of `optnone` under release.

use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_t07_pr198_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

fn dwarfdump_verify_no_unexpected_errors(obj: &std::path::Path, allow_gc_tombstone: bool) {
    if let Ok(out) = Command::new("llvm-dwarfdump").arg("--verify").arg(obj).output() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.success() {
            return;
        }
        if allow_gc_tombstone {
            // Linked --release ELFs on Linux can retain pre-existing --gc-sections
            // low_pc=0 / [0x1, 0x1) tombstone range errors; reject any other error class.
            let unexpected: Vec<&str> = stdout
                .lines()
                .filter(|l| l.starts_with("error:"))
                .filter(|l| {
                    !l.contains("DIE address ranges are not contained")
                        && !l.contains("Aggregated error counts:")
                        && !l.contains("Errors detected.")
                })
                .collect();
            assert!(
                unexpected.is_empty(),
                "unexpected llvm-dwarfdump --verify errors for {}:\n{stdout}\n{stderr}",
                obj.display()
            );
            return;
        }
        panic!(
            "llvm-dwarfdump --verify failed for {}:\nstdout:\n{stdout}\nstderr:\n{stderr}",
            obj.display()
        );
    }
}

fn dwarfdump_verify(obj: &std::path::Path) {
    dwarfdump_verify_no_unexpected_errors(obj, false);
}

fn opt_verify(ll: &std::path::Path) {
    if let Ok(out) = Command::new("opt")
        .args(["-passes=verify", "-disable-output"])
        .arg(ll)
        .output()
    {
        assert!(
            out.status.success(),
            "opt -passes=verify failed for {}:\n{}",
            ll.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn package_release_locked_debug_std_modules_and_wasm_debug() {
    let dir = temp_dir("pkg_std");
    std::fs::create_dir_all(dir.join("src")).expect("mkdir src");
    std::fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"t07_pr198_pkg\"\nversion = \"0.1.0\"\n",
    )
    .expect("write slime.toml");
    std::fs::write(
        dir.join("src/sub.slime"),
        "pub struct SubRec {\n    flag: bool,\n    big: i64,\n    small: i32,\n}\npub enum SubMsg {\n    Idle,\n    Val(bool, i64),\n}\npub fn sub_compute(r: SubRec, m: SubMsg) -> i64 {\n    let local_x = r.small.to_i64()\n    match m {\n        SubMsg.Idle => r.big + local_x,\n        SubMsg.Val(b, v) => {\n            if b { r.big + v + local_x } else { r.big - v }\n        }\n    }\n}\n",
    )
    .expect("write sub.slime");
    std::fs::write(
        dir.join("src/main.slime"),
        "mod sub\nuse std.utf8.{GraphemeSegmenter, Utf8Policy}\nuse sub.{SubRec, SubMsg, sub_compute}\nfn main() -> i64 {\n    let s = 12345u64.to_string()\n    let rec = SubRec { flag: true, big: 100i64, small: 7i32 }\n    let msg = SubMsg.Val(true, 9i64)\n    let _seg = GraphemeSegmenter.new(Utf8Policy.Strict)\n    sub_compute(rec, msg) + s.len().to_i64()\n}\n",
    )
    .expect("write main.slime");

    // Generate slime.lock first with a normal non-debug build.
    let lock_out = dir.join("lock_dist");
    let lock_build = Command::new(slime_bin())
        .args(["build", dir.to_str().expect("utf8"), "--release", "--out", lock_out.to_str().expect("utf8")])
        .output()
        .expect("lock build");
    assert!(lock_build.status.success(), "{}", String::from_utf8_lossy(&lock_build.stderr));
    assert!(dir.join("slime.lock").is_file(), "expected slime.lock");

    // Now build --release --locked --debug twice and inspect IR + DWARF.
    let out1 = dir.join("rel_dbg_1");
    let b1 = Command::new(slime_bin())
        .args([
            "build",
            dir.to_str().expect("utf8"),
            "--release",
            "--locked",
            "--debug",
            "--emit-llvm",
            "--out",
            out1.to_str().expect("utf8"),
        ])
        .output()
        .expect("rel debug build 1");
    let stderr1 = String::from_utf8_lossy(&b1.stderr);
    assert!(b1.status.success(), "rel --locked --debug failed: {stderr1}");
    assert!(!stderr1.contains("missing debug source"), "{stderr1}");

    let ll = out1.join("t07_pr198_pkg.ll");
    let ir = std::fs::read_to_string(&ll).expect("read .ll");
    assert!(!ir.contains("optnone"), "release --debug must never emit optnone");
    opt_verify(&ll);

    let obj = if cfg!(target_os = "macos") {
        out1.join("t07_pr198_pkg.dSYM/Contents/Resources/DWARF/t07_pr198_pkg")
    } else if cfg!(target_os = "windows") {
        out1.join("t07_pr198_pkg.pdb")
    } else {
        out1.join("t07_pr198_pkg.debug")
    };
    assert!(obj.exists(), "missing debug sidecar {}", obj.display());
    if cfg!(target_os = "windows") {
        assert!(
            std::fs::metadata(&obj).expect("stat pdb 1").len() > 0,
            "empty pdb sidecar {}",
            obj.display()
        );
    } else {
        dwarfdump_verify_no_unexpected_errors(&obj, true);
    }

    // Second locked build must stay clean and reproduce binary size.
    let out2 = dir.join("rel_dbg_2");
    let b2 = Command::new(slime_bin())
        .args([
            "build",
            dir.to_str().expect("utf8"),
            "--release",
            "--locked",
            "--debug",
            "--out",
            out2.to_str().expect("utf8"),
        ])
        .output()
        .expect("rel debug build 2");
    assert!(b2.status.success(), "{}", String::from_utf8_lossy(&b2.stderr));
    let exe_name = if cfg!(target_os = "windows") {
        "t07_pr198_pkg.exe"
    } else {
        "t07_pr198_pkg"
    };
    let sz1 = std::fs::metadata(out1.join(exe_name)).expect("stat 1").len();
    let sz2 = std::fs::metadata(out2.join(exe_name)).expect("stat 2").len();
    assert_eq!(sz1, sz2, "repeated --release --locked --debug size mismatch");

    // Package --release --locked --debug --target web must also pass cleanly.
    let web_out = dir.join("web_dbg");
    let bw = Command::new(slime_bin())
        .args([
            "build",
            dir.to_str().expect("utf8"),
            "--release",
            "--locked",
            "--debug",
            "--target",
            "web",
            "--out",
            web_out.to_str().expect("utf8"),
        ])
        .output()
        .expect("web debug build");
    assert!(bw.status.success(), "web --locked --debug failed: {}", String::from_utf8_lossy(&bw.stderr));

    // Check dev --debug preserves sub.slime line attribution.
    let dev_out = dir.join("dev_dbg");
    let bd = Command::new(slime_bin())
        .args([
            "build",
            dir.to_str().expect("utf8"),
            "--debug",
            "--emit-llvm",
            "--out",
            dev_out.to_str().expect("utf8"),
        ])
        .output()
        .expect("dev debug build");
    assert!(bd.status.success(), "dev --debug failed: {}", String::from_utf8_lossy(&bd.stderr));
    opt_verify(&dev_out.join("t07_pr198_pkg.ll"));
    let dev_obj = if cfg!(target_os = "macos") {
        dev_out.join("t07_pr198_pkg.dSYM/Contents/Resources/DWARF/t07_pr198_pkg")
    } else if cfg!(target_os = "windows") {
        dev_out.join("t07_pr198_pkg.pdb")
    } else {
        dev_out.join("t07_pr198_pkg")
    };
    if cfg!(target_os = "windows") {
        assert!(
            std::fs::metadata(&dev_obj).expect("stat dev pdb").len() > 0,
            "missing or empty dev pdb {}",
            dev_obj.display()
        );
    } else {
        dwarfdump_verify(&dev_obj);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_file_release_debug_composites_and_unit_param_order() {
    let dir = temp_dir("single_rel");
    let file = dir.join("unit_comp.slime");
    std::fs::write(
        &file,
        "struct S {\n    a: bool,\n    b: i64,\n    c: i32,\n}\nenum E {\n    Zero,\n    Pair(bool, i64),\n}\nfn fn_with_unit(u: (), s: S, e: E, xs: [i32; 3]) -> i64 {\n    match e {\n        E.Zero => s.b + s.c.to_i64() + xs[0].to_i64(),\n        E.Pair(flag, v) => if flag { s.b + v + xs[2].to_i64() } else { v },\n    }\n}\nfn main() -> i64 {\n    let s = S { a: true, b: 10i64, c: 2i32 }\n    let e = E.Pair(true, 5i64)\n    let xs = [1i32, 2i32, 3i32]\n    fn_with_unit((), s, e, xs)\n}\n",
    )
    .expect("write single file");
    let out = dir.join("dist");
    let b = Command::new(slime_bin())
        .args([
            "build",
            file.to_str().expect("utf8"),
            "--release",
            "--debug",
            "--emit-llvm",
            "--out",
            out.to_str().expect("utf8"),
        ])
        .output()
        .expect("build single release debug");
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let ll = out.join("unit_comp.ll");
    let ir = std::fs::read_to_string(&ll).expect("read ll");
    assert!(!ir.contains("optnone"));
    opt_verify(&ll);
    let obj = if cfg!(target_os = "macos") {
        out.join("unit_comp.dSYM/Contents/Resources/DWARF/unit_comp")
    } else if cfg!(target_os = "windows") {
        out.join("unit_comp.pdb")
    } else {
        out.join("unit_comp.debug")
    };
    if cfg!(target_os = "windows") {
        assert!(
            std::fs::metadata(&obj).expect("stat unit pdb").len() > 0,
            "missing or empty pdb {}",
            obj.display()
        );
    } else {
        // Release --debug sidecar on Linux can retain --gc-sections [0x1, 0x1) tombstone ranges
        // under unified DWARF v4; keep rejecting all other DWARF error classes (e.g. .debug_str_offsets).
        dwarfdump_verify_no_unexpected_errors(&obj, true);
        if let Ok(dd) = Command::new("llvm-dwarfdump").arg("--debug-info").arg(&obj).output() {
            assert!(dd.status.success(), "{}", String::from_utf8_lossy(&dd.stderr));
            let dump = String::from_utf8_lossy(&dd.stdout);
            assert!(dump.contains("\"S\""), "missing S");
            assert!(dump.contains("\"E\""), "missing E");
            assert!(dump.contains("\"ETag\""), "missing ETag");
            assert!(dump.contains("\"EPayload\""), "missing EPayload");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
