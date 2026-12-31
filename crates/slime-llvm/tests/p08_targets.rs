//! P08 target descriptors, support tiers, `usize` width rules, link modes,
//! cross-target diagnostics, and reproducible flag verification tests.

use std::collections::BTreeSet;
use std::path::Path;

use slime_llvm::targets::{
    canonical_arch_os_env, check_path_leak, format_missing_toolchain_error, lookup_target,
    repro_c_flags, repro_link_flags, resolve_target, sanitize_env_for_repro, to_json_manifest,
    validate_capabilities, validate_link_mode, Arch, LinkMode, Os, RequestedCapabilities,
    SupportTier, TARGETS, USIZE_WIDTH_RULE_DOC, XTENSA_BACKEND_PLAN_DOC,
};
use slime_llvm::Target;

#[test]
fn target_matrix_covers_all_required_machines_and_tiers() {
    let required_ids = [
        "linux-x86_64-gnu",
        "linux-x86_64-musl",
        "macos-x86_64",
        "windows-x86_64-msvc",
        "windows-x86_64-gnu",
        "freebsd-x86_64",
        "android-x86_64",
        "linux-arm64-gnu",
        "linux-arm64-musl",
        "macos-arm64",
        "ios-arm64",
        "android-arm64",
        "windows-arm64-msvc",
        "freebsd-arm64",
        "linux-riscv64-gnu",
        "linux-riscv64-musl",
        "linux-riscv32-gnu",
        "riscv32-none-elf",
        "linux-armv7-gnueabihf",
        "linux-armv7-musleabihf",
        "android-armv7",
        "thumbv7em-none-eabihf",
        "thumbv6m-none-eabi",
        "wasm32-browser",
        "wasm32-wasip1",
        "wasm32-wasip2",
        "wasm64-unknown-unknown",
        "xtensa-esp32-none-elf",
        "xtensa-esp32s3-none-elf",
    ];
    let mut seen = BTreeSet::new();
    for d in TARGETS {
        assert!(seen.insert(d.id), "duplicate target id {}", d.id);
        assert!(!d.data_layout.is_empty(), "missing data_layout on {}", d.id);
        assert!(!d.runtime_id.is_empty(), "missing runtime_id on {}", d.id);
        assert!(!d.linker.is_empty(), "missing linker on {}", d.id);
        assert!(!d.sdk_hint.is_empty(), "missing sdk_hint on {}", d.id);
        assert!(!d.cpu_feature_min.is_empty(), "missing cpu_feature_min on {}", d.id);
        assert!(d.usize_rule.is_valid_pointer_width(), "bad usize_rule on {}", d.id);
        assert!(
            d.supports_static_exe || d.supports_dynamic_exe,
            "target {} has no valid exe link mode",
            d.id
        );
        if d.arch == Arch::Xtensa {
            assert_eq!(d.tier, SupportTier::Planned);
            assert_eq!(d.backend_plan_doc, Some(XTENSA_BACKEND_PLAN_DOC));
        } else {
            assert!(d.tier.is_enabled(), "non-Xtensa target {} unexpectedly planned", d.id);
        }
    }
    for id in required_ids {
        assert!(lookup_target(id).is_some(), "missing required target {id}");
    }
}

#[test]
fn canonical_datalayout_matches_facts_target_for_all_enabled_targets() {
    let mut enabled = 0usize;
    for desc in TARGETS {
        let actual = slime_llvm::target::canonical_datalayout(Target::Native, desc.triple);
        if desc.tier.is_enabled() {
            assert_eq!(actual, Some(desc.data_layout), "datalayout drift on {}", desc.triple);
            enabled += 1;
        } else {
            assert_eq!(actual, None, "planned target {} should not return a datalayout", desc.triple);
        }
    }
    assert_eq!(enabled, 27);
    assert_eq!(
        slime_llvm::target::canonical_datalayout(Target::Native, "riscv64gc-unknown-linux-gnu"),
        lookup_target("riscv64-unknown-linux-gnu").map(|d| d.data_layout),
    );
    assert_eq!(
        slime_llvm::target::canonical_datalayout(Target::Native, "arm64-apple-macosx14.0"),
        lookup_target("arm64-apple-darwin").map(|d| d.data_layout),
    );
    assert_eq!(
        slime_llvm::target::canonical_datalayout(Target::Native, "x86_64-redhat-linux-gnu"),
        lookup_target("x86_64-unknown-linux-gnu").map(|d| d.data_layout),
    );
    for unsupported in [
        "",
        "sparc64-unknown-solaris",
        "armv7-apple-ios",
        "armv7-pc-windows-msvc",
        "wasm32-unknown-emscripten",
        "x86_64-unknown-linux-gnux32",
        "aarch64-unknown-linux-gnu_ilp32",
        "riscv64-apple-darwin",
    ] {
        assert_eq!(
            slime_llvm::target::canonical_datalayout(Target::Native, unsupported),
            None,
            "unsupported triple {unsupported:?} must return None",
        );
    }
    let wasm = lookup_target("wasm32-unknown-unknown").expect("wasm32");
    assert_eq!(
        wasm.data_layout,
        slime_llvm::target::canonical_datalayout(Target::Wasm32, "wasm32-unknown-unknown")
            .expect("wasm32 datalayout")
    );
}

#[test]
fn usize_width_rule_holds_across_all_32_and_64_bit_targets() {
    for d in TARGETS {
        match d.arch {
            Arch::Riscv32 | Arch::Arm32 | Arch::Thumb | Arch::Wasm32 | Arch::Xtensa => {
                assert_eq!(d.usize_rule.width_bits, 32, "expected W32 on {}", d.id);
                assert_eq!(d.usize_rule.pointer_size_bytes, 4);
                assert_eq!(d.usize_rule.c_type, "uint32_t");
                assert_eq!(d.usize_rule.llvm_type, "i32");
                assert_eq!(d.usize_rule.rule_id, "slime-usize-w32-v1");
                assert!(d.usize_rule.fits_literal(u32::MAX as u128));
                assert!(!d.usize_rule.fits_literal(u32::MAX as u128 + 1));
                assert!(d.data_layout.contains("-p:32:32-"), "32-bit pointer missing on {}", d.id);
            }
            Arch::X86_64 | Arch::Aarch64 | Arch::Riscv64 | Arch::Wasm64 => {
                assert_eq!(d.usize_rule.width_bits, 64, "expected W64 on {}", d.id);
                assert_eq!(d.usize_rule.pointer_size_bytes, 8);
                assert_eq!(d.usize_rule.c_type, "uint64_t");
                assert_eq!(d.usize_rule.llvm_type, "i64");
                assert_eq!(d.usize_rule.rule_id, "slime-usize-w64-v1");
                assert!(d.usize_rule.fits_literal(u64::MAX as u128));
                assert!(!d.usize_rule.fits_literal(u64::MAX as u128 + 1));
                assert!(
                    !d.data_layout.contains("-p:32:32-"),
                    "64-bit target {} should not specify p:32:32",
                    d.id
                );
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(root.join(USIZE_WIDTH_RULE_DOC).is_file(), "missing {USIZE_WIDTH_RULE_DOC}");
    assert!(root.join(XTENSA_BACKEND_PLAN_DOC).is_file(), "missing {XTENSA_BACKEND_PLAN_DOC}");
}

#[test]
fn diagnostics_reject_planned_targets_invalid_link_modes_and_missing_caps() {
    let err = resolve_target("xtensa-esp32-none-elf").expect_err("xtensa must reject");
    assert!(err.message.contains("P08_PLANNED_TARGET"), "{}", err.message);
    assert!(err.message.contains(XTENSA_BACKEND_PLAN_DOC), "{}", err.message);

    let unk = resolve_target("sparc64-unknown-solaris").expect_err("unknown must reject");
    assert!(unk.message.contains("P08_UNKNOWN_TARGET"), "{}", unk.message);

    let mac = lookup_target("arm64-apple-darwin").expect("mac");
    assert!(validate_link_mode(mac, LinkMode::Dynamic).is_ok());
    let mac_static = validate_link_mode(mac, LinkMode::Static).expect_err("mac static libc");
    assert!(mac_static.message.contains("P08_STATIC_LINK_UNSUPPORTED"));

    let musl = lookup_target("x86_64-unknown-linux-musl").expect("musl");
    assert_eq!(musl.default_link_mode, LinkMode::Static);
    assert!(validate_link_mode(musl, LinkMode::Static).is_ok());
    assert!(validate_link_mode(musl, LinkMode::Dynamic).is_ok());

    let thumb = lookup_target("thumbv7em-none-eabihf").expect("thumb");
    assert!(validate_link_mode(thumb, LinkMode::Static).is_ok());
    assert!(validate_link_mode(thumb, LinkMode::Dynamic)
        .expect_err("thumb dynamic")
        .message
        .contains("P08_DYNAMIC_LINK_UNSUPPORTED"));

    let wasi = lookup_target("wasm32-wasip1").expect("wasi");
    assert!(validate_capabilities(
        wasi,
        &RequestedCapabilities { fs: true, clock: true, process: true, ..Default::default() }
    )
    .is_ok());
    assert!(validate_capabilities(
        wasi,
        &RequestedCapabilities { net: true, ..Default::default() }
    )
    .expect_err("wasi net")
    .message
    .contains("P08_CAPABILITY_UNSUPPORTED"));

    let win_gnu = lookup_target("x86_64-pc-windows-gnu").expect("win gnu");
    assert!(win_gnu.capabilities.desktop, "mingw SDL3 cross desktop must stay enabled");
    assert!(validate_capabilities(
        win_gnu,
        &RequestedCapabilities { http_ffi: true, is_cross: true, ..Default::default() }
    )
    .expect_err("cross http")
    .message
    .contains("P08_CROSS_HTTP_FFI_UNSUPPORTED"));

    let missing = format_missing_toolchain_error(musl, "ld.lld", "not found");
    assert!(missing.message.contains("P08_MISSING_TOOLCHAIN"));
    assert!(missing.message.contains("musl sysroot"));
}

#[test]
fn repro_flags_env_manifest_and_leak_scanner_are_deterministic() {
    let tmp = Path::new("/private/tmp/slime_native_12345");
    let cflags = repro_c_flags(tmp, true);
    assert!(cflags.contains(&"-fno-ident".to_owned()));
    assert!(cflags.contains(&"-ffile-prefix-map=/private/tmp/slime_native_12345=/slime-build".to_owned()));
    assert!(cflags.contains(&"-fdebug-prefix-map=/private/tmp/slime_native_12345=/slime-build".to_owned()));

    let linux = lookup_target("x86_64-unknown-linux-gnu").expect("linux");
    assert_eq!(
        repro_link_flags(linux, LinkMode::Static, true, false),
        vec!["-Wl,--build-id=none", "-static"]
    );
    let mac = lookup_target("arm64-apple-darwin").expect("mac");
    assert_eq!(
        repro_link_flags(mac, LinkMode::Dynamic, true, false),
        vec!["-Wl,-S"]
    );
    assert!(repro_link_flags(mac, LinkMode::Dynamic, true, true).is_empty());
    let msvc = lookup_target("x86_64-pc-windows-msvc").expect("msvc");
    assert_eq!(repro_link_flags(msvc, LinkMode::Dynamic, true, false), vec!["-Wl,/Brepro"]);
    let mingw = lookup_target("x86_64-pc-windows-gnu").expect("mingw");
    assert_eq!(
        repro_link_flags(mingw, LinkMode::Static, true, false),
        vec!["-Wl,--no-insert-timestamp", "-static"]
    );

    let env_map: BTreeSet<(&str, &str)> = sanitize_env_for_repro().into_iter().collect();
    assert!(env_map.contains(&("ZERO_AR_DATE", "1")));
    assert!(env_map.contains(&("SOURCE_DATE_EPOCH", "0")));
    assert!(env_map.contains(&("TZ", "UTC")));
    assert!(env_map.contains(&("LC_ALL", "C")));

    assert_eq!(check_path_leak(b"clean binary bytes", &["/private/tmp"]), Vec::<String>::new());
    assert_eq!(
        check_path_leak(b"foo /private/tmp/bar baz", &["/private/tmp", "/home/alice"]),
        vec!["/private/tmp".to_owned()]
    );

    let m1 = to_json_manifest();
    let m2 = to_json_manifest();
    assert_eq!(m1, m2);
    assert!(!m1.contains("/Users/") && !m1.contains("/home/"));
    assert_eq!(canonical_arch_os_env("x86_64-unknown-linux-musl"), ("x86_64", "linux", "musl"));
    assert_ne!(
        canonical_arch_os_env("x86_64-unknown-linux-musl"),
        canonical_arch_os_env("x86_64-unknown-linux-gnu")
    );
    assert_eq!(
        canonical_arch_os_env("aarch64-apple-darwin"),
        canonical_arch_os_env("arm64-apple-darwin")
    );
    assert_eq!(lookup_target("aarch64-apple-ios").expect("ios").os, Os::Ios);
    for d in TARGETS {
        assert_eq!(
            canonical_arch_os_env(d.triple).2,
            d.env.as_str(),
            "canonical_arch_os_env env drift on {}",
            d.triple
        );
    }
}
