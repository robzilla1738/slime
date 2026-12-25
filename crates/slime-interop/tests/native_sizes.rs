//! Verify file-backed section accounting against real object files and corrupted layouts.
use slime_interop::{build_byte_ledger, parse_elf_size, parse_macho_size, SizeKind, SizeReport};
use std::{fs, process::Command};

#[test]
fn cross_target_objects_exclude_zero_fill() {
    let dir = std::env::temp_dir().join(format!("slime-native-sizes-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let source = dir.join("sizes.c");
    fs::write(
        &source,
        "char zero[1048576]; int input = 42; int get(void){return input + zero[0];}",
    )
    .expect("source");
    for (target, kind) in [
        ("arm64-apple-macos12", SizeKind::MachO),
        ("x86_64-linux-gnu", SizeKind::Elf),
    ] {
        let output = dir.join("sizes.o");
        let status = Command::new("clang")
            .args(["-target", target, "-fno-common", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(&output)
            .status()
            .expect("clang");
        assert!(status.success());
        let bytes = fs::read(output).expect("read object");
        let report = if kind == SizeKind::MachO {
            parse_macho_size("sizes.o", &bytes).expect("Mach-O")
        } else {
            let elf = parse_elf_size(&bytes).expect("ELF");
            assert!(elf.bss_bytes >= 1048576);
            SizeReport::from_elf("sizes.o", &elf)
        };
        assert_eq!(report.kind, kind);
        assert_eq!(report.raw_bytes, bytes.len() as u64);
        assert!(report.code_bytes > 0);
        assert!(report
            .sections
            .iter()
            .any(|s| s.name.ends_with("data") && s.bytes == 4));
        assert!(report.sections.iter().all(|s| !s.name.ends_with("bss")));
        let ledger = build_byte_ledger(&report, &Default::default());
        let used: u64 = ledger.entries.iter().map(|e| e.linked_bytes).sum();
        if kind == SizeKind::MachO {
            assert_eq!(ledger.unassigned_bytes, 0, "Mach-O byte ledger must be 0 B unassigned");
        } else {
            assert!(ledger.unassigned_bytes > 0);
        }
        assert_eq!(used + ledger.unassigned_bytes, bytes.len() as u64);
    }
    fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn macho_rejects_invalid_ranges_before_attribution() {
    // Minimal MH_OBJECT, one LC_SEGMENT_64 containing two four-byte sections.
    let mut bytes = vec![0u8; 272];
    for (at, n) in [
        (0, 0xfeed_facfu32),
        (4, 0x0100000c),
        (12, 1),
        (16, 1),
        (20, 232),
        (32, 0x19),
        (36, 232),
        (72, 264),
        (80, 8),
        (96, 2),
        (144, 4),
        (152, 264),
        (168, 0x80000000),
        (224, 4),
        (232, 268),
    ] {
        bytes[at..at + 4].copy_from_slice(&n.to_le_bytes());
    }
    let report = parse_macho_size("good", &bytes).expect("valid fixture");
    assert_eq!(report.code_bytes, 4);
    assert_eq!(
        report
            .sections
            .iter()
            .filter(|s| !s.name.starts_with("__macho_"))
            .count(),
        2
    );
    for end in 0..bytes.len() {
        assert!(
            parse_macho_size("truncated", &bytes[..end]).is_err(),
            "prefix {end}"
        );
    }
    for (at, n) in [
        (0, 0u32),
        (12, 0),
        (16, 0),
        (16, u32::MAX),
        (20, u32::MAX),
        (36, 0),
        (36, 9),
        (36, 240),
        (76, u32::MAX),
        (84, u32::MAX),
        (96, u32::MAX),
        (148, u32::MAX),
        (152, 0),
        (232, 266),
        (232, 269),
    ] {
        let mut bad = bytes.clone();
        bad[at..at + 4].copy_from_slice(&n.to_le_bytes());
        assert!(
            parse_macho_size("invalid", &bad).is_err(),
            "field {at} = {n}"
        );
    }
}
