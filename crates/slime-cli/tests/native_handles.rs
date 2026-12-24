//! Link the emitted archive with the emitted declarations. The C client has no
//! access to Slime field definitions or compiler-private helper functions.
use std::{fs, process::Command};

fn run(command: &mut Command) {
    let result = command.output().expect("launch native tool");
    assert!(
        result.status.success(),
        "{command:?} failed with {}\n{}\n{}",
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn c_and_cpp_own_and_transfer_native_records() {
    let dir = std::env::temp_dir().join(format!("slime-native-handles-{}", std::process::id()));
    fs::create_dir(&dir).expect("create native handle fixture");
    let table = include_str!("../../../tools/slimefall/interop/web_host_heap/main.slime");
    let world = r#"
        @world
        pub struct Gauge { pub value: f32 }
        @export("new_gauge")
        pub fn start(slime_out: f32) -> Gauge { Gauge { value: slime_out } }
        @export("read_gauge")
        pub fn read(g: Gauge) -> f32 { g.value }
    "#;
    fs::write(dir.join("owners.slime"), format!("{table}\n{world}")).expect("write owner source");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "build",
            "owners.slime",
            "--lib",
            "--target",
            "native",
            "--release",
            "--out",
            ".",
        ]));
    let client = r#"
        #include "owners.h"
        #include <assert.h>

        int main(void) {
            struct { Box owner; uint64_t canary; } first;
            first.canary = 0x0123456789abcdefULL;
            fresh(&first.owner);
            Box second;
            fresh(&second);
            fill(&first.owner, 10013);
            fill(&second, 9);
            assert(live(&first.owner) == 10013);
            assert(live(&second) == 9);
            slime_box_destroy(&first.owner);
            assert(first.canary == 0x0123456789abcdefULL);
            assert(consume(&second) == 9);

            Gauge gauge;
            new_gauge(&gauge, 12.5f);
            assert(read_gauge(&gauge) == 12.5f);
            slime_gauge_destroy(&gauge);
            return 0;
        }
    "#;
    for (compiler, standard, file) in [
        ("cc", "-std=c11", "client.c"),
        ("c++", "-std=c++17", "client.cpp"),
    ] {
        fs::write(dir.join(file), client).expect("write embedding client");
        run(Command::new(compiler).current_dir(&dir).args([
            standard,
            "-Wall",
            "-Werror",
            "-O2",
            file,
            "libowners.a",
            "-o",
            "client",
        ]));
        run(&mut Command::new(dir.join("client")));
    }
    fs::remove_dir_all(dir).expect("clean native handle fixture");
}
