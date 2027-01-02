use super::{parse_and_maybe_strip_wasm, unique_temp_dir, WasmLinkSymbol};
use std::collections::HashSet;
use std::fs;
use std::thread;

#[test]
fn explicit_windows_abi_overrides_the_host() {
    use super::discovery::uses_msvc_abi;
    for host_msvc in [false, true] {
        assert_eq!(uses_msvc_abi("", host_msvc), host_msvc);
        assert!(uses_msvc_abi("x86_64-pc-windows-msvc", host_msvc));
        assert!(!uses_msvc_abi("x86_64-pc-windows-gnu", host_msvc));
        assert!(!uses_msvc_abi("x86_64-unknown-linux-gnu", host_msvc));
        assert!(!uses_msvc_abi("arm64-apple-darwin", host_msvc));
    }
}

fn push_leb(out: &mut Vec<u8>, mut n: usize) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    push_leb(out, payload.len());
    out.extend_from_slice(payload);
}

fn push_name(out: &mut Vec<u8>, name: &str) {
    push_leb(out, name.len());
    out.extend_from_slice(name.as_bytes());
}

#[test]
fn finalized_wasm_symbols_match_code_offsets_and_strip_custom_sections() {
    let mut wasm = b"\0asm\x01\0\0\0".to_vec();
    // Import section (id 2): 1 imported function ("env"."imp") -> defined funcs start at index 1.
    let mut imp = vec![1];
    push_name(&mut imp, "env");
    push_name(&mut imp, "imp");
    imp.push(0);
    imp.push(0);
    push_section(&mut wasm, 2, &imp);
    // Export section (id 7): export func 2 as "entry_alias" (overridden by `name` section) and func 1 as "helper_exp".
    let mut exp = vec![2];
    push_name(&mut exp, "helper_exp");
    exp.extend_from_slice(&[0, 1]);
    push_name(&mut exp, "entry_alias");
    exp.extend_from_slice(&[0, 2]);
    push_section(&mut wasm, 7, &exp);
    // Code section (id 10): 2 defined bodies (4 B total at offset 1, 5 B total at offset 5).
    let code = [2, 3, 0, 0x41, 0x0b, 4, 0, 0x41, 0x07, 0x0b];
    push_section(&mut wasm, 10, &code);
    let core_len = wasm.len();
    // Custom `name` section (id 0): subsection 1 names func 2 as "entry" (leaving func 1 to export fallback).
    let mut sub = vec![1, 2];
    push_name(&mut sub, "entry");
    let mut name_sec = Vec::new();
    push_name(&mut name_sec, "name");
    name_sec.push(1);
    push_leb(&mut name_sec, sub.len());
    name_sec.extend_from_slice(&sub);
    push_section(&mut wasm, 0, &name_sec);
    // Extra custom section that must also be stripped.
    let mut prod = Vec::new();
    push_name(&mut prod, "producers");
    prod.push(0);
    push_section(&mut wasm, 0, &prod);

    let mut syms = Vec::new();
    let stripped = parse_and_maybe_strip_wasm(&wasm, true, Some(&mut syms))
        .expect("valid finalized wasm")
        .expect("stripped bytes");
    assert_eq!(stripped, &wasm[..core_len]);
    assert_eq!(
        syms,
        vec![
            WasmLinkSymbol { offset: 1, bytes: 4, name: "helper_exp".to_owned() },
            WasmLinkSymbol { offset: 5, bytes: 5, name: "entry".to_owned() },
        ]
    );
    // Unstripped debug path leaves module untouched.
    let mut dbg_syms = Vec::new();
    assert!(parse_and_maybe_strip_wasm(&wasm, false, Some(&mut dbg_syms))
        .expect("debug parse")
        .is_none());
    assert_eq!(dbg_syms, syms);
    // Truncated section fails explicitly.
    assert!(parse_and_maybe_strip_wasm(&wasm[..wasm.len() - 1], true, Some(&mut Vec::new())).is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn http_source_follows_the_running_checkout() {
    let temp = unique_temp_dir("slime_ffi_source");
    let old = temp.join("old");
    let current = temp.join("current");
    for root in [&old, &current] {
        let ffi = root.join("crates/slime-net/ffi");
        fs::create_dir_all(&ffi).expect("create source fixture");
        fs::create_dir_all(root.join("crates/slime-llvm"))
            .expect("create compiler fixture");
        fs::write(ffi.join("Cargo.toml"), "[package]\nname = \"fixture\"\n")
            .expect("write source fixture");
    }
    let exe = current.join("target/release/slime");
    let build = old.join("crates/slime-llvm");
    assert_eq!(
        super::source_net_ffi_root(&exe, &build),
        Some(current.join("crates/slime-net/ffi"))
    );
    fs::remove_file(current.join("crates/slime-net/ffi/Cargo.toml"))
        .expect("remove current fixture");
    assert_eq!(
        super::source_net_ffi_root(&exe, &build),
        Some(build.join("../slime-net/ffi"))
    );
    fs::remove_dir_all(temp).expect("remove source fixtures");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn nested_target_dir_does_not_pick_outer_checkout() {
    let temp = unique_temp_dir("slime_ffi_nested");
    let outer = temp.join("repo");
    let worktree = outer.join("worktrees/topic");
    for root in [&outer, &worktree] {
        let ffi = root.join("crates/slime-net/ffi");
        fs::create_dir_all(&ffi).expect("create source fixture");
        fs::create_dir_all(root.join("crates/slime-llvm")).expect("create compiler fixture");
        fs::write(ffi.join("Cargo.toml"), "[package]\nname = \"fixture\"\n")
            .expect("write source fixture");
    }
    let exe = outer.join("targets/topic/debug/slime");
    let build = worktree.join("crates/slime-llvm");
    assert_eq!(
        super::source_net_ffi_root(&exe, &build),
        Some(build.join("../slime-net/ffi"))
    );
    fs::remove_dir_all(temp).expect("remove source fixtures");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn concurrent_http_links_have_private_archives() {
    let build = || {
        let staging = unique_temp_dir("slime_ffi_link");
        let lib = super::ensure_net_ffi_staticlib(&staging).expect("build the HTTP library");
        assert_eq!(lib.parent(), Some(staging.as_path()));
        (staging, lib)
    };
    let other = thread::spawn(build);
    let (first, a) = build();
    let (second, b) = other.join().expect("concurrent build");
    assert_ne!(a, b);
    let bytes = fs::read(a).expect("read first archive after both builds");
    assert!(bytes.starts_with(b"!<arch>\n"));
    assert_eq!(bytes.len(), fs::metadata(b).expect("second archive").len() as usize);
    let _ = fs::remove_dir_all(first);
    let _ = fs::remove_dir_all(second);
}

#[test]
fn unique_temp_dir_never_collides_across_threads() {
    let handles: Vec<_> = (0..8)
        .map(|_| thread::spawn(|| (0..32).map(|_| unique_temp_dir("slime_drv_test")).collect::<Vec<_>>()))
        .collect();
    let mut seen = HashSet::new();
    for h in handles {
        for dir in h.join().expect("thread finished") {
            assert!(seen.insert(dir.clone()), "collision on {}", dir.display());
            let _ = fs::remove_dir_all(&dir);
        }
    }
    assert_eq!(seen.len(), 256);
}

#[test]
fn cross_triple_helpers_ignore_vendor_and_detect_windows() {
    let host = crate::emit::host_triple();
    assert!(!super::is_cross_triple(""));
    assert!(!super::is_cross_triple(host));
    if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        assert!(!super::is_cross_triple("x86_64-unknown-linux-gnu"));
        assert!(!super::is_cross_triple("x86_64-pc-linux-gnu"));
        assert!(super::is_cross_triple("aarch64-unknown-linux-gnu"));
        assert!(super::is_cross_triple("x86_64-pc-windows-gnu"));
        assert!(super::is_cross_triple("x86_64-pc-windows-msvc"));
    } else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        assert!(!super::is_cross_triple("aarch64-apple-darwin"));
        assert!(super::is_cross_triple("x86_64-unknown-linux-gnu"));
        assert!(super::is_cross_triple("aarch64-unknown-linux-gnu"));
        assert!(super::is_cross_triple("x86_64-pc-windows-gnu"));
    }
    assert!(super::is_windows_triple("x86_64-pc-windows-gnu"));
    assert!(super::is_windows_triple("x86_64-pc-windows-msvc"));
    assert!(!super::is_windows_triple("aarch64-unknown-linux-gnu"));
}

#[test]
fn find_windows_accesskit_prefers_flat_prefix_and_handles_release_layout() -> std::io::Result<()> {
    let base = unique_temp_dir("slime_ak_win_test");
    let flat = base.join("flat");
    fs::create_dir_all(flat.join("include"))?;
    fs::create_dir_all(flat.join("lib"))?;
    fs::write(flat.join("include/accesskit.h"), "")?;
    fs::write(flat.join("lib/libaccesskit.a"), "")?;

    let rel = base.join("release");
    fs::create_dir_all(rel.join("include"))?;
    fs::create_dir_all(rel.join("lib/windows/x86_64/mingw/shared"))?;
    fs::write(rel.join("include/accesskit.h"), "")?;
    fs::write(rel.join("lib/windows/x86_64/mingw/shared/libaccesskit.a"), "")?;

    assert_eq!(
        super::find_windows_accesskit("x86_64-pc-windows-gnu", &[flat.clone(), rel.clone()]),
        Some((flat.join("include"), flat.join("lib")))
    );
    assert_eq!(
        super::find_windows_accesskit("x86_64-pc-windows-gnu", std::slice::from_ref(&rel)),
        Some((rel.join("include"), rel.join("lib/windows/x86_64/mingw/shared")))
    );
    assert_eq!(
        super::find_windows_accesskit("aarch64-pc-windows-gnu", &[rel]),
        None
    );
    fs::remove_dir_all(&base)
}

#[test]
fn ir_needs_libm_skips_pure_integer_programs_and_detects_math_refs() {
    let empty_cr: Vec<std::path::PathBuf> = Vec::new();
    let pure_ir = "define i32 @main() { ret i32 0 }\n";
    let pure_syms = super::ir_referenced_symbols(pure_ir);
    assert!(!super::ir_needs_libm(pure_ir, &pure_syms, &empty_cr, None));
    assert!(!super::ir_needs_libm(
        pure_ir,
        &pure_syms,
        &empty_cr,
        Some("int main(void) { return 0; }"),
    ));

    // Comments, quoted strings, labels, and @/% identifiers named `frem` must not trigger `-lm`.
    let decoy_ir = "\
; frem double %a, %b
@s = private constant [11 x i8] c\"x = frem y\\00\"
define i32 @frem(i32 %frem) {
frem:
  ret i32 %frem
}
";
    assert!(!super::ir_needs_libm(
        decoy_ir,
        &super::ir_referenced_symbols(decoy_ir),
        &empty_cr,
        None,
    ));

    let pow_ir = "declare double @llvm.pow.f64(double, double)\ndefine double @f(double %x) { %r = call double @llvm.pow.f64(double %x, double 2.0) ret double %r }\n";
    assert!(super::ir_needs_libm(pow_ir, &super::ir_referenced_symbols(pow_ir), &empty_cr, None));

    let sin_ir = "declare double @sin(double)\ndefine double @f(double %x) { %r = call double @sin(double %x) ret double %r }\n";
    assert!(super::ir_needs_libm(sin_ir, &super::ir_referenced_symbols(sin_ir), &empty_cr, None));

    let cr_ir = "declare double @__slime_cr_sin(double)\ndefine double @f(double %x) { %r = call double @__slime_cr_sin(double %x) ret double %r }\n";
    assert!(super::ir_needs_libm(cr_ir, &super::ir_referenced_symbols(cr_ir), &empty_cr, None));

    let frem_ir = "define double @f(double %a, double %b) { %r = frem double %a, %b ret double %r }\n";
    assert!(super::ir_needs_libm(frem_ir, &super::ir_referenced_symbols(frem_ir), &empty_cr, None));

    let frem_vec_ir = "define <4 x float> @f(<4 x float> %a, <4 x float> %b) { %r = frem fast <4 x float> %a, %b ret <4 x float> %r }\n";
    assert!(super::ir_needs_libm(
        frem_vec_ir,
        &super::ir_referenced_symbols(frem_vec_ir),
        &empty_cr,
        None,
    ));

    assert!(super::ir_needs_libm(pure_ir, &pure_syms, &[std::path::PathBuf::from("cr.o")], None));
    assert!(super::ir_needs_libm(pure_ir, &pure_syms, &empty_cr, Some("#include <math.h>\n")));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn frem_scalar_and_vector_ir_links_libm_without_explicit_fmod_symbol() {
    let dir = unique_temp_dir("slime_b05_frem");
    fs::create_dir_all(&dir).expect("mkdir");
    let out = dir.join("frem_bin");
    let frem_ir = "\
define double @srem(double %a, double %b) {
  %r = frem double %a, %b
  ret double %r
}
define <4 x float> @vrem(<4 x float> %a, <4 x float> %b) {
  %r = frem <4 x float> %a, %b
  ret <4 x float> %r
}
define i32 @main() {
  %d = call double @srem(double 7.5, double 2.0)
  %v = call <4 x float> @vrem(<4 x float> <float 7.5, float 5.5, float 3.5, float 1.5>, <4 x float> <float 2.0, float 2.0, float 2.0, float 2.0>)
  %e = extractelement <4 x float> %v, i32 0
  %ok1 = fcmp oeq double %d, 1.5
  %ok2 = fcmp oeq float %e, 1.5
  %ok = and i1 %ok1, %ok2
  %rc = select i1 %ok, i32 0, i32 1
  ret i32 %rc
}
";
    let res = super::compile_native_with_link_mode(
        frem_ir,
        &out,
        &crate::CodegenOptions::default(),
        None,
        false,
        &[],
        &out,
        None,
        crate::targets::LinkMode::Dynamic,
    );
    let status = res.as_ref().ok().and_then(|_| std::process::Command::new(&out).status().ok());
    let _ = fs::remove_dir_all(&dir);
    assert!(res.is_ok(), "frem IR failed to link: {:?}", res.err());
    assert!(status.is_some_and(|s| s.success()), "frem binary failed: {status:?}");
}
