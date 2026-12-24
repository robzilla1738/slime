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

#[test]
fn c_aggregate_registers_stack_and_indirect_returns() {
    let dir = std::env::temp_dir().join(format!("slime-aggregate-{}", std::process::id()));
    fs::create_dir(&dir).expect("create C aggregate fixture");
    fs::write(
        dir.join("records.slime"),
        r#"
@copy
pub struct Pair { a: u32, b: u32 }
@copy
pub struct Triple { x: f64, y: f64, z: f64 }
@copy
pub struct Block { p: Pair, q: Pair, r: Pair }
@export("reverse_pair")
pub fn swap(p: Pair) -> Pair { Pair { a: p.b, b: p.a } }
@export
pub fn measure(p: Triple) -> f64 { p.x + p.y + p.z }
@export
pub fn reverse(b: Block) -> Block {
    Block { p: swap(b.r), q: swap(b.q), r: swap(b.p) }
}
@export
pub fn mix(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64, p: Pair) -> u32 {
    p.b
}
"#,
    )
    .expect("write Slime exports");
    fs::write(
        dir.join("client.c"),
        r#"
#include "records.h"
#include <assert.h>
int main(void) {
    Pair p = {3, 9};
    Pair q = reverse_pair(p);
    assert(q.a == 9 && q.b == 3);
    assert(mix(1,2,3,4,5,6,7,8,p) == 9);
    assert(measure((Triple){1, 2, 4}) == 7);
    Block b = {{1,2},{3,4},{5,6}};
    Block r = reverse(b);
    assert(r.p.a == 6 && r.p.b == 5 && r.q.a == 4 && r.q.b == 3 && r.r.a == 2 && r.r.b == 1);
    assert(b.p.a == 1 && b.r.b == 6);
}
"#,
    )
    .expect("write C caller");
    for profile in ["--debug", "--release"] {
        run(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args([
                "build",
                "records.slime",
                "--target",
                "c",
                "--lib",
                profile,
                "--out",
                ".",
            ]));
        run(Command::new("cc").current_dir(&dir).args([
            "-std=c11",
            "-Wall",
            "-Werror",
            "client.c",
            "librecords.a",
            "-lm",
            "-o",
            "client",
        ]));
        run(Command::new(dir.join("client")).current_dir(&dir));
    }
}

#[test]
fn c_tagged_values_translate_payloads_and_validate_tags() {
    let dir = std::env::temp_dir().join(format!("slime-tags-{}", std::process::id()));
    fs::create_dir(&dir).expect("create tagged value fixture");
    fs::write(dir.join("tags.slime"), include_str!("fixtures/tags.slime")).expect("Slime source");
    fs::write(dir.join("client.c"), include_str!("fixtures/tags.c")).expect("C client");
    for profile in ["--debug", "--release"] {
        run(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args([
                "build",
                "tags.slime",
                "--target",
                "c",
                "--lib",
                profile,
                "--out",
                ".",
            ]));
        run(Command::new("cc").current_dir(&dir).args([
            "-std=c11",
            "-Wall",
            "-Werror",
            "client.c",
            "libtags.a",
            "-lm",
            "-o",
            "client",
        ]));
        run(Command::new(dir.join("client")).current_dir(&dir));
        let invalid = Command::new(dir.join("client"))
            .arg("invalid")
            .status()
            .expect("invalid tag");
        assert_eq!(invalid.code(), Some(13));
    }
}
