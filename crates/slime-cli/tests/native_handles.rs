//! Link the emitted archive with the emitted declarations. The C client has no
//! access to Slime field definitions or compiler-private helper functions.
use std::{fs, process::Command};

fn run(command: &mut Command) -> Vec<u8> {
    let result = command.output().expect("launch native tool");
    assert!(
        result.status.success(),
        "{command:?} failed with {}\n{}\n{}",
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[test]
fn c_header_digest_tracks_layout_on_native_builds_and_reuse() {
    use slime_lsp::json::parse_json;

    let dir = std::env::temp_dir().join(format!("slime-header-digest-{}", std::process::id()));
    fs::create_dir(&dir).expect("create header digest fixture");
    let build = |target: &str, out: &str, reuse: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&dir)
            .args(["build", "records.slime", "--target", target, "--lib", "--json", "--out", out]);
        if reuse.is_some() {
            cmd.arg("--reuse");
        }
        let json = String::from_utf8(run(&mut cmd)).expect("UTF-8 build report");
        let report = parse_json(&json).expect("build report JSON");
        assert_eq!(report.get("native_reuse").and_then(|v| v.as_str()), reuse);
        let header = fs::read(dir.join(out).join("records.h")).expect("published header");
        let digest = slime_pkg::sha256_hex(&header);
        assert_eq!(
            report.get("c_header_sha256").and_then(|v| v.as_str()),
            Some(digest.as_str()),
            "{target} {reuse:?}"
        );
        let body = fs::read_to_string(dir.join(out).join("records.slime-native.json"))
            .expect("publication receipt");
        let receipt = parse_json(&body).expect("publication receipt JSON");
        let entry = receipt.get("artifacts").and_then(|v| v.as_array()).expect("artifacts")
            .iter()
            .find(|entry| entry.get("name").and_then(|v| v.as_str()) == Some("records.h"))
            .expect("header receipt entry");
        assert_eq!(entry.get("sha256").and_then(|v| v.as_str()), Some(digest.as_str()));
        digest
    };

    for target in ["c", "native"] {
        let warm = format!("{target}-warm");
        let fresh = format!("{target}-fresh");
        let mut digests = Vec::new();
        for (fields, bytes, offset) in [
            ("a: u32, b: u32", 8, 0),
            ("b: u32, a: u32", 8, 4),
            ("b: u32, a: u32, c: u32", 12, 4),
        ] {
            fs::write(
                dir.join("records.slime"),
                format!(
                    "@copy\npub struct Pair {{ {fields} }}\n@export\npub fn first(p: Pair) -> u32 {{ p.a }}\n"
                ),
            )
            .expect("write ABI revision");
            let digest = build(target, &fresh, None);
            assert!(!digests.contains(&digest), "changed C layout kept an old digest");
            assert_eq!(build(target, &warm, Some("miss")), digest);
            assert_eq!(build(target, &warm, Some("hit")), digest);
            digests.push(digest);
            fs::write(
                dir.join("layout.c"),
                format!(
                    "#include \"records.h\"\n#include <stddef.h>\n_Static_assert(sizeof(Pair) == {bytes}, \"size\");\n_Static_assert(offsetof(Pair, a) == {offset}, \"offset\");\n"
                ),
            )
            .expect("write C layout assertions");
            run(Command::new("cc").current_dir(&dir).args([
                "-std=c11", "-fsyntax-only", "-I", &warm, "layout.c",
            ]));
        }
    }
    fs::remove_dir_all(dir).expect("clean header digest fixture");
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
        let mut cc = Command::new("cc");
        cc.current_dir(&dir).args([
            "-std=c11",
            "-Wall",
            "-Werror",
            "client.c",
            "librecords.a",
        ]);
        if !cfg!(windows) {
            cc.arg("-lm");
        }
        cc.args(["-o", "client"]);
        run(&mut cc);
        run(Command::new(dir.join("client")).current_dir(&dir));
    }
}

#[test]
fn c_record_result_keeps_six_slice_descriptors_and_mutable_slice() {
    let dir = std::env::temp_dir().join(format!("slime-record-slices-{}", std::process::id()));
    fs::create_dir(&dir).expect("create slice ABI fixture");
    fs::write(
        dir.join("slices.slime"),
        r#"
@copy
pub struct Summary {
    pub a: u64, pub b: u32, pub c: u32,
    pub d: u64, pub e: u32, pub f: u64,
    pub gate: u32, pub other: u32, pub tail: u64,
}
@export
pub fn summarize(a: [u64], b: [u32], c: [u32], d: [u64], e: [u32], f: [u64],
                 gate: u32, other: u32, lo: u64, hi: u64) -> Summary {
    Summary { a: a[0usize], b: b[0usize], c: c[0usize],
              d: d[0usize], e: e[0usize], f: f[0usize],
              gate: gate, other: other, tail: lo + hi }
}
@export
pub fn copy_first(mut dst: [u32], src: [u32]) -> Summary {
    dst[0usize] = src[0usize]
    Summary { a: 0u64, b: dst[0usize], c: 0u32,
              d: 0u64, e: 0u32, f: 0u64,
              gate: 0u32, other: 0u32, tail: 0u64 }
}
@export
pub fn check_scalar(x: u32, a: [u32], b: [u32], c: [u32], d: [u32], e: u32) -> u32 {
    x + a[0usize] + b[0usize] + c[0usize] + d[0usize] + e
}
@export
pub fn check_narrow(a: [u32], b: [u32], c: [u32], d: [u32],
                    e: [u32], f: [u32], g: [u32], h: [u32],
                    i: u8, j: u8, k: u32) -> u32 {
    a[0usize] + b[0usize] + c[0usize] + d[0usize] +
    e[0usize] + f[0usize] + g[0usize] + h[0usize] +
    i.to_u32() + j.to_u32() + k
}
@export
pub fn echo_u8(x: u8) -> u8 { x }
@export
pub fn bump_u8(mut x: u8) { x += 1u8 }
@export
pub fn echo_bool(x: bool) -> bool { x }
@export
pub fn flip_bool(mut x: bool) { x = !x }
@export
pub fn tail_u8(a: u64, b: u64, c: u64, d: u64, e: u64,
               f: u64, g: u64, h: u64, i: u8, j: u8) -> u32 {
    i.to_u32() + j.to_u32() + a.to_u32() + h.to_u32()
}
"#,
    )
    .expect("write slice exports");
    fs::write(
        dir.join("client.c"),
        r#"
#include "slices.h"
#include <assert.h>
int main(void) {
    uint64_t a[] = {11}, d[] = {44}, f[] = {66};
    uint32_t b[] = {22}, c[] = {33}, e[] = {55}, dst[] = {0};
    SlimeSlice_U64 av = {a,1}, dv = {d,1}, fv = {f,1};
    SlimeSlice_U32 bv = {b,1}, cv = {c,1}, ev = {e,1};
    Summary s = summarize(av, bv, cv, dv, ev, fv, 7, 8, 9, 10);
    assert(s.a == 11 && s.b == 22 && s.c == 33 && s.d == 44);
    assert(s.e == 55 && s.f == 66 && s.gate == 7 && s.other == 8 && s.tail == 19);
    SlimeMutSlice_U32 dstv = {dst,1};
    Summary m = copy_first(dstv, bv);
    assert(m.b == 22 && dst[0] == 22);
    uint32_t aa[] = {1}, bb[] = {2}, cc[] = {3}, dd[] = {4};
    SlimeSlice_U32 aav = {aa,1}, bbv = {bb,1}, ccv = {cc,1}, ddv = {dd,1};
    assert(check_scalar(5, aav, bbv, ccv, ddv, 6) == 21);
    assert(check_narrow(aav, aav, aav, aav, aav, aav, aav, aav, 7, 8, 16) == 39);
    assert(echo_u8(255) == 255);
    uint8_t narrow = 17;
    bump_u8(&narrow);
    assert(narrow == 18 && echo_bool(1) == 1 && echo_bool(0) == 0);
    uint8_t flag = 0;
    flip_bool(&flag);
    assert(flag == 1);
    assert(tail_u8(3,0,0,0,0,0,0,4,5,6) == 18);
    return 0;
}
"#,
    )
    .expect("write C caller");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "build",
            "slices.slime",
            "--target",
            "native",
            "--lib",
            "--release",
            "--out",
            ".",
        ]));
    for (compiler, standard, file) in [
        ("cc", "-std=c11", "client.c"),
        ("c++", "-std=c++17", "client.cpp"),
    ] {
        if file.ends_with(".cpp") {
            fs::copy(dir.join("client.c"), dir.join(file)).expect("C++ caller");
        }
        run(Command::new(compiler).current_dir(&dir).args([
            standard,
            "-Wall",
            "-Werror",
            "-pedantic-errors",
            "-O2",
            file,
            "libslices.a",
            "-o",
            "client",
        ]));
        run(&mut Command::new(dir.join("client")));
    }
    fs::write(dir.join("invalid_bool.c"),
        "#include \"slices.h\"\nint main(int argc, char **argv) { (void)argv; if (argc > 1) { uint8_t bad = 2; flip_bool(&bad); } else { echo_bool(2); } return 0; }\n")
        .expect("write invalid bool caller");
    run(Command::new("cc").current_dir(&dir).args([
        "-std=c11",
        "-Wall",
        "-Werror",
        "invalid_bool.c",
        "libslices.a",
        "-o",
        "invalid_bool",
    ]));
    let invalid = Command::new(dir.join("invalid_bool"))
        .status()
        .expect("run invalid bool caller");
    assert_eq!(invalid.code(), Some(13));
    let invalid_ref = Command::new(dir.join("invalid_bool"))
        .arg("ref")
        .status()
        .expect("run invalid bool reference caller");
    assert_eq!(invalid_ref.code(), Some(13));
}

#[test]
fn c_nested_booleans_reject_invalid_values() {
    let dir = std::env::temp_dir().join(format!("slime-bool-records-{}", std::process::id()));
    fs::create_dir(&dir).expect("create bool record fixture");
    fs::write(
        dir.join("records.slime"),
        r#"
@copy pub struct Flags { pub bit: bool, pub code: u16 }
@export pub fn check_flags(x: Flags, y: bool) -> bool { x.bit && y }
@export pub fn check_option(x: Option<bool>, y: bool) -> bool {
    match x { .Some(v) => v && y, .None => false }
}
@export pub fn bool_at(x: [bool]) -> bool { x[0usize] }
@export pub fn flag_at(x: [Flags]) -> bool { x[0usize].bit }
@export pub fn copy_flag(x: [Flags]) -> bool { let f = x[0usize]; f.bit }
fn via_flag(x: Flags) -> bool { x.bit }
@export pub fn forward_flag(x: [Flags]) -> bool { via_flag(x[0usize]) }
fn flip(mut b: bool) -> bool { b = !b; b }
@export pub fn flip_slice(mut x: [bool]) -> bool { flip(mut x[0usize]) }
"#,
    )
    .expect("write bool record exports");
    fs::write(
        dir.join("client.c"),
        r#"
#include "records.h"
#include <assert.h>
int main(int argc, char **argv) {
    Flags flag = {1,5};
    SlimeOption_Bool opt = {1,1};
    uint8_t bit = 1;
    SlimeSlice_Bool bits = {&bit,1};
    SlimeMutSlice_Bool writable = {&bit,1};
    SlimeSlice_Flags flags = {&flag,1};
    if (argc == 2) {
        bit = flag.bit = opt.value = 2;
        switch (argv[1][0]) {
            case 'r': check_flags(flag,1); break;
            case 'o': check_option(opt,1); break;
            case 'b': bool_at(bits); break;
            case 'f': flag_at(flags); break;
            case 'c': copy_flag(flags); break;
            case 'p': forward_flag(flags); break;
            case 'm': flip_slice(writable); break;
            default: return 1;
        }
        return 0;
    }
    assert(check_flags(flag,1) == 1);
    assert(check_option(opt,1) == 1);
    assert(bool_at(bits) == 1);
    assert(flag_at(flags) == 1);
    assert(copy_flag(flags) == 1 && forward_flag(flags) == 1);
    assert(flip_slice(writable) == 0 && bit == 0);
    return 0;
}
"#,
    )
    .expect("write bool record caller");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "build",
            "records.slime",
            "--target",
            "native",
            "--lib",
            "--release",
            "--out",
            ".",
        ]));
    for (compiler, standard, file) in [
        ("cc", "-std=c11", "client.c"),
        ("c++", "-std=c++17", "client.cpp"),
    ] {
        if file.ends_with(".cpp") {
            fs::copy(dir.join("client.c"), dir.join(file)).expect("C++ caller");
        }
        run(Command::new(compiler).current_dir(&dir).args([
            standard,
            "-Wall",
            "-Werror",
            "-pedantic-errors",
            file,
            "librecords.a",
            "-o",
            "client",
        ]));
        run(&mut Command::new(dir.join("client")));
        for case in ["record", "option", "bool", "field", "copy", "pass", "mut"] {
            let invalid = Command::new(dir.join("client"))
                .arg(case)
                .status()
                .expect("run invalid bool record caller");
            assert_eq!(invalid.code(), Some(13), "{case}");
        }
    }
}

#[test]
fn c_fixed_arrays_preserve_width_and_value_semantics() {
    let dir = std::env::temp_dir().join(format!("slime-fixed-arrays-{}", std::process::id()));
    fs::create_dir(&dir).expect("create fixed array fixture");
    fs::write(
        dir.join("arrays.slime"),
        r#"
@export pub fn sum_bytes(a: [u8; 4]) -> u32 {
    a[0usize].to_u32() + a[1usize].to_u32() + a[2usize].to_u32() + a[3usize].to_u32()
}
@export pub fn reverse(a: [u8; 4]) -> [u8; 4] {
    [a[3usize], a[2usize], a[1usize], a[0usize]]
}
@export pub fn sum_words(a: [u32; 3]) -> u32 {
    a[0usize] + a[1usize] + a[2usize]
}
@export pub fn reverse_words(a: [u32; 3]) -> [u32; 3] {
    [a[2usize], a[1usize], a[0usize]]
}
@export pub fn mutate(mut x: [i16; 3], y: [u8; 4]) -> i16 {
    x[1] = x[0]
    if y[2] == 253u8 { x[2] } else { 0i16 }
}
@export pub fn swap_ends(mut x: [u8; 3]) {
    let t = x[0]
    x[0] = x[2]
    x[2] = t
}
@export pub fn middle(x: Option<[u8; 3]>) -> u8 {
    match x { .Some(a) => a[1], .None => 0u8 }
}
@export pub fn keep(x: Option<[u8; 3]>) -> Option<[u8; 3]> { x }
@copy pub struct Row { pub flags: [bool; 2], pub values: [i16; 3] }
@export pub fn keep_row(x: Row) -> Row { x }
@export pub fn keep_matrix(x: [[u8; 2]; 2]) -> [[u8; 2]; 2] { x }
@export pub fn last_word(x: [[u32; 3]]) -> u32 { x[1][2] }
"#,
    )
    .expect("write array exports");
    fs::write(
        dir.join("client.c"),
        r#"
#include "arrays.h"
#include <assert.h>
int main(void) {
    SlimeArray_4_U8 bytes = {{1,2,3,4}};
    assert(sum_bytes(bytes) == 10);
    SlimeArray_4_U8 reversed = reverse(bytes);
    assert(reversed.data[0] == 4 && reversed.data[1] == 3);
    assert(reversed.data[2] == 2 && reversed.data[3] == 1);
    assert(bytes.data[0] == 1 && bytes.data[3] == 4);
    SlimeArray_3_U32 words = {{10,20,30}};
    assert(sum_words(words) == 60);
    SlimeArray_3_U32 reversed_words = reverse_words(words);
    assert(reversed_words.data[0] == 30 && reversed_words.data[1] == 20);
    assert(reversed_words.data[2] == 10 && words.data[0] == 10);
    SlimeArray_3_U32 batch[] = {words, reversed_words};
    SlimeSlice_Array_3_U32 view = {batch, 2};
    assert(last_word(view) == 10);

    struct { uint16_t before; SlimeArray_3_I16 values; uint16_t after; } s =
        {777, {{-32768, 0, 32767}}, 999};
    SlimeArray_4_U8 arg = {{1, 2, 253, 255}};
    assert(mutate(&s.values, arg) == 32767);
    assert(s.values.data[0] == -32768 && s.values.data[1] == -32768 && s.values.data[2] == 32767);
    assert(s.before == 777 && s.after == 999);

    SlimeOption_Array_3_U8 opt = {1, {{1, 253, 255}}};
    swap_ends(&opt.value);
    assert(opt.value.data[0] == 255 && opt.value.data[1] == 253 && opt.value.data[2] == 1);
    assert(middle(opt) == 253);
    SlimeOption_Array_3_U8 back = keep(opt);
    assert(back.is_some == 1 && back.value.data[0] == 255 && back.value.data[2] == 1);
    opt.is_some = 0;
    assert(middle(opt) == 0 && keep(opt).is_some == 0);

    Row row = {{0, 1}, {-1, -32768, 32767}};
    Row same = keep_row(row);
    assert(same.flags[0] == 0 && same.flags[1] == 1);
    assert(same.values[0] == -1 && same.values[1] == -32768 && same.values[2] == 32767);

    SlimeArray_2_Array_2_U8 matrix = {{{{1, 2}}, {{3, 255}}}};
    SlimeArray_2_Array_2_U8 result = keep_matrix(matrix);
    assert(result.data[0].data[0] == 1 && result.data[0].data[1] == 2);
    assert(result.data[1].data[0] == 3 && result.data[1].data[1] == 255);
    return 0;
}
"#,
    )
    .expect("write array caller");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "build",
            "arrays.slime",
            "--target",
            "native",
            "--lib",
            "--release",
            "--out",
            ".",
        ]));
    for (compiler, standard, file) in [
        ("cc", "-std=c11", "client.c"),
        ("c++", "-std=c++17", "client.cpp"),
    ] {
        if file.ends_with(".cpp") {
            fs::copy(dir.join("client.c"), dir.join(file)).expect("C++ caller");
        }
        run(Command::new(compiler).current_dir(&dir).args([
            standard,
            "-Wall",
            "-Werror",
            "-pedantic-errors",
            file,
            "libarrays.a",
            "-o",
            "client",
        ]));
        run(&mut Command::new(dir.join("client")));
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
        let mut cc = Command::new("cc");
        cc.current_dir(&dir).args([
            "-std=c11",
            "-Wall",
            "-Werror",
            "client.c",
            "libtags.a",
        ]);
        if !cfg!(windows) {
            cc.arg("-lm");
        }
        cc.args(["-o", "client"]);
        run(&mut cc);
        run(Command::new(dir.join("client")).current_dir(&dir));
        let invalid = Command::new(dir.join("client"))
            .arg("invalid")
            .status()
            .expect("invalid tag");
        assert_eq!(invalid.code(), Some(13));
    }
}

#[test]
fn native_views_preserve_foreign_storage_across_calls_and_splits() {
    let dir = std::env::temp_dir().join(format!("slime-tagged-views-{}", std::process::id()));
    fs::create_dir(&dir).expect("create slice layout fixture");
    fs::write(
        dir.join("tagged_views.slime"),
        include_str!("fixtures/tagged_views.slime"),
    )
    .expect("Slime exports");
    for (target, profile) in [("native", "--release"), ("c", "--debug")] {
        run(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args([
                "build",
                "tagged_views.slime",
                "--target",
                target,
                "--lib",
                profile,
                "--emit-llvm",
                "--out",
                ".",
            ]));
        let linked = fs::read_to_string(dir.join("tagged_views.ll")).expect("linked adapter IR");
        for allocator in ["@malloc(", "@calloc(", "@realloc(", "@__slime_alloc("] {
            assert!(
                !linked.contains(allocator),
                "unexpected allocator {allocator} in {profile}"
            );
        }
        for (compiler, standard, file) in [
            ("cc", "-std=c11", "client.c"),
            ("c++", "-std=c++17", "client.cpp"),
        ] {
            fs::write(dir.join(file), include_str!("fixtures/tagged_views.c")).expect("C client");
            run(Command::new(compiler).current_dir(&dir).args([
                standard,
                "-Wall",
                "-Werror",
                "-pedantic-errors",
                file,
                "libtagged_views.a",
                "-o",
                "client",
            ]));
            run(&mut Command::new(dir.join("client")));
            for (case, code) in [
                ("tag", 13),
                ("bool", 13),
                ("opt_flag", 13),
                ("opt_val", 13),
                ("align", 10),
                ("length", 1),
                ("null", 3),
                ("bounds", 3),
            ] {
                let status = Command::new(dir.join("client"))
                    .arg(case)
                    .status()
                    .expect("negative client");
                assert_eq!(status.code(), Some(code), "{compiler} {profile} {case}");
            }
        }
    }
}

#[test]
fn nested_slice_descriptors_expand_through_tuples_arrays_and_tags() {
    let dir = std::env::temp_dir().join(format!("slime-nested-views-{}", std::process::id()));
    fs::create_dir(&dir).expect("create nested slice fixture");
    fs::write(
        dir.join("nested_views.slime"),
        include_str!("fixtures/nested_views.slime"),
    )
    .expect("Slime source");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "build",
            "nested_views.slime",
            "--target",
            "native",
            "--lib",
            "--release",
            "--out",
            ".",
        ]));
    for (compiler, standard, file) in [
        ("cc", "-std=c11", "client.c"),
        ("c++", "-std=c++17", "client.cpp"),
    ] {
        fs::write(dir.join(file), include_str!("fixtures/nested_views.c")).expect("C client");
        run(Command::new(compiler).current_dir(&dir).args([
            standard,
            "-Wall",
            "-Werror",
            "-pedantic-errors",
            file,
            "libnested_views.a",
            "-o",
            "client",
        ]));
        run(&mut Command::new(dir.join("client")));
        for (case, code) in [("bool", 13), ("tag", 13), ("bounds", 3)] {
            let status = Command::new(dir.join("client"))
                .arg(case)
                .status()
                .expect("invalid nested view");
            assert_eq!(status.code(), Some(code), "{compiler} {case}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn optimized_library_dwarf_survives_the_client_link() {
    let dir = std::env::temp_dir().join(format!("slime-macho-dwarf-{}", std::process::id()));
    fs::create_dir(&dir).expect("create DWARF fixture");
    fs::write(
        dir.join("calc.slime"),
        "@export\npub fn twice(x: i32) -> i32 { x.wrapping_add(x) }\n",
    )
    .expect("write Slime library");
    fs::write(
        dir.join("client.c"),
        "#include \"calc.h\"\nint main(void) { return twice(21) != 42; }\n",
    )
    .expect("write C client");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args([
            "build", "calc.slime", "--target", "c", "--lib", "--release", "--debug", "--out", ".",
        ]));
    let sections = Command::new("otool")
        .current_dir(&dir)
        .args(["-l", "libcalc.o", "libcalc.a"])
        .output()
        .expect("inspect object and archive");
    assert!(sections.status.success());
    assert!(!String::from_utf8_lossy(&sections.stdout).contains("__DWARF"));
    for exe in ["shipping", "symbols"] {
        let mut cc = Command::new("cc");
        cc.current_dir(&dir).args(["-g", "client.c"]);
        if exe == "symbols" {
            cc.arg("libcalc.o.debug");
        }
        run(cc.args(["libcalc.a", "-o", exe]));
        run(&mut Command::new(dir.join(exe)));
    }
    let lines = Command::new("dwarfdump")
        .current_dir(&dir)
        .args(["--debug-line", "symbols.dSYM"])
        .output()
        .expect("read linked DWARF line table");
    assert!(lines.status.success());
    assert!(String::from_utf8_lossy(&lines.stdout).contains("calc.slime"));
}

#[test]
fn independent_record_libraries_share_a_final_link() {
    let dir = std::env::temp_dir().join(format!("slime-record-link-{}", std::process::id()));
    fs::create_dir(&dir).expect("create isolated link fixture");
    // Both modules assign function ID zero to the same internal name.
    // Only the public C names must be distinct in the final executable.
    for (name, record, value) in [("north", "North", 3), ("south", "South", 5)] {
        let source = format!(
            "@copy\npub struct {record} {{ pub x: i32 }}\n\
             @export(\"{name}_make\")\npub fn make() -> {record} {{ {record} {{ x: {value} }} }}\n"
        );
        let file = format!("{name}.slime");
        fs::write(dir.join(&file), source).expect("write source");
        run(Command::new(env!("CARGO_BIN_EXE_slime")).current_dir(&dir).args([
            "build", &file, "--lib", "--target", "c", "--release", "--out", name,
        ]));
    }
    fs::write(
        dir.join("client.c"),
        r#"#include "north/north.h"
#include "south/south.h"
int main(void) {
    North n = north_make();
    South s = south_make();
    return n.x == 3 && s.x == 5 ? 0 : 1;
}
"#,
    )
    .expect("write consumer");
    for archives in [["north/libnorth.a", "south/libsouth.a"], ["south/libsouth.a", "north/libnorth.a"]] {
        run(Command::new("cc").current_dir(&dir).args(["-std=c11", "client.c"])
            .args(archives).args(["-o", "client"]));
        run(Command::new(dir.join("client")).current_dir(&dir));
    }
    fs::remove_dir_all(dir).expect("clean link fixture");
}

const HOSTS: [(&str, &str, &str); 2] = [
    ("cc", "-std=c11", "client.c"),
    ("c++", "-std=c++17", "client.cpp"),
];

#[test]
fn c_and_cpp_resolve_the_native_targets_stack_probe() {
    let dir = std::env::temp_dir().join(format!("slime-stack-probe-{}", std::process::id()));
    fs::create_dir(&dir).expect("create stack probe fixture");
    // Keep the probe independent of changes to Slime's aggregate lowering.
    // A stack frame this large requires the target CRT's stack probe on x64 Windows.
    fs::write(
        dir.join("probe.c"),
        "int probe(int index) { volatile char page[16384]; page[index] = 42; return page[index]; }\n",
    )
    .expect("write probe");
    run(Command::new("clang").current_dir(&dir).args([
        "-target",
        slime_llvm::emit::host_triple(),
        "-std=c11",
        "-O0",
        "-c",
        "probe.c",
        "-o",
        "probe.o",
    ]));
    let exe = format!("probe-host{}", std::env::consts::EXE_SUFFIX);
    for (compiler, standard, file) in HOSTS {
        fs::write(
            dir.join(file),
            "#ifdef __cplusplus\nextern \"C\"\n#endif\nint probe(int);\nint main(void) { return probe(8192) != 42; }\n",
        )
        .expect("write caller");
        run(Command::new(compiler).current_dir(&dir).args([
            standard, "-Wall", "-Werror", file, "probe.o", "-o", &exe,
        ]));
        run(&mut Command::new(dir.join(&exe)));
    }
    fs::remove_dir_all(dir).expect("clean stack probe fixture");
}
