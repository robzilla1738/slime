//! Standalone C process entry points must coexist, with independent argv and output.
use slime_port::{port_package, port_source, PortOptions, SourceLang};
use std::{fs, path::Path, process::Command};

#[test]
fn independent_programs_keep_argument_cursors_and_fixed_record_arrays() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("apps_{}", std::process::id()));
    let src = root.join("src");
    let out = root.join("translated");
    fs::create_dir_all(&src).expect("fixture directory");
    let sources = [
        (
            "rotate",
            r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int count, char **args) {
    enum { N = 4, LIMIT = 5 };
    char codes[N];
    int i, shift;
    ++args;
    --count;
    shift = count > 0 && strcmp(args[0], "default") != 0 ? atoi(args[0]) : 2;
    for (i = 0; i < N; ++i) codes[i] = 'A' + (i + shift) % LIMIT;
    for (i = 0; i < N; ++i) printf("%c", codes[i]);
    printf(": %d, %08x%%\n", shift, (unsigned)shift);
    return 0;
}"#,
            "DEAB: 3, 00000003%\n",
        ),
        (
            "pair",
            r#"#include <stdio.h>
struct Cell { unsigned n; };
struct Pair { struct Cell cells[2]; };
void set(struct Cell *p, unsigned value) { p->n = value; }
void fill(struct Pair *p) {
    set(p->cells, 17u);
    set(p->cells + 1, 42u);
}
int main(void) {
    struct Pair pair;
    fill(&pair);
    printf("%u/%u %zu\n", pair.cells[0].n, pair.cells[1].n, sizeof(struct Pair));
    return 0;
}"#,
            "17/42 8\n",
        ),
    ];
    for (name, text, oracle) in sources {
        let file = src.join(format!("{name}.c"));
        let binary = root.join(name);
        fs::write(&file, text).expect("program");
        let cc = Command::new("clang")
            .arg("-std=c11")
            .arg(file)
            .arg("-o")
            .arg(&binary)
            .output()
            .expect("invoke clang");
        assert!(
            cc.status.success(),
            "{}",
            String::from_utf8_lossy(&cc.stderr)
        );
        let run = Command::new(binary)
            .arg(" +3x")
            .output()
            .expect("C program");
        assert!(run.status.success());
        assert_eq!(run.stdout, oracle.as_bytes());
    }
    let report = port_package(SourceLang::C, &src, &out, &PortOptions::default())
        .expect("translate both programs");
    assert_eq!(report.parse_errors, 0, "{report:?}");
    assert_eq!(report.prod_fns_clean, 4, "{report:?}");
    assert!(report.diag_counts.is_empty(), "{report:?}");
    let executable = format!("slime{}", std::env::consts::EXE_SUFFIX);
    let slime = std::env::var_os("SLIME_BIN")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let sibling = Path::new(env!("CARGO_BIN_EXE_slime-port")).with_file_name(&executable);
            if sibling.is_file() {
                sibling
            } else {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/release")
                    .join(executable)
            }
        });
    for (name, _, oracle) in sources {
        let pkg = out.join("bin").join(name);
        let target = root.join(format!("native_{name}"));
        let build = Command::new(&slime)
            .arg("build")
            .arg(pkg)
            .args(["--target", "native", "--offline", "--out"])
            .arg(&target)
            .output()
            .expect("build native");
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(target.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
            .arg(" +3x")
            .output()
            .expect("native program");
        assert!(run.status.success());
        assert_eq!(run.stdout, oracle.as_bytes());
    }
}

#[test]
fn unsafe_formats_and_raw_addresses_still_require_review() {
    let module = port_source(
        SourceLang::C,
        r#"
int main(int argc, char **argv) {
    int written = 0;
    printf(argv[0], &written);
    printf("%n", &written);
    return (intptr_t)&written;
}"#,
        "raw.c",
        false,
    )
    .expect("translate unsupported C");
    assert!(module.diagnostics.iter().any(|d| d.code == "M_C_PRINTF"));
    assert!(module.diagnostics.iter().any(|d| d.code == "M_C_ADDR_OF"));
}

#[test]
fn opaque_salts_do_not_enable_raw_pointer_returns_or_unbounded_borrows() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("salts_{}", std::process::id()));
    let src = root.join("src");
    fs::create_dir_all(&src).expect("fixture");
    fs::write(
        src.join("raw.c"),
        r#"
struct Cell { unsigned n; };
struct Pair { struct Cell cells[2]; };
void reset(struct Cell *c) { c->n = 0u; }
void invalid(struct Pair *p, int n) {
    reset(p->cells + 2);
    reset(p->cells + n);
}
int main(int argc, char **argv) {
    int code = 4;
    return (intptr_t)&code;
}
"#,
    )
    .expect("source");
    let report = port_package(
        SourceLang::C,
        &src,
        &root.join("out"),
        &PortOptions {
            c_opaque_addresses: true,
            ..PortOptions::default()
        },
    )
    .expect("translate");
    assert_eq!(report.diag_counts["M_C_RAW_PTR"], 2, "{report:?}");
    assert_eq!(report.diag_counts["M_C_ADDR_OF"], 1, "{report:?}");
}
