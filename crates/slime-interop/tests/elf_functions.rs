//! Verify actual Clang and LLD artifacts on any host with the Slime toolchain.
use slime_interop::{build_byte_ledger, parse_elf_size, SizeReport};
#[cfg(unix)]
use std::fs;
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
};

fn object(target: &str) -> Vec<u8> {
    let mut child = Command::new("clang")
        .args([
            "-target",
            target,
            "-O2",
            "-ffunction-sections",
            "-fPIC",
            "-x",
            "c",
            "-c",
            "-",
            "-o",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("clang");
    child
        .stdin
        .take()
        .expect("piped clang input")
        .write_all(
            br#"
        int specialize_u32(unsigned x) { return x * 5 + 9; }
        extern int alias(unsigned) __attribute__((weak, alias("specialize_u32")));
        __attribute__((used, noinline)) static int local(int x) { return x - 2; }
        int exported(int x) { return local(x) + x; }
        int global_data = 42;
    "#,
        )
        .expect("write fixture source");
    let output = child.wait_with_output().expect("collect ELF bytes");
    assert!(output.status.success());
    output.stdout
}

fn report(bytes: &[u8]) -> SizeReport {
    let elf = parse_elf_size(bytes).expect("valid ELF");
    let report = SizeReport::from_elf("fixture", &elf);
    let ledger = build_byte_ledger(&report, &BTreeMap::new());
    let total: u64 = ledger.entries.iter().map(|e| e.linked_bytes).sum();
    let payload: u64 = report.sections.iter().map(|s| s.bytes).sum();
    assert_eq!(
        total, payload,
        "ledger must charge each section byte exactly once"
    );
    assert_eq!(total + ledger.unassigned_bytes, bytes.len() as u64);
    assert!(report
        .functions
        .windows(2)
        .all(|pair| pair[0].bytes >= pair[1].bytes));
    for symbol in &report.functions {
        assert!(ledger
            .entries
            .iter()
            .any(|entry| entry.consumer == symbol.name
                && entry.section == symbol.section
                && entry.linked_bytes == symbol.bytes));
    }
    report
}

#[test]
fn functions_keep_their_sections_and_count_weak_aliases_once() {
    for target in ["x86_64-linux-gnu", "i386-linux-gnu", "aarch64_be-linux-gnu"] {
        let report = report(&object(target));
        assert_eq!(report.functions.len(), 3);
        for name in ["specialize_u32", "local", "exported"] {
            let function = report
                .functions
                .iter()
                .find(|f| f.name == name)
                .expect("compiled function");
            assert_eq!(function.section, format!(".text.{name}"));
            let section = report
                .sections
                .iter()
                .find(|s| s.name == function.section)
                .expect("function section");
            assert_eq!(function.bytes, section.bytes);
        }
    }
}

#[cfg(unix)]
fn run_ld_lld(dir: &std::path::Path, stripped: bool) {
    const CANDIDATES: &[&str] = &[
        "ld.lld",
        "ld.lld-18",
        "ld.lld-19",
        "ld.lld-20",
        "ld.lld-21",
        "ld.lld-22",
        "ld.lld-23",
    ];
    for candidate in CANDIDATES {
        match Command::new(candidate)
            .current_dir(dir)
            .args(["-shared", "fixture.o", "-o", "fixture.so"])
            .args(stripped.then_some("--strip-all"))
            .status()
        {
            Ok(status) => {
                assert!(status.success(), "{candidate} failed with {status}");
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("{candidate} failed to launch: {e}"),
        }
    }
    panic!("no ld.lld found (checked: {CANDIDATES:?})");
}

// The host `ld.lld` ELF linker is not installed by the Windows toolchain.
#[cfg(unix)]
#[test]
fn linked_dynamic_symbols_survive_stripping_without_duplicate_charges() {
    let dir = std::env::temp_dir().join(format!("slime-elf-functions-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create link directory");
    let obj = object("x86_64-linux-gnu");
    fs::write(dir.join("fixture.o"), &obj).expect("write fixture object");
    let original = report(&obj);
    for stripped in [false, true] {
        run_ld_lld(&dir, stripped);
        let linked = report(&fs::read(dir.join("fixture.so")).expect("read shared library"));
        assert_eq!(linked.functions.len(), if stripped { 2 } else { 3 });
        assert!(linked.sections.iter().any(|s| s.name == ".dynsym"));
        assert_eq!(
            linked.sections.iter().any(|s| s.name == ".symtab"),
            !stripped
        );
        for f in &linked.functions {
            assert_eq!(f.section, ".text");
            assert_eq!(
                f.bytes,
                original
                    .functions
                    .iter()
                    .find(|old| old.name == f.name)
                    .expect("original symbol")
                    .bytes
            );
        }
        assert!(linked.functions.iter().any(|f| f.name == "specialize_u32"));
        assert_eq!(
            linked.functions.iter().any(|f| f.name == "local"),
            !stripped
        );
    }
    fs::remove_dir_all(dir).expect("clean fixture directory");
}

fn word(bytes: &[u8], index: usize) -> usize {
    u64::from_le_bytes(
        bytes[index..index + 8]
            .try_into()
            .expect("eight-byte ELF word"),
    ) as usize
}

#[test]
fn overlapping_elf64_functions_and_corrupt_metadata() {
    let mut bytes = object("x86_64-linux-gnu");
    let sections = word(&bytes, 40);
    let table = (sections..bytes.len())
        .step_by(64)
        .find(|&i| bytes[i + 4] == 2)
        .expect("symbol table");
    let start = word(&bytes, table + 24);
    let end = start + word(&bytes, table + 32);
    let symbols = || (start..end).step_by(24);
    let alias = symbols()
        .find(|&i| bytes[i + 4] == 0x22)
        .expect("weak alias");
    let main = symbols()
        .find(|&i| bytes[i + 4] == 0x12 && bytes[i + 6] == bytes[alias + 6])
        .expect("aliased function");
    let size = word(&bytes, main + 16) as u64;
    assert!(size >= 3);
    // Two overlapping definitions whose union is the original range.
    bytes[alias + 8..alias + 16].copy_from_slice(&1u64.to_le_bytes());
    for i in [main, alias] {
        bytes[i + 16..i + 24].copy_from_slice(&(size - 1).to_le_bytes());
    }
    let overlap = report(&bytes);
    let sizes: BTreeMap<_, _> = overlap
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f.bytes))
        .collect();
    assert_eq!(sizes["specialize_u32"], size - 1);
    assert_eq!(sizes["alias"], 1);

    for cut in 0..bytes.len() {
        assert!(parse_elf_size(&bytes[..cut]).is_err(), "truncated at {cut}");
    }
    for (offset, width) in [
        (table + 24, 8),
        (table + 32, 8),
        (table + 40, 4),
        (table + 56, 8),
        (main, 4),
        (main + 6, 2),
        (main + 8, 8),
        (main + 16, 8),
    ] {
        let mut broken = bytes.clone();
        broken[offset..offset + width].fill(0xff);
        assert!(
            parse_elf_size(&broken).is_err(),
            "invalid metadata at {offset}"
        );
    }
}
