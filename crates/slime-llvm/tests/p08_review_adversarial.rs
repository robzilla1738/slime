//! Independent blind adversarial tests for P08 target descriptors,
//! `usize` width rules, cross-target diagnostics, and reproducibility helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use slime_llvm::driver::compile_native_with_link_mode;
use slime_llvm::targets::{
    canonical_arch_os_env, check_path_leak, format_missing_toolchain_error, lookup_target,
    repro_c_flags, repro_link_flags, resolve_target, sanitize_env_for_repro, to_json_manifest,
    validate_capabilities, validate_link_mode, Arch, LinkMode, Os, RequestedCapabilities,
    SupportTier, TARGETS, XTENSA_BACKEND_PLAN_DOC,
};
use slime_llvm::{CodegenOptions, Target};

#[test]
fn descriptor_matrix_invariants_aliases_tiers_and_xtensa_honesty() {
    assert_eq!(TARGETS.len(), 29, "expected 29 registered target descriptors");

    let mut ids = BTreeSet::new();
    let mut triples = BTreeSet::new();
    let mut owners: BTreeMap<&str, &str> = BTreeMap::new();
    let (mut t1, mut t2, mut t3, mut planned) = (0, 0, 0, 0);

    for d in TARGETS {
        assert!(ids.insert(d.id), "duplicate id {}", d.id);
        assert!(triples.insert(d.triple), "duplicate triple {}", d.triple);
        for key in std::iter::once(d.id)
            .chain(std::iter::once(d.triple))
            .chain(d.aliases.iter().copied())
        {
            if let Some(prev) = owners.insert(key, d.id) {
                assert_eq!(prev, d.id, "key/alias `{key}` collides between `{prev}` and `{}`", d.id);
            }
            assert_eq!(lookup_target(key).map(|x| x.id), Some(d.id), "lookup mismatch for `{key}`");
        }
        assert_eq!(
            d.capabilities.static_link, d.supports_static_exe,
            "static_link capability mismatch on {}",
            d.id
        );
        assert_eq!(
            d.capabilities.dynamic_link, d.supports_dynamic_exe,
            "dynamic_link capability mismatch on {}",
            d.id
        );
        match d.tier {
            SupportTier::Tier1 => {
                t1 += 1;
                assert!(d.tier.is_enabled());
                assert!(d.tier.requires_real_hardware_proof());
            }
            SupportTier::Tier2 => {
                t2 += 1;
                assert!(d.tier.is_enabled());
                assert!(d.tier.requires_real_hardware_proof());
            }
            SupportTier::Tier3 => {
                t3 += 1;
                assert!(d.tier.is_enabled());
                assert!(!d.tier.requires_real_hardware_proof());
            }
            SupportTier::Planned => {
                planned += 1;
                assert!(!d.tier.is_enabled());
                assert!(!d.tier.requires_real_hardware_proof());
                assert_eq!(d.arch, Arch::Xtensa, "unexpected planned non-Xtensa target {}", d.id);
                assert_eq!(d.backend_plan_doc, Some(XTENSA_BACKEND_PLAN_DOC));
            }
        }
        if d.arch == Arch::Xtensa {
            for spec in std::iter::once(d.id)
                .chain(std::iter::once(d.triple))
                .chain(d.aliases.iter().copied())
            {
                let err = resolve_target(spec).expect_err("xtensa alias must fail closed");
                assert!(err.message.contains("P08_PLANNED_TARGET"), "{spec}: {}", err.message);
                assert!(err.message.contains(XTENSA_BACKEND_PLAN_DOC), "{spec}: {}", err.message);
            }
            for mode in [LinkMode::Static, LinkMode::Dynamic] {
                let err = validate_link_mode(d, mode).expect_err("xtensa link must fail closed");
                assert!(err.message.contains("P08_PLANNED_TARGET"), "{}", err.message);
            }
        }
    }

    assert_eq!((t1, t2, t3, planned), (6, 7, 14, 2));
    for bogus in ["sparc64-unknown-solaris", "xtensa-unknown-none", "mips-unknown-linux-gnu"] {
        let err = resolve_target(bogus).expect_err("unknown triple must fail");
        assert!(err.message.contains("P08_UNKNOWN_TARGET"), "{bogus}: {}", err.message);
    }

    let manifest = to_json_manifest();
    assert_eq!(manifest, to_json_manifest(), "manifest must be deterministic");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let committed = root.join("docs/v0.1.0/evidence/orders/P08/target-matrix.json");
    let status = Command::new("python3")
        .args(["-B", "-c"])
        .arg(
            "import json, sys; a = json.loads(sys.stdin.read()); b = json.load(open(sys.argv[1])); assert a == b, 'manifest drift'",
        )
        .arg(&committed)
        .stdin(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(manifest.as_bytes())?;
            child.wait()
        })
        .expect("python3 compare");
    assert!(status.success(), "Rust to_json_manifest() drifted from committed target-matrix.json");
}

#[test]
fn clang_datalayouts_match_all_27_enabled_targets() {
    let probe = Command::new("clang").arg("--version").output();
    if probe.is_err() {
        return;
    }
    let mut checked = 0usize;
    for d in TARGETS {
        if d.tier == SupportTier::Planned {
            continue;
        }
        let mut child = Command::new("clang")
            .args(["-target", d.triple, "-S", "-emit-llvm", "-x", "c", "-", "-o", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn clang");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"void __p08_dl_probe(void) {}\n")
            .expect("write probe");
        let out = child.wait_with_output().expect("wait clang");
        assert!(
            out.status.success(),
            "clang failed for {}: {}",
            d.triple,
            String::from_utf8_lossy(&out.stderr)
        );
        let ir = String::from_utf8_lossy(&out.stdout);
        let actual = ir
            .lines()
            .find_map(|l| {
                l.strip_prefix("target datalayout = \"")
                    .and_then(|rest| rest.strip_suffix('"'))
            })
            .unwrap_or_else(|| panic!("no datalayout line emitted for {}", d.triple));
        assert_eq!(actual, d.data_layout, "datalayout mismatch for {}", d.triple);
        checked += 1;
    }
    assert_eq!(checked, 27);
}

#[test]
fn usize_width_rules_and_canonical_env_classification_hold() {
    for d in TARGETS {
        let is_w32 = matches!(
            d.arch,
            Arch::Riscv32 | Arch::Arm32 | Arch::Thumb | Arch::Wasm32 | Arch::Xtensa
        );
        if is_w32 {
            assert_eq!(d.usize_rule.width_bits, 32, "{}", d.id);
            assert_eq!(d.usize_rule.align_bits, 32, "{}", d.id);
            assert_eq!(d.usize_rule.pointer_size_bytes, 4, "{}", d.id);
            assert_eq!(d.usize_rule.signed_counterpart_bits, 32, "{}", d.id);
            assert_eq!(d.usize_rule.max_value(), u32::MAX as u128, "{}", d.id);
            assert!(d.usize_rule.fits_literal(0));
            assert!(d.usize_rule.fits_literal(u32::MAX as u128));
            assert!(!d.usize_rule.fits_literal(u32::MAX as u128 + 1));
            assert!(d.data_layout.contains("-p:32:32-"), "{}", d.id);
        } else {
            assert_eq!(d.usize_rule.width_bits, 64, "{}", d.id);
            assert_eq!(d.usize_rule.align_bits, 64, "{}", d.id);
            assert_eq!(d.usize_rule.pointer_size_bytes, 8, "{}", d.id);
            assert_eq!(d.usize_rule.signed_counterpart_bits, 64, "{}", d.id);
            assert_eq!(d.usize_rule.max_value(), u64::MAX as u128, "{}", d.id);
            assert!(d.usize_rule.fits_literal(0));
            assert!(d.usize_rule.fits_literal(u64::MAX as u128));
            assert!(!d.usize_rule.fits_literal(u64::MAX as u128 + 1));
            assert!(!d.data_layout.contains("-p:32:32-"), "{}", d.id);
        }
        assert_eq!(
            canonical_arch_os_env(d.triple).2,
            d.env.as_str(),
            "canonical_arch_os_env env drift on {}",
            d.triple
        );
    }
    assert_ne!(
        canonical_arch_os_env("aarch64-unknown-linux-musl"),
        canonical_arch_os_env("aarch64-unknown-linux-gnu")
    );
    assert_ne!(
        canonical_arch_os_env("aarch64-linux-android"),
        canonical_arch_os_env("aarch64-unknown-linux-gnu")
    );
    assert_ne!(
        canonical_arch_os_env("wasm32-wasip1"),
        canonical_arch_os_env("wasm32-wasip2")
    );
}

#[test]
fn repro_flags_link_modes_and_capabilities_fail_closed() {
    let stage = Path::new("/staging/secret_slot_42");
    let dbg_flags = repro_c_flags(stage, true);
    let rel_flags = repro_c_flags(stage, false);
    assert!(rel_flags.iter().any(|f| f == "-fno-ident"));
    assert!(rel_flags.iter().any(|f| f == "-ffile-prefix-map=/staging/secret_slot_42=/slime-build"));
    assert!(!rel_flags.iter().any(|f| f.starts_with("-fdebug-prefix-map=")));
    assert!(dbg_flags.iter().any(|f| f == "-fdebug-prefix-map=/staging/secret_slot_42=/slime-build"));

    for d in TARGETS {
        if d.tier == SupportTier::Planned {
            continue;
        }
        let s_res = validate_link_mode(d, LinkMode::Static);
        assert_eq!(s_res.is_ok(), d.supports_static_exe, "static mismatch on {}", d.id);
        let d_res = validate_link_mode(d, LinkMode::Dynamic);
        assert_eq!(d_res.is_ok(), d.supports_dynamic_exe, "dynamic mismatch on {}", d.id);

        let flags = repro_link_flags(d, d.default_link_mode, true, false);
        if matches!(d.os, Os::Macos | Os::Ios) {
            assert!(flags.contains(&"-Wl,-S".to_owned()), "missing -Wl,-S on {}", d.id);
            assert!(
                !flags.iter().any(|f| f.contains("no_uuid")),
                "modern dyld requires LC_UUID on {}",
                d.id
            );
            assert!(repro_link_flags(d, d.default_link_mode, true, true).is_empty());
        } else if matches!(d.os, Os::Linux | Os::Freebsd | Os::Android) {
            assert!(flags.contains(&"-Wl,--build-id=none".to_owned()), "missing build-id=none on {}", d.id);
        }
    }

    let env_kv: BTreeMap<_, _> = sanitize_env_for_repro().into_iter().collect();
    assert_eq!(env_kv.get("ZERO_AR_DATE").copied(), Some("1"));
    assert_eq!(env_kv.get("LC_ALL").copied(), Some("C"));
    assert_eq!(env_kv.get("TZ").copied(), Some("UTC"));
    assert_eq!(env_kv.get("SOURCE_DATE_EPOCH").copied(), Some("0"));

    assert_eq!(
        check_path_leak(b"ok /secret/path here", &["", "/secret/path", "/other"]),
        vec!["/secret/path".to_owned()]
    );

    let thumb = lookup_target("thumbv7em-none-eabihf").expect("thumb");
    for req in [
        RequestedCapabilities { threads: true, ..Default::default() },
        RequestedCapabilities { fs: true, ..Default::default() },
        RequestedCapabilities { net: true, ..Default::default() },
        RequestedCapabilities { tls: true, ..Default::default() },
        RequestedCapabilities { db: true, ..Default::default() },
        RequestedCapabilities { process: true, ..Default::default() },
        RequestedCapabilities { clock: true, ..Default::default() },
        RequestedCapabilities { desktop: true, ..Default::default() },
        RequestedCapabilities { http_ffi: true, ..Default::default() },
    ] {
        let err = validate_capabilities(thumb, &req).expect_err("freestanding cap must fail");
        assert!(err.message.contains("P08_CAPABILITY_UNSUPPORTED"), "{}", err.message);
    }

    let mac = lookup_target("arm64-apple-darwin").expect("mac");
    let err = compile_native_with_link_mode(
        "define i32 @main() { ret i32 0 }\n",
        Path::new("/tmp/p08_never_written"),
        &CodegenOptions {
            target: Target::Native,
            native_triple: "xtensa-esp32-none-elf".to_owned(),
            ..Default::default()
        },
        None,
        false,
        &[],
        Path::new("/tmp/p08_never_written"),
        None,
        LinkMode::Static,
    )
    .expect_err("xtensa compile must fail");
    assert!(err.message.contains("P08_PLANNED_TARGET"), "{}", err.message);

    let err_static = compile_native_with_link_mode(
        "define i32 @main() { ret i32 0 }\n",
        Path::new("/tmp/p08_never_written"),
        &CodegenOptions {
            target: Target::Native,
            native_triple: mac.triple.to_owned(),
            ..Default::default()
        },
        None,
        false,
        &[],
        Path::new("/tmp/p08_never_written"),
        None,
        LinkMode::Static,
    )
    .expect_err("mac static compile must fail");
    assert!(err_static.message.contains("P08_STATIC_LINK_UNSUPPORTED"), "{}", err_static.message);

    let miss = format_missing_toolchain_error(mac, "ld64", "missing SDK");
    assert!(miss.message.contains("P08_MISSING_TOOLCHAIN"));
    assert!(miss.message.contains(mac.runtime_id));
    assert!(miss.message.contains(mac.linker));
    assert!(miss.message.contains(mac.sdk_hint));
}
