//! Exercise COFF archive extraction and weak symbol resolution on every host.
use std::fs;
use std::path::Path;
use std::process::Command;

const TRIPLE: &str = "x86_64-pc-windows-msvc";

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().expect("launch tool");
    assert!(
        out.status.success(),
        "{cmd:?}: {} {}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn coff_libraries_share_the_default_trap_and_allow_a_host_override() {
    let root = std::env::temp_dir().join(format!("slime-coff-traps-{}", std::process::id()));
    fs::create_dir(&root).expect("create fixture");
    let libdir = run(Command::new("rustc").args(["--print", "target-libdir"]));
    let linker = Path::new(libdir.trim())
        .parent()
        .expect("rustlib")
        .join("bin")
        .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX));
    for (name, record) in [("north", "North"), ("south", "South")] {
        let file = format!("{name}.slime");
        fs::write(
            root.join(&file),
            format!(
                "@copy\npub struct {record} {{ pub x: i32 }}\n\
             @export(\"{name}_make\")\npub fn make() -> {record} {{ {record} {{ x: 3 }} }}\n"
            ),
        )
        .expect("write library");
        run(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args([
                "build",
                &file,
                "--lib",
                "--target",
                "native",
                "--target-triple",
                TRIPLE,
                "--release",
                "--out",
                name,
            ]));
    }

    // A freestanding COFF consumer needs no Windows SDK. Force references
    // to both archive members and the public trap entry point.
    for (source, code) in [
        (
            "client.c",
            r#"
            typedef struct { int x; } North;
            typedef struct { int x; } South;
            North north_make(void);
            South south_make(void);
            void __slime_trap(int);
            void _exit(int code) { (void)code; for (;;) {} }
            int main(void) {
                if (north_make().x != south_make().x) __slime_trap(9);
                return 0;
            }
        "#,
        ),
        (
            "host.c",
            "void __slime_trap(int code) { (void)code; for (;;) {} }",
        ),
    ] {
        fs::write(root.join(source), code).expect("write consumer");
        run(Command::new("clang")
            .current_dir(&root)
            .args(["-target", TRIPLE, "-ffreestanding", "-c", source, "-o"])
            .arg(Path::new(source).with_extension("obj")));
    }
    for order in [
        ["north/libnorth.a", "south/libsouth.a"],
        ["south/libsouth.a", "north/libnorth.a"],
    ] {
        for host in [false, true] {
            let mut link = Command::new(&linker);
            link.current_dir(&root)
                .args([
                    "-flavor",
                    "link",
                    "/nodefaultlib",
                    "/entry:main",
                    "/subsystem:console",
                    "/out:client.exe",
                    "/map:client.map",
                    "client.obj",
                ])
                .args(order);
            if host {
                link.arg("host.obj");
            }
            run(&mut link);
            let map = fs::read_to_string(root.join("client.map")).expect("link map");
            let handlers: Vec<_> = map
                .lines()
                .filter(|line| line.split_whitespace().nth(1) == Some("__slime_trap"))
                .collect();
            assert_eq!(handlers.len(), 1, "{map}");
            assert_eq!(handlers[0].trim_end().ends_with("host.obj"), host, "{map}");
        }
    }
    fs::remove_dir_all(root).expect("clean generated fixture");
}
