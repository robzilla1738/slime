//! Native and translated packages must run the same tests across file boundaries.
use slime_port::{port_package, PortOptions, SourceLang};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn source_tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}_{}", std::process::id()));
    for (rel, src) in files {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
        fs::write(path, src).expect("source file");
    }
    dir
}

fn run(dir: &Path, command: &str, args: &[&str]) {
    let out = Command::new(command)
        .args(args)
        .current_dir(dir)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .output()
        .expect("native command");
    assert!(
        out.status.success(),
        "{command}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn compiler() -> PathBuf {
    if let Some(path) = std::env::var_os("SLIME_BIN") {
        return path.into();
    }
    let name = format!("slime{}", std::env::consts::EXE_SUFFIX);
    let sibling = PathBuf::from(env!("CARGO_BIN_EXE_slime-port")).with_file_name(&name);
    if sibling.is_file() {
        sibling
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/release")
            .join(name)
    }
}

fn check(lang: SourceLang, dir: &Path, files: usize, production: usize, tests: usize) {
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..PortOptions::default()
    };
    let report = port_package(lang, dir, &dir.with_extension("out"), &opts).expect("port package");
    assert_eq!(report.files_total, files);
    assert_eq!(report.parse_errors, 0, "{report:?}");
    assert_eq!(report.prod_fns_clean, production, "{report:?}");
    assert_eq!(report.test_fns_clean, tests, "{report:?}");
    assert!(report.diag_counts.is_empty(), "{report:?}");
    let run = report.slime_check.expect("shared checker");
    assert!(run.check_ok, "{run:?}");
    assert_eq!(run.tests_failed, 0, "{run:?}");
    assert_eq!(run.tests_passed, tests, "{run:?}");
}

#[test]
fn go_package_shares_private_declarations_and_checks_nested_packages() {
    let dir = source_tree(
        "units",
        &[
            ("go.mod", "module example.org/units\ngo 1.21\n"),
            (
                "parts.go",
                "package units\nfunc split(x uint8) (uint8, uint8) { return x/10, x%10 }\n",
            ),
            (
                "rank.go",
                "package units\nfunc Rank(x uint8) uint8 { hi, lo := split(x); return lo*10+hi }\n",
            ),
            (
                "rank_test.go",
                r#"package units
import "testing"
func TestRank(t *testing.T) {
    if Rank(42) != 24 || Rank(99) != 99 { t.Fatal("decimal digits") }
}
"#,
            ),
            (
                "public_test.go",
                r#"package units_test
import (
    "testing"
    digits "example.org/units"
    "example.org/units/nested"
)
func TestPublic(t *testing.T) {
    if digits.Rank(91) != 19 || nested.Scale(4) != 68 { t.Fatal("public imports") }
}
"#,
            ),
            (
                "alias_test.go",
                r#"package units_test
import (
    "testing"
    digits "example.org/units/nested"
)
func TestAlias(t *testing.T) {
    if digits.Scale(6) != 102 { t.Fatal("aliases are file scoped") }
}
"#,
            ),
            (
                "nested/scale.go",
                "package nested\nfunc Scale(x int32) int32 { return x*17 }\n",
            ),
            (
                "nested/scale_test.go",
                r#"package nested
import "testing"
func TestScale(t *testing.T) {
    if Scale(3) != 51 { t.Fatal("scale") }
}
"#,
            ),
        ],
    );
    run(&dir, "go", &["test", "./..."]);
    check(SourceLang::Go, &dir, 7, 3, 4);
}

#[test]
fn typescript_relative_imports_aliases_and_barrel_exports() {
    let dir = source_tree(
        "prices",
        &[
            (
                "package.json",
                r#"{"type":"module","name":"prices","version":"0.2.3","license":"MIT"}"#,
            ),
            (
                "src/price.ts",
                "export function discount(x: number): number { return x * 0.75; }\n",
            ),
            (
                "src/total.ts",
                r#"import {
    discount as reduced
} from "./price.ts"
export function receipt(cost: number): number { return reduced(cost) + 5; }
"#,
            ),
            (
                "index.ts",
                r#"export { receipt as price } from "./src/total.ts";"#,
            ),
            (
                "tests/billing.test.ts",
                r#"import test from "node:test";
import assert from "node:assert";
import { price } from "../index.ts";
test("receipt", () => { assert.strictEqual(price(20), 20); });
test("discount", () => { assert.strictEqual(price(40), 35); });
"#,
            ),
        ],
    );
    run(&dir, "node", &["--test", "tests/billing.test.ts"]);
    check(SourceLang::TypeScript, &dir, 4, 2, 2);
}

#[test]
fn c_forward_declarations_link_across_translation_units() {
    let dir = source_tree("volumes", &[
        ("pkg/src/volume.c", "static int square(int x) { return x*x; }\nint volume(int side) { return square(side)*side; }\n"),
        ("pkg/tests/test_volume.c", "#include <assert.h>\nint volume(int side);\nvoid test_volume(void) { assert(volume(3) == 27); assert(volume(-2) == -8); }\n"),
        ("runner.c", "void test_volume(void); int main(void) { test_volume(); return 0; }\n"),
    ]);
    run(
        &dir,
        "clang",
        &[
            "pkg/src/volume.c",
            "pkg/tests/test_volume.c",
            "runner.c",
            "-o",
            "volume",
        ],
    );
    run(&dir, "./volume", &[]);
    check(SourceLang::C, &dir.join("pkg"), 2, 2, 1);
}

#[test]
fn incomplete_packages_cannot_pass_on_an_empty_generated_root() {
    let dir = source_tree(
        "partial",
        &[
            ("package.json", r#"{"name":"partial","version":"1.0.0"}"#),
            ("src/broken.ts", "export function bad( {"),
        ],
    );
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..PortOptions::default()
    };
    let report = port_package(
        SourceLang::TypeScript,
        &dir,
        &dir.with_extension("out"),
        &opts,
    )
    .expect("port");
    assert_eq!(report.parse_errors, 1);
    assert!(!report.slime_check.expect("checker").check_ok);
}

#[test]
fn normalization_collisions_fail_before_overwriting_output() {
    let dir = source_tree(
        "colliding",
        &[
            (
                "zip-name.ts",
                "export function read(): number { return 1; }",
            ),
            (
                "zip_name.ts",
                "export function write(): number { return 2; }",
            ),
        ],
    );
    let output = dir.with_extension("out");
    let result = port_package(
        SourceLang::TypeScript,
        &dir,
        &output,
        &PortOptions::default(),
    );
    assert!(
        result.is_err(),
        "colliding module paths must not overwrite one another"
    );
    assert!(!output.join("src/zip_name.slime").exists());
}

#[test]
fn blood_namespaces_link_symbols_across_files_and_reexports() {
    let dir = source_tree(
        "scales",
        &[
            ("package.blood", r#"Package { name: "scales" src: "src" }"#),
            (
                "src/distance.blood",
                "namespace measures.us; pub fn inches(x:i32) -> i32 { x*12 }",
            ),
            (
                "src/count.blood",
                "namespace measures.us; pub const DOZEN:i32 = 12;",
            ),
            (
                "src/factors.blood",
                "namespace measures.metric; pub fn ticks(n:i32) -> i32 { n*10 }",
            ),
            (
                "src/api.blood",
                r#"namespace measures.public_api;
pub use measures::{us::{inches as convert, DOZEN}, metric::ticks};
"#,
            ),
            (
                "tests/scale.blood",
                r#"namespace scales.check;
import measures.public_api.*;
test "lengths" {
    assert convert(3) == 36;
    assert DOZEN == 12;
    assert ticks(4) == 40;
}
"#,
            ),
        ],
    );
    check(SourceLang::Blood, &dir, 5, 2, 1);
}

#[test]
fn blood_single_file_control_and_unresolved_dependency() {
    let dir = source_tree(
        "local_scale",
        &[("src/test.blood",
           "namespace basic; pub fn sum(a:i32,b:i32)->i32 { a+b } test \"control\" { assert sum(3,4) == 7; }")],
    );
    check(SourceLang::Blood, &dir, 1, 1, 1);
    let source = "import foreign::math::scale as adjust; pub fn go(x:i32)->i32 { adjust(x) }";
    let module = slime_port::blood::translate(source, "go.blood", false).expect("parse import");
    assert!(module
        .diagnostics
        .iter()
        .any(|d| d.code == "M_BLOOD_IMPORT"));
}

#[test]
fn c_quoted_headers_supply_types_macros_and_shared_prototypes() {
    let dir = source_tree(
        "rectangles",
        &[
            ("pkg/include/dimensions.h", "#pragma once\n#define HEIGHT 6\nstruct Rect { int w; int h; };\n"),
            ("pkg/include/shape.h", r#"#ifndef SHAPE_H
#define SHAPE_H
#include "dimensions.h"
int area(struct Rect r);
int border(struct Rect r);
#endif
"#),
            ("pkg/src/area.c", "#include \"../include/shape.h\"\nint area(struct Rect r) { return r.w*r.h; }\n"),
            ("pkg/src/border.c", "#include \"../include/shape.h\"\nint border(struct Rect r) { return 2*(r.w+r.h); }\n"),
            ("pkg/tests/test_shape.c", r#"#include <assert.h>
#include "../include/shape.h"
#include "../include/dimensions.h"
#include "../include/shape.h"
void test_shape(void) {
    struct Rect rect = {7, HEIGHT};
    assert(area(rect) == 42);
    assert(border(rect) == 26);
}
"#),
            ("runner.c", "void test_shape(void); int main(void) { test_shape(); return 0; }"),
        ],
    );
    run(
        &dir,
        "clang",
        &[
            "pkg/src/area.c",
            "pkg/src/border.c",
            "pkg/tests/test_shape.c",
            "runner.c",
            "-o",
            "shapes",
        ],
    );
    run(&dir, "./shapes", &[]);
    check(SourceLang::C, &dir.join("pkg"), 3, 2, 1);
}

#[test]
fn c_missing_local_header_is_not_silently_ignored() {
    let dir = source_tree(
        "missing_header",
        &[(
            "main.c",
            "#include \"missing.h\"\nint main(void) { return 0; }",
        )],
    );
    let report = port_package(
        SourceLang::C,
        &dir,
        &dir.with_extension("out"),
        &PortOptions::default(),
    )
    .expect("report diagnostic");
    assert_eq!(report.parse_errors, 1);
}

#[test]
fn grouped_arithmetic_preserves_the_operand_tree() {
    let expr = "-(x - (y - z)) * (x + y)";
    let dir = source_tree(
        "operands",
        &[
            ("go/go.mod", "module example.org/operands\ngo 1.21\n"),
            (
                "go/operands_test.go",
                &format!(
                    r#"package operands
import "testing"
func Score(x,y,z float64) float64 {{ return {expr} }}
func TestScore(t *testing.T) {{ if Score(8,5,3) != -78 {{ t.Fatal("score") }} }}
"#
                ),
            ),
            (
                "ts/package.json",
                r#"{"name": "operands", "version": "0.1.0", "type":"module"}"#,
            ),
            (
                "ts/operands.test.ts",
                &format!(
                    r#"import test from "node:test";
import assert from "node:assert";
export function score(x:number, y:number, z:number): number {{ return {expr}; }}
test("score", () => {{ assert.strictEqual(score(8,5,3), -78); }});
"#
                ),
            ),
            (
                "blood/operands.blood",
                &format!(
                    r#"pub fn score(x:i32, y:i32, z:i32) -> i32 {{ {expr} }}
test "score" {{ assert score(8,5,3) == -78; }}
"#
                ),
            ),
            (
                "c/operands.c",
                &format!(
                    r#"#include <assert.h>
int score(int x, int y, int z) {{ return {expr}; }}
void test_score(void) {{ assert(score(8,5,3) == -78); }}
"#
                ),
            ),
            (
                "runner.c",
                "void test_score(void); int main(void) { test_score(); return 0; }",
            ),
        ],
    );
    run(&dir.join("go"), "go", &["test", "."]);
    run(&dir.join("ts"), "node", &["--test", "operands.test.ts"]);
    run(
        &dir,
        "clang",
        &["c/operands.c", "runner.c", "-o", "reference"],
    );
    run(&dir, "./reference", &[]);
    for lang in [
        SourceLang::Blood,
        SourceLang::C,
        SourceLang::Go,
        SourceLang::TypeScript,
    ] {
        let folder = if lang == SourceLang::TypeScript {
            "ts"
        } else {
            lang.as_str()
        };
        check(lang, &dir.join(folder), 1, 1, 1);
    }
}

#[test]
fn c_header_guards_can_reenter_and_share_nested_types() {
    let dir = source_tree(
        "pricing",
        &[
            (
                "pkg/price.h",
                r#"#ifndef PRICE_H
#define PRICE_H
#include "price_detail.h"
typedef struct { Rate rate; int count; } Invoice;
int total(Invoice invoice);
#endif
"#,
            ),
            (
                "pkg/price_detail.h",
                r#"#if !defined(RATE_H)
#define RATE_H
#include "price.h"
typedef struct { int cents; } Rate;
#endif
"#,
            ),
            (
                "pkg/price.c",
                r#"#include "price.h"
int total(Invoice invoice) { return invoice.rate.cents * invoice.count; }
"#,
            ),
            (
                "pkg/test_price.c",
                r#"#include <assert.h>
/*
#include "ignored-comment.h"
*/
#include "price.h"
#if 0
#include "disabled.h"
#elif defined(PRICE_H)
#define ITEMS 5
#else
#error "missing price"
#endif
void test_invoice(void) {
    Rate rate = {4};
    Invoice invoice = {rate, ITEMS};
    assert(total(invoice) == 20);
}
"#,
            ),
            (
                "runner.c",
                "void test_invoice(void); int main(void) { test_invoice(); return 0; }",
            ),
        ],
    );
    run(
        &dir,
        "clang",
        &[
            "pkg/price.c",
            "pkg/test_price.c",
            "runner.c",
            "-o",
            "pricing",
        ],
    );
    run(&dir, "./pricing", &[]);
    check(SourceLang::C, &dir.join("pkg"), 2, 1, 1);
}

#[test]
fn invalid_local_includes_and_ambiguous_blood_exports_are_rejected() {
    let dir = source_tree(
        "includes",
        &[
            ("outer.h", "int outside(void);"),
            ("pkg/outside.c", "#include \"../outer.h\"\n"),
            ("pkg/recursive.c", "#include \"loop.h\"\n"),
            ("pkg/loop.h", "#include \"loop.h\"\n"),
            (
                "blood/one.blood",
                "namespace common; pub const UNIT:i32 = 1;",
            ),
            (
                "blood/two.blood",
                "namespace common; pub const UNIT:i32 = 2;",
            ),
        ],
    );
    let report = port_package(
        SourceLang::C,
        &dir.join("pkg"),
        &dir.join("out"),
        &PortOptions::default(),
    )
    .expect("report malformed includes");
    assert_eq!(report.parse_errors, 2);
    assert!(port_package(
        SourceLang::Blood,
        &dir.join("blood"),
        &dir.join("out-blood"),
        &PortOptions::default()
    )
    .is_err());
}

#[test]
fn go_distribution_ascii_package_runs_all_original_tables() {
    let env = Command::new("go")
        .args(["env", "GOROOT"])
        .output()
        .expect("locate Go distribution");
    assert!(env.status.success());
    let root = PathBuf::from(String::from_utf8(env.stdout).expect("GOROOT path").trim());
    let dir = root.join("src/net/http/internal/ascii");
    run(&dir, "go", &["test", "-count=1", "."]);
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..PortOptions::default()
    };
    let out =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("go_ascii_{}", std::process::id()));
    let report = port_package(SourceLang::Go, &dir, &out, &opts).expect("original Go package");
    assert_eq!(report.parse_errors, 0);
    assert_eq!(report.files_total, 2);
    assert_eq!(report.prod_fns_clean, 5);
    assert_eq!(report.test_fns_clean, 2);
    assert!(report.diag_counts.is_empty(), "{report:?}");
    let run = report.slime_check.expect("check original tests");
    assert!(run.check_ok, "{run:?}");
    assert_eq!(run.tests_passed, 2, "{run:?}");
    assert_eq!(run.tests_failed, 0);
}

#[test]
fn go_test_table_must_execute_each_row_and_preserve_escape_sequences() {
    let dir = source_tree(
        "ascii_control",
        &[
            ("go.mod", "module example.org/controls\ngo 1.21\n"),
            (
                "fold_test.go",
                r#"package controls
import "testing"
func TestTable(t *testing.T) {
    cases := []struct { name, input string; want bool }{
        {name: "empty"},
        {name: "byte escape", input: "\x41", want: true},
        {name: "bad expectation", input: "A", want: false},
    }
    for _, tc := range cases {
        t.Run(tc.name, func(t *testing.T) {
            if (tc.input == "A") != tc.want { t.Error("table mismatch") }
        })
    }
}
"#,
            ),
        ],
    );
    let native = Command::new("go")
        .args(["test", "-count=1", "."])
        .current_dir(&dir)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .output()
        .expect("Go");
    assert!(!native.status.success());
    let stdout = String::from_utf8_lossy(&native.stdout);
    assert!(stdout.contains("bad_expectation"), "{stdout}");
    assert!(!stdout.contains("byte_escape"), "{stdout}");
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..PortOptions::default()
    };
    let report = port_package(SourceLang::Go, &dir, &dir.with_extension("out"), &opts)
        .expect("table control");
    let run = report.slime_check.expect("checked failing case");
    assert!(run.check_ok, "{run:?}");
    assert_eq!(run.tests_failed, 1, "{run:?}");
    assert!(run.summary.contains("table mismatch"), "{run:?}");
}

#[test]
fn go_owned_simple_case_mapping_preserves_unicode_and_file_local_aliases() {
    let dir = source_tree(
        "mapped",
        &[
            ("go.mod", "module example.org/mapped\ngo 1.21\n"),
            (
                "lower.go",
                r#"package mapped
import text "strings"
func Fold(s string) string { return text.ToLower(s) }
"#,
            ),
            (
                "lower_test.go",
                r#"package mapped
import "testing"
import text "unicode"
func TestUnicode(t *testing.T) {
    if Fold("AİΣKGÖ") != "aiσkgö" { t.Fatal("simple Unicode mapping") }
    if Fold("\xC3\x89\u00C5\U00010400") != "éå𐐨" { t.Fatal("escaped text") }
    if text.MaxASCII != 127 { t.Fatal("ASCII boundary") }
}
"#,
            ),
        ],
    );
    run(&dir, "go", &["test", "-count=1", "."]);
    check(SourceLang::Go, &dir, 2, 1, 1);
}

#[test]
fn go_subtest_return_does_not_skip_the_enclosing_test() {
    let dir = source_tree(
        "returning",
        &[
            ("go.mod", "module example.org/returning\ngo 1.21\n"),
            (
                "early_test.go",
                r#"package returning
import "testing"
func TestOuter(t *testing.T) {
    t.Run("skip work", func(s *testing.T) { return })
    t.Error("outer test still runs")
}
"#,
            ),
        ],
    );
    let native = Command::new("go")
        .args(["test", "-count=1", "."])
        .current_dir(&dir)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .output()
        .expect("Go");
    assert!(!native.status.success());
    assert!(String::from_utf8_lossy(&native.stdout).contains("outer test still runs"));
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..PortOptions::default()
    };
    let report = port_package(SourceLang::Go, &dir, &dir.with_extension("out"), &opts)
        .expect("return control");
    let run = report.slime_check.expect("checked failing case");
    assert!(run.check_ok, "{run:?}");
    assert_eq!(run.tests_failed, 1, "{run:?}");
    assert!(run.summary.contains("outer test still runs"), "{run:?}");
}

#[test]
fn blood_0027_qualified_namespace_values_and_local_calls() {
    let dir = source_tree("real_scales", &[
        ("package.blood", "Package { name: \"scales\", src: \"src\" }\n"),
        ("src/length.blood", "namespace measures.us\npub fn inches(x: i32) -> i32 { x * 12 }\n"),
        ("src/count.blood", "namespace measures.us\npub const DOZEN: i32 = 12\n"),
        ("src/metric.blood", "namespace measures.metric\npub fn ticks(n: i32) -> i32 { n * 10 }\n"),
        ("src/api.blood", "namespace scales\npub fn both(n: i32) -> i32 { measures.us.inches(n) + measures.metric.ticks(n) }\n"),
        ("src/scale_tests.blood", "namespace scales\ntest \"lengths\" {\n    assert both(4) == 88\n    assert measures.us.DOZEN == 12\n}\n")
    ]);
    if let Some(exe) = std::env::var_os("BLOOD_BIN") {
        let native = Command::new(exe)
            .current_dir(&dir)
            .args(["test", "--offline"])
            .output()
            .expect("Blood compiler");
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&native.stdout),
            String::from_utf8_lossy(&native.stderr)
        );
        assert!(
            native.status.success() && log.contains("executed=1 passed=1 failed=0"),
            "{log}"
        );
    }
    check(SourceLang::Blood, &dir, 5, 3, 1);
}

#[test]
fn blood_lane_masks_byte_buffers_and_repetition() {
    let dir = source_tree("lane_mask", &[
        ("package.blood", "Package { name: \"lanes\", src: \"src\" }\n"),
        ("src/lane.blood", r#"namespace lanes
priv fn marks(v: simd<u8, 16>) -> u32 {
    ((v == 0x1Bu8) | (v == 0xFFu8)).bitmask()
}
pub fn copy_marks(b: [u8], at: u64, mut dst: std.bytes.Bytes) -> u32 {
    let v: simd<u8, 16> = std.simd.u8x16.load(b, at)
    let block: [u8; 18] = [0x11u8; 18]
    std.simd.u8x16.store(v, mut block, 2u64)
    dst.push_bytes(block[1u64..18u64])
    marks(v)
}
"#),
        ("src/lane_tests.blood", r#"namespace lanes
test "first and last lane" {
    let out = std.bytes.Bytes.new()
    let bits: u32 = copy_marks(b"z\x1b00000000000000\xff", 1u64, mut out)
    assert bits == 0x8001u32
    assert out.len() == 17u64
    assert out.view_of()[0u64] == 0x11u8
    assert out.view_of()[16u64] == 0xFFu8
}
"#),
    ]);
    if let Some(exe) = std::env::var_os("BLOOD_BIN") {
        let native = Command::new(exe)
            .current_dir(&dir)
            .args(["test", "--offline"])
            .env("BLOOD_JOBS", "2")
            .output()
            .expect("Blood compiler");
        let log = format!("{}{}", String::from_utf8_lossy(&native.stdout), String::from_utf8_lossy(&native.stderr));
        assert!(native.status.success() && log.contains("executed=1 passed=1 failed=0"), "{log}");
    }
    check(SourceLang::Blood, &dir, 2, 2, 1);
}

#[test]
fn blood_internal_byte_tests_keep_private_access_and_text_boundaries() {
    let dir = source_tree("byte_order", &[
        ("package.blood", "Package { name: \"byte_order\", src: \"src\" }\n"),
        ("src/pack.blood", r#"namespace packing
fn fill(mut out: std.bytes.Bytes) {
    out.push_u32_le(0x12345678u32)
    out.push_u16_le(0xCCDDu16)
    out.resize(9u64, 0xFFu8)
    out.resize(7u64, 0xEEu8)
}
"#),
        ("src/pack_tests.blood", r#"namespace packing
test "private byte order" {
    let out = std.bytes.Bytes.new()
    fill(mut out)
    let b: [u8] = out.view_of()
    assert std.bytes.eq(b, b"\x78\x56\x34\x12\xdd\xcc\xff")
    assert std.bytes.load_u16_le(b, 4u64) == 0xCCDDu16
    assert std.bytes.load_u32_le(b, 0u64) == 0x12345678u32
    assert std.text.from_utf8_lossy(b"\xf0\x9f\x8c\x8d\xff!") == "\u{1F30D}\u{FFFD}!"
}
"#),
    ]);
    if let Some(exe) = std::env::var_os("BLOOD_BIN") {
        let native = Command::new(exe)
            .current_dir(&dir)
            .args(["test", "--offline"])
            .env("BLOOD_JOBS", "2")
            .env("BLOOD_NO_VERDICT_CACHE", "1")
            .output()
            .expect("Blood compiler");
        let log = format!("{}{}", String::from_utf8_lossy(&native.stdout), String::from_utf8_lossy(&native.stderr));
        assert!(native.status.success() && log.contains("executed=1 passed=1 failed=0"), "{log}");
    }
    check(SourceLang::Blood, &dir, 2, 1, 1);
}

#[test]
fn go_rune_boundaries_and_local_assertion_closures() {
    let dir = source_tree("rune_boundaries", &[
        ("go.mod", "module local/bounds\n\ngo 1.20\n"),
        ("bound.go", r#"package bounds
import u "unicode/utf8"

func Inside(s string) (string, rune, rune) {
    if len(s) == 0 { return s, u.RuneError, u.RuneError }
    first, width := u.DecodeRuneInString(s)
    s = s[width:]
    last, size := u.DecodeLastRuneInString(s)
    s = s[:len(s)-size]
    return s, first, last
}
"#),
        ("bound_test.go", r#"package bounds
import "testing"

func TestInside(t *testing.T) {
    check := func(t *testing.T, input, want string, left, right rune) {
        t.Helper()
        got, x, y := Inside(input)
        if got != want || x != left || y != right { t.Fatal("rune boundaries") }
    }
    check(t, "🕊a中", "a", '🕊', '中')
    check(t, "é", "", 'é', 65533)
    check(t, "", "", 65533, 65533)
}
"#),
    ]);
    if Command::new("go").arg("version").output().is_ok() {
        run(&dir, "go", &["test", "-count=1", "."]);
    }
    check(SourceLang::Go, &dir, 2, 1, 1);
}

#[test]
fn go_invalid_bytes_round_trip_and_prefix_rebinding() {
    let dir = source_tree(
        "raw_bytes",
        &[
            ("go.mod", "module local/raw\n\ngo 1.20\n"),
            (
                "bytes.go",
                r#"package raw
import "unicode/utf8"

var cutoff = [...]byte{0xFE, 0xFF}
func Build(r rune) (s string) {
    b := make([]byte, 4)
    n := utf8.EncodeRune(b, r)
    b = append(b[:n], cutoff[:]...)
    return string(b)
}
func Bounds(a, b string) (string, string, bool) {
    x, n := utf8.DecodeLastRuneInString(a)
    y, m := utf8.DecodeLastRuneInString(b)
    a = a[:len(a)-n]
    b = b[:len(b)-m]
    return a, b, x == y
}
func Verify(a, b string) bool {
    var same bool
    a, b, same = Bounds(a, b)
    if !same || len(a) != 5 || len(b) != 1 { return false }
    cp, n := utf8.DecodeRuneInString(a)
    last, m := utf8.DecodeLastRuneInString(a)
    return cp == '🌍' && n == 4 && last == utf8.RuneError && m == 1 && a[4] == 0xFE && b[0] == 'a'
}
"#,
            ),
            (
                "bytes_test.go",
                r#"package raw
import "testing"

func TestVerify(t *testing.T) {
    if !Verify(Build('🌍'), "a�") { t.Fatal("bytes and decoded scalar widths") }
}
"#,
            ),
        ],
    );
    if Command::new("go").arg("version").output().is_ok() {
        run(&dir, "go", &["test", "-count=1", "."]);
    }
    check(SourceLang::Go, &dir, 2, 3, 1);
}

#[test]
fn c_unsigned_state_round_trips_through_borrowed_structs() {
    let dir = source_tree(
        "meter",
        &[
            (
                "pkg/meter.h",
                r#"#ifndef METER_H
#define METER_H 1
#include <stdint.h>
#if __cplusplus
extern "C" {
#endif
struct counter { uint64_t total; uint32_t count; };
typedef struct counter counter_t;
uint32_t update(counter_t *c, uint32_t n);
uint32_t advance(counter_t *c);
#if __cplusplus
}
#endif
#endif
"#,
            ),
            (
                "pkg/meter.c",
                r#"#include "meter.h"
uint32_t update(counter_t *c, uint32_t n) {
    c->total += n;
    c->count += 1u;
    return c->total >> 2u;
}
uint32_t advance(counter_t *c) {
    uint32_t r = update(c, 4u);
    return (-r) & 31;
}
"#,
            ),
            (
                "pkg/test_meter.c",
                r#"#include <assert.h>
#include "meter.h"
void test_meter(void) {
    counter_t c = { 0x400000000ULL, 0u };
    assert(advance(&c) == 31u);
    assert(update(&c, 5u) == 2u);
    assert(c.count == 2u);
    assert(c.total == 0x400000009ULL);
}
"#,
            ),
            (
                "runner.c",
                "void test_meter(void); int main(void) { test_meter(); return 0; }",
            ),
        ],
    );
    run(
        &dir,
        "clang",
        &[
            "-std=c11",
            "pkg/meter.c",
            "pkg/test_meter.c",
            "runner.c",
            "-o",
            "meter",
        ],
    );
    run(&dir, "./meter", &[]);
    check(SourceLang::C, &dir.join("pkg"), 2, 2, 1);
}

#[test]
fn c_static_struct_state_flows_across_modules_and_repeated_calls() {
    let dir = source_tree(
        "state",
        &[
            ("pkg/clock.h", "unsigned tick(void); unsigned pair(void);\n"),
            ("pkg/count.c", r#"#include "clock.h"
#define START { 7u }
struct Count { unsigned value; };
static struct Count state = START;
static unsigned next(struct Count *c) {
    c->value += 2u;
    return c->value;
}
unsigned tick(void) { return next(&state); }
"#),
            ("pkg/pair.c", r#"#include "clock.h"
unsigned pair(void) {
    unsigned a = tick();
    unsigned b = tick();
    return a * 100u + b;
}
"#),
            ("pkg/test_clock.c", r#"#include <assert.h>
#include "clock.h"
void test_clock(void) {
    assert(pair() == 911u);
    assert(tick() == 13u);
    assert(pair() == 1517u);
}
"#),
            ("runner.c", "void test_clock(void); int main(void) { test_clock(); return 0; }"),
        ],
    );
    run(&dir, "clang", &["-std=c11", "pkg/count.c", "pkg/pair.c", "pkg/test_clock.c", "runner.c", "-o", "clock"]);
    run(&dir, "./clock", &[]);
    check(SourceLang::C, &dir.join("pkg"), 3, 3, 1);
}

#[test]
fn c_partial_designators_keep_field_identity_and_zero_fill() {
    let dir = source_tree(
        "designators",
        &[
            ("pkg/test_init.c", r#"#include <assert.h>
struct Meter { unsigned first; unsigned middle; unsigned last; };
static struct Meter m = {.last = 12u, .first = 3u };
void test_init(void) {
    struct Meter local = {.middle = 81u, 42u};
    assert(m.first == 3u && m.middle == 0u && m.last == 12u);
    assert(local.first == 0u && local.middle == 81u && local.last == 42u);
}
"#),
            ("runner.c", "void test_init(void); int main(void) { test_init(); return 0; }"),
        ],
    );
    run(&dir, "clang", &["-std=c11", "pkg/test_init.c", "runner.c", "-o", "init"]);
    run(&dir, "./init", &[]);
    check(SourceLang::C, &dir.join("pkg"), 1, 0, 1);
}

#[test]
fn typescript_nested_suites_preserve_names_and_module_constants() {
    let dir = source_tree(
        "nested_suites",
        &[
            (
                "package.json",
                r#"{"name":"rates","version":"1.0.0","type":"module"}"#,
            ),
            (
                "rates.ts",
                r#"
const base = 1000;
const hour: number = base * 60 * 60;
export function hours(count: number): number { return count * hour; }
"#,
            ),
            (
                "rates.test.ts",
                r#"
import { describe, it } from "node:test";
import assert from "node:assert";
import { hours } from "./rates.ts";
describe("hours", () => {
    describe("forward", () => {
        it("half", () => { assert.strictEqual(hours(0.5), 1800000); });
    });
    describe("reverse", () => {
        it("half", () => { assert.strictEqual(hours(-0.5), -1800000); });
    });
});
"#,
            ),
        ],
    );
    run(&dir, "node", &["--test", "rates.test.ts"]);
    check(SourceLang::TypeScript, &dir, 2, 1, 2);
}

#[test]
fn typescript_guards_and_named_captures_are_executed() {
    let dir = source_tree(
        "labels",
        &[
            (
                "package.json",
                r#"{"name":"labels","version":"1.0.0","type":"module"}"#,
            ),
            (
                "labels.ts",
                r#"
export function label(input: string): string;
export function label(input: number): string;
export function label(input: string | number): string {
    if (typeof input === "number") { return `#${Math.round(input)}`; }
    if (typeof input !== "string" || input.length === 0) { throw new Error("empty"); }
    const found = /^(?<name>[a-z]+)(?<level>\d+)?$/i.exec(input);
    if (!found?.groups) { return "invalid"; }
    const { name, level = "0" } = found.groups as { name: string; level?: string; };
    return `${name.toLowerCase()}:${level}`;
}
"#,
            ),
            (
                "labels.test.ts",
                r##"
import { describe, it } from "node:test";
import assert from "node:assert";
import { label } from "./labels.ts";
describe("label", () => {
    it("named", () => { assert.strictEqual(label("AbC007"), "abc:007"); });
    it("absent", () => { assert.strictEqual(label("Hi"), "hi:0"); });
    it("invalid", () => { assert.strictEqual(label("1a"), "invalid"); });
    it("round", () => { assert.strictEqual(label(-2.5), "#-2"); });
    it("throw", () => { assert.throws(() => { label(""); }); });
});
"##,
            ),
        ],
    );
    run(&dir, "node", &["--test", "labels.test.ts"]);
    check(SourceLang::TypeScript, &dir, 2, 1, 5);
}

#[test]
fn typescript_checked_calls_preserve_strings_special_numbers_and_failures() {
    let dir = source_tree(
        "scalar_contracts",
        &[
            (
                "package.json",
                r#"{"name":"tagged","version":"1.0.0","type":"module"}"#,
            ),
            (
                "measure.ts",
                r#"
export function measure(input: number | string): number | string {
    if (typeof input === 'string') { return input + ":" + input.length; }
    if (input < 0) { throw new Error("negative"); }
    return input;
}
"#,
            ),
            (
                "measure.test.ts",
                r#"
import { it } from "node:test";
import assert from "node:assert";
import { measure } from "./measure.ts";
it("scalars", () => {
    assert.strictEqual(measure("🎯x"), "🎯x:3");
    assert.strictEqual(measure(-0), -0);
    assert.strictEqual(measure(NaN), NaN);
    assert.throws(() => { measure(-2); });
});
"#,
            ),
        ],
    );
    run(&dir, "node", &["--test", "measure.test.ts"]);
    check(SourceLang::TypeScript, &dir, 2, 1, 1);
    fs::write(
        dir.join("measure.test.ts"),
        r#"
import { it } from "node:test";
import assert from "node:assert";
import { measure } from "./measure.ts";
it("wrong sign", () => { assert.strictEqual(measure(-0), 0); });
it("missing exception", () => { assert.throws(() => { measure(42); }); });
"#,
    )
    .expect("negative fixture");
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    let report = port_package(
        SourceLang::TypeScript,
        &dir,
        &dir.with_extension("negative"),
        &opts,
    )
    .expect("negative package");
    assert_eq!(
        report.slime_check.expect("negative results").tests_failed,
        2
    );
}

#[test]
fn typescript_guarded_blocks_restore_outer_local_and_module_types() {
    let dir = source_tree(
        "checked_scope",
        &[
            ("package.json", r#"{"name":"scope","version":"1.0.0","type":"module"}"#),
            ("scope.ts", r#"
const scale = 3;
export function units(input: number | string): number {
    const count = 2;
    { const count = 9; }
    if (typeof input === "string") {
        const scale = 7;
        if (input.length === 2) { return scale; }
    } else {
        const scale = 5;
        if (input === 1) { return scale; }
    }
    return count * scale;
}
"#),
            ("scope.test.ts", r#"
import { it } from "node:test";
import assert from "node:assert";
import { units } from "./scope.ts";
it("restore", () => {
    assert.strictEqual(units("hi"), 7);
    assert.strictEqual(units(1), 5);
    assert.strictEqual(units("abc"), 6);
    assert.strictEqual(units(2), 6);
});
"#),
        ],
    );
    run(&dir, "node", &["--test", "scope.test.ts"]);
    check(SourceLang::TypeScript, &dir, 2, 1, 1);
}

#[test]
fn blood_record_defaults_and_named_enum_fields_are_not_positional() {
    let dir = source_tree("records", &[
        ("package.blood", "Package { name: \"measure\", caps: [] }\n"),
        ("width.blood", r#"namespace measure
@derive(Copy)
pub struct Point { pub x: i32 = 7, pub y: i32 = 30 }
pub enum Scale { Project { point: Point, weight: i32 }, Zero }
pub fn area(p: Scale) -> i32 {
    match p {
        Scale.Project { weight, point } => (point.x + point.y) * weight
        .Zero => 0
    }
}
test "defaults" {
    let p = Point { x: 1 }
    assert area(Scale.Project { weight: 2, point: p }) == 62
    assert area(.Project { point: Point {}, weight: 3 }) == 111
}
"#),
    ]);
    if let Some(exe) = std::env::var_os("BLOOD_BIN") {
        let native = Command::new(exe)
            .current_dir(&dir)
            .args(["test", "--offline"])
            .env("BLOOD_JOBS", "2")
            .output()
            .expect("Blood compiler");
        let log = format!("{}{}", String::from_utf8_lossy(&native.stdout), String::from_utf8_lossy(&native.stderr));
        assert!(native.status.success() && log.contains("executed=1 passed=1 failed=0"), "{log}");
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_runtime_budget_observes_selected_path_and_checks_early_returns() {
    let source = r#"namespace budgets
@budget(max_heap_allocs: 0, runtime: true)
pub fn maybe(n: u64) -> u64 {
    if n == 0 { return 42 }
    let xs: Vec<u64> = Vec.with_capacity(n)
    xs.push(n)
    return xs[0]
}
@budget(max_heap_allocs: 1, runtime: true)
pub fn always(n: u64) -> u64 {
    let xs: Vec<u64> = Vec.with_capacity(n)
    xs.push(n)
    xs[0]
}
test "within budget" {
    assert maybe(0) == 42
    assert always(3) == 3
}
"#;
    let dir = source_tree("budgets", &[
        ("package.blood", "Package { name: \"budgets\", caps: [] }\n"),
        ("budget.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
    let bad = source.replace("maybe(0) == 42", "maybe(3) == 3");
    fs::write(dir.join("budget.blood"), bad).expect("over-budget call");
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    let report = port_package(SourceLang::Blood, &dir, &dir.with_extension("negative"), &opts)
        .expect("negative package");
    let run = report.slime_check.expect("checked test");
    assert!(run.check_ok);
    assert_eq!(run.tests_failed, 1);
}

#[test]
fn blood_record_update_preserves_base_once_and_respects_source_order() {
    let dir = source_tree("updates", &[
        ("package.blood", "Package { name: \"updates\", caps: [] }\n"),
        ("update.blood", r#"namespace updates
@derive(Copy)
pub struct Point { pub x: i32 = 7, pub y: i32 = 30 }
priv fn tick(mut n: i32) -> i32 { n += 1; n }
priv fn make(mut n: i32) -> Point { Point { x: 9, y: tick(mut n) } }
test "update" {
    let n = 0
    let p = Point { x: tick(mut n), ..make(mut n) }
    assert n == 2
    assert p.x == 1 && p.y == 2
}
"#),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_numeric_input_distinguishes_malformed_from_ieee_values() {
    let dir = source_tree("numeric", &[
        ("package.blood", "Package { name: \"numeric\", caps: [] }\n"),
        ("numeric.blood", r#"namespace numeric
priv fn parse(text: str) -> f32 {
    try { std.num.parse_f32(text)? } catch { std.Malformed { .. } => 88.0f32 }
}
test "IEEE and complete token" {
    assert !std.f32.is_finite(parse("-1e60"))
    assert !std.f32.is_finite(parse("+NaN"))
    assert !std.f32.is_finite(parse("-Infinity"))
    assert parse(".") == 88.0f32 && parse(" 1") == 88.0f32
    assert parse("1.e5") == 100000.0f32
    assert parse("-.5") == -0.5f32
}
"#),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_typed_loops_open_slice_defaults_and_seeded_rows() {
    let dir = source_tree("partial", &[
        ("package.blood", "Package { name: \"partial\", caps: [] }\n"),
        ("partial.blood", r#"namespace partial
pub fn total(data: [u8], start: u64 = 1u64, extra: u64 = 5u64) -> u64 {
    let n = extra
    for i: u64 in start..data.len() { n += data[i].to_u64() }
    n
}
test "defaulted" (seed: u64) {
    let data: [u8; 4] = [1, 4, 7, 9]
    assert total(data[..3]) == 16
    assert total(data[1..], 2, seed) == 9 + seed
    assert total(data[..], 2) == 21
}
"#),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline", "--seeds", "0:8"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
    let path = dir.join("partial.blood");
    let source = fs::read_to_string(&path).expect("input");
    fs::write(path, source.replace("9 + seed", "9 + seed % 7")).expect("case seven");
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    let report = port_package(SourceLang::Blood, &dir, &dir.with_extension("negative"), &opts)
        .expect("negative package");
    let run = report.slime_check.expect("checked test");
    assert!(run.check_ok);
    assert_eq!(run.tests_failed, 1);
}

#[test]
fn blood_default_budget_checks_only_executed_allocations() {
    let source = r#"namespace reuse
@budget(max_heap_allocs: 0)
pub fn append(mut xs: Vec<u8>, byte: u8) {
    xs.push(byte)
}
test "spare room" {
    let bytes: Vec<u8> = Vec.with_capacity(2)
    bytes.push(11)
    append(mut bytes, 42)
    assert bytes[0] == 11 && bytes[1] == 42
}
"#;
    let dir = source_tree("reuse", &[
        ("package.blood", "Package { name: \"reuse\", caps: [] }\n"),
        ("reuse.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
    let bad = source.replace("with_capacity(2)", "with_capacity(1)");
    fs::write(dir.join("reuse.blood"), bad).expect("force growth");
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    let report = port_package(SourceLang::Blood, &dir, &dir.with_extension("negative"), &opts)
        .expect("negative package");
    let run = report.slime_check.expect("checked test");
    assert!(run.check_ok);
    assert_eq!(run.tests_failed, 1);
}

#[test]
fn blood_byte_views_overlap_and_transactional_errors() {
    let source = r#"namespace parts
@derive(Eq, Copy)
pub enum Problem { Aborted }

priv fn rewrite(mut bytes: [u8]) {
    std.bytes.store_u32_le_slice(mut bytes, 0, 0x40302010u32)
    std.bytes.store_u16_le_slice(mut bytes, 1, std.bytes.load_u16_le(bytes, 0))
}

priv fn emit(mut out: Vec<u8>, reject: bool) -> u64 fails { Problem } {
    let count = out.write_spare_u8(6) { mut writer =>
        writer.push_bytes(b"xy")
        writer.copy_within(2, 4)
        if reject { fail Problem.Aborted }
    }
    count
}

test "bounded views preserve the unborrowed prefix and suffix" {
    let out = Vec.from_fn<u8>(6) { i => (250 + i).to_u8() }
    let snapshot = out.slice(1, 5)
    rewrite(mut out.slice_mut(1, 5))
    assert std.bytes.eq(out, [250u8, 16, 16, 32, 64, 255])
    assert std.bytes.eq(snapshot, [251u8, 252, 253, 254])
    out.copy_within(2, 0, 4)
    assert std.bytes.eq(out, [250u8, 16, 250, 16, 16, 32])
}
test "spare writers copy forward and roll back on failure" {
    let out: Vec<u8> = Vec.with_capacity(16)
    out.push(7)
    let rejected = try emit(mut out, true)
    assert rejected is .Err(.Aborted)
    assert out.len() == 1 && out[0] == 7
    assert emit(mut out, false)? == 6
    assert std.bytes.eq(out.view_of()[1..], b"xyxyxy")
}
"#;
    let dir = source_tree("parts", &[
        ("package.blood", "Package { name: \"parts\", caps: [] }\n"),
        ("parts.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 2);
}

#[test]
fn blood_zeroed_writes_commit_initialized_prefix_and_translated_indices() {
    let source = r#"namespace writes
@budget(max_heap_allocs: 0)
pub fn warm(mut out: Vec<u8>, n: u64) -> u64 needs { std.test.Asserts } {
    out.write_zeroed_u8(n) { mut dst =>
        assert dst.len() == n
        for i in 0..n { assert dst[i] == 0 }
        dst[0] = 0x11
        dst[n - 2] = 0x70
        n - 1
    }
}
test "short write" {
    let out: Vec<u8> = Vec.with_capacity(8)
    out.push(4)
    assert warm(mut out, 4) == 3
    assert std.bytes.eq(out, [4u8, 17, 0, 112])
    let middle = out.slice_mut(1, 3)
    middle[1] = 31
    assert out[2] == 31
}
"#;
    let dir = source_tree("writes", &[
        ("package.blood", "Package { name: \"writes\", caps: [] }\n"),
        ("writes.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_checked_error_and_associated_constant_match() {
    let source = r#"namespace flags
@derive(Copy, Eq)
pub enum Fault { Empty, Large }
@derive(Copy, Eq)
pub struct Token { pub id: u64, pub marker: Option<u64> = .None }
pub const Token.FIRST: Token = Token { id: 1 }
pub fn Token.checked(n: u64) -> Token fails { Fault } {
    if n == 0 { fail Fault.Empty }
    if n > 100 { fail Fault.Large }
    Token { id: n }
}
test "success and error retain their payloads" {
    let assert .Ok(v) = try Token.checked(1)
    let assert .Err(e) = try Token.checked(101)
    assert v == Token.FIRST
    assert e == .Large
}
"#;
    let dir = source_tree("checked_errors", &[
        ("package.blood", "Package { name: \"flags\", caps: [] }\n"),
        ("flags.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
    let bad = source.replace("try Token.checked(101)", "try Token.checked(1)");
    fs::write(dir.join("flags.blood"), bad).expect("wrong checked variant");
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    let report = port_package(SourceLang::Blood, &dir, &dir.with_extension("negative"), &opts)
        .expect("negative package");
    let run = report.slime_check.expect("checked test");
    assert!(run.check_ok);
    assert_eq!(run.tests_failed, 1);
}

#[test]
fn blood_move_order_and_record_map_preserve_collisions_and_replacements() {
    let source = r#"namespace parcels
pub struct Parcel { pub id: u64 }
impl std.Eq for Parcel {
    fn eq(a: Self, b: Self) -> bool { a.id == b.id }
}
impl std.Hash for Parcel {
    fn hash(_key: Self) -> u64 { 0u64 }
}
pub fn record(move packets: Vec<Parcel>) -> u64 {
    let lookup: Map<Parcel, u64> = Map.new()
    let stamp: u64 = 0
    for p in move packets {
        stamp = stamp * 10 + p.id
        lookup.insert(move p, stamp)
    }
    let assert .Some(a) = lookup.get_cloned(Parcel { id: 6 })
    let assert .Some(b) = lookup.get_cloned(Parcel { id: 8 })
    a + b
}
"#;
    let tests = r#"namespace parcels.tests
test "same hash with replacement and order-sensitive payload" {
    let packets: Vec<parcels.Parcel> = [
        parcels.Parcel { id: 6 },
        parcels.Parcel { id: 8 },
        parcels.Parcel { id: 6 },
    ]
    assert parcels.record(move packets) == 754
}
"#;
    let dir = source_tree("parcels", &[
        ("package.blood", "Package { name: \"parcels\", caps: [] }\n"),
        ("records.blood", source),
        ("key_tests.blood", tests),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 2, 3, 1);
}

#[test]
fn blood_wide_quotients_carries_and_signed_limb_roundtrip() {
    let source = r#"namespace widths
@budget(max_heap_allocs: 0)
pub fn ratio(n: u64) -> (u64, u64) fails { std.DivByZero, std.Overflow } {
    let p = std.u64.mul_wide(n, n)
    std.u64.div_rem_wide(p, n)?
}
test "wide independent answers" {
    let (sum, carry) = std.u64.carrying_add(std.u64.MAX, std.u64.MAX, true)
    assert sum == std.u64.MAX && carry
    let (dif, borrow) = std.u64.borrowing_sub(0u64, std.u64.MAX, true)
    assert dif == 0u64 && borrow
    let p = std.u64.mul_wide(std.u64.MAX, std.u64.MAX)
    assert p.hi == 18446744073709551614u64 && p.lo == 1u64
    let (q, rem) = ratio(std.u64.MAX)?
    assert q == std.u64.MAX && rem == 0u64
}
test "negative multiword dividend" {
    let base = std.bigint.BigInt.one().shl(128u64)
    let value = base.add(std.bigint.BigInt.from_u64(7u64)).neg()
    let (q, r) = value.div_rem(std.bigint.BigInt.from_u64(10u64))?
    assert q.to_str() == "-34028236692093846346337460743176821146"
    assert r.to_i64_checked()? == -3i64
    assert base.bit_len() == 129u64
}
"#;
    let dir = source_tree("widths", &[
        ("package.blood", "Package { name: \"widths\", caps: [] }\n"),
        ("widths.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 2);
}

#[test]
fn blood_signed_bit_casts_wrap_instead_of_trapping() {
    let source = r#"namespace bitcasts
test "signed boundaries" {
    let n: u64 = std.u64.MAX
    assert n.to_i64() == -1i64
    assert (-1i64).to_u64() == n
    assert std.i64.MIN.to_u64() == 9223372036854775808u64
    assert std.u64.wrapping_sub(0u64, 11u64).to_i64() == -11i64
    assert 65535u32.to_i16() == -1i16
    assert (-257i64).to_i8() == -1i8
}
"#;
    let dir = source_tree("bitcasts", &[
        ("package.blood", "Package { name: \"bitcasts\", caps: [] }\n"),
        ("bitcasts.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_typed_union_catches_wrong_radix_and_invalid_denominator() {
    let source = r#"namespace decode
pub fn digit(text: str, divisor: u64) -> u64 fails { std.Malformed, std.DivByZero } {
    if divisor == 0u64 { fail std.DivByZero {} }
    let n = std.bigint.BigInt.parse_radix(text, 16u32)?
    n.to_u64_wrapping() / divisor
}
pub fn read(text: str, divisor: u64) -> u64 {
    digit(text, divisor) catch {
        std.Malformed { at } => 1000u64 + at,
        std.DivByZero {} => 2000u64,
    }
}
test "typed catch keeps byte offset and priority" {
    assert read("-1fF", 1u64) == 18446744073709551105u64
    assert read("bad@", 0u64) == 2000u64
    assert read("bad@", 1u64) == 1003u64
    assert read("0123456789abcXeg", 1u64) == 1013u64
    assert read("FEDCBA987654321000B0", 16u64) == 840351674468990987u64
}
"#;
    let dir = source_tree("decode", &[
        ("package.blood", "Package { name: \"decode\", caps: [] }\n"),
        ("decode.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_owned_decode_retains_inline_capacity_across_a_catch() {
    let source = r#"namespace compact
pub fn decode(bytes: [u8]) -> Option<str> {
    let raw: str = std.text.from_utf8_slice(bytes) catch {
        std.Malformed { .. } => { return .None },
    }
    .Some(move raw)
}
@budget(max_heap_allocs: 0)
pub fn short() -> bool {
    let bytes: [u8; 23] = [97u8; 23]
    let value = decode(bytes[0u64..23u64])
    value == .Some("aaaaaaaaaaaaaaaaaaaaaaa")
}
test "inline limit and spill" {
    assert short()
    let bytes: [u8; 24] = [98u8; 24]
    assert decode(bytes[0u64..24u64]) == .Some("bbbbbbbbbbbbbbbbbbbbbbbb")
    let bad: [u8; 1] = [255u8]
    assert decode(bad[0u64..1u64]) is .None
}
"#;
    let dir = source_tree("compact", &[
        ("package.blood", "Package { name: \"compact\", caps: [] }\n"),
        ("compact.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_lazy_defaults_and_fallthrough_preserve_exactly_once_evaluation() {
    let source = r#"namespace defaults
pub fn step(mut total: u64) -> u64 {
    total += 1u64
    total
}
pub fn checked(value: u64) -> u64 fails { std.Overflow, std.Malformed } {
    if value > 90u64 { fail std.Overflow {} }
    if value == 0u64 { fail std.Malformed { at: value } }
    value
}
pub fn pick(value: u64) -> u64 fails { std.Overflow, std.Malformed } {
    checked(value) catch { std.Malformed { .. } => 11u64, _ => ? }
}
test "one effect and retained error" {
    let calls = 0u64
    let a = checked(9u64) ?? step(mut calls)
    let b = checked(0u64) ?? step(mut calls)
    assert a == 9u64 && b == 1u64 && calls == 1u64
    assert pick(0u64)? == 11u64
    assert pick(8u64)? == 8u64
    assert try { let _ = pick(100u64)?; false } catch { std.Overflow {} => true, _ => ? }
}
"#;
    let dir = source_tree("defaults", &[
        ("package.blood", "Package { name: \"defaults\", caps: [] }\n"),
        ("defaults.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_record_codec_preserves_unicode_and_rejects_ambiguous_input() {
    let source = r#"namespace envelopes
@derive(std.Json, std.Eq)
pub struct Pair {
    pub left: str,
    pub right: str,
}
test "escaped text, key order and invalid input" {
    let pair: Pair = Pair { left: "a\"b", right: "😀" }
    let wire: str = std.json.encode<Pair>(pair)
    assert wire == "{\"left\":\"a\\\"b\",\"right\":\"😀\"}"
    let decoded = std.json.decode<Pair>(" {\"right\" : \"\\uD83D\\uDE00\", \"left\" : \"a\\\"b\"} ")?
    assert pair == decoded
    assert (try std.json.decode<Pair>("{\"left\":\"x\",\"left\":\"y\",\"right\":\"z\"}")) is .Err(std.json.Bad { .. })
    assert (try std.json.decode<Pair>("{\"left\":\"x\",\"right\":\"z\"} false")) is .Err(std.json.Bad { .. })
}
"#;
    let dir = source_tree("envelopes", &[
        ("package.blood", "Package { name: \"envelopes\", caps: [] }\n"),
        ("envelopes.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_record_codec_skips_only_well_formed_unknown_values() {
    let source = r#"namespace labels
@derive(std.Json, std.Eq)
pub struct Label {
    pub id: str,
    pub kind: str = "plain",
}
test "unknown nested records and defaults" {
    let text = "{\"ignored\":[0,true,null,{\"nested\":[-1.25e2]}],\"id\":\"ok\",\"ignored\":{}}"
    let item = std.json.decode<Label>(text)?
    assert item == Label { id: "ok" }
    assert (try std.json.decode<Label>("{\"id\":\"x\",\"extra\":[1,]}")) is .Err(std.json.Bad { .. })
    assert (try std.json.decode<Label>("{\"kind\":\"plain\"}")) is .Err(std.json.Bad { .. })
}
"#;
    let dir = source_tree("labels", &[
        ("package.blood", "Package { name: \"labels\", caps: [] }\n"),
        ("labels.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_nested_format_and_trailing_order_closure_preserve_text_and_ties() {
    let source = r#"namespace banners
pub fn decorate(text: str, tail: str) -> str {
    "${text[..2]}:${std.text.repeat("ζ", 3)}-$tail!${text[2..]}"
}
pub fn rank() -> u64 {
    let rows: Vec<u64> = [13, 22, 15, 12]
    rows.sort_by { a, b =>
        let x = a % 10u64
        let y = b % 10u64
        if x != y { x.cmp(y) } else { b.cmp(a) }
    }
    rows[0] * 1000000 + rows[1] * 10000 + rows[2] * 100 + rows[3]
}
test "nested string and closure" {
    assert decorate("āb", "ok") == "ā:ζζζ-ok!b"
    assert rank() == 22121315u64
}
"#;
    let dir = source_tree("banners", &[
        ("package.blood", "Package { name: \"banners\", caps: [] }\n"),
        ("banners.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_fold_and_lanes_preserve_utf8_width_and_signed_selections() {
    let source = r#"namespace contrasts
pub fn inspect(bytes: [u8]) -> u64 {
    let d = std.bytes.decode_utf8_at(bytes, 1) ?? return 0u64
    let folded = std.text.fold_char(d.c)
    d.len * 1000 + folded.to_u64()
}
test "simple mapping follows UTF-8 and rejects a partial lead" {
    assert inspect("aK") == 3107u64
    assert inspect("aſ") == 2115u64
    assert inspect("a") == 0u64
}
test "sixteen lanes and narrowing" {
    let data: [u8;16] = [19u8, 40, 30, 11, 15, 8, 50, 23, 15, 10, 2, 9, 4, 7, 5, 255]
    let v = std.simd.u8x16.load(data, 0u64)
    let kept = std.simd.i16x16.widen_u8(v)
    let d = kept - std.simd.i16x16.splat(64i16)
    let low = std.simd.i16x16.splat(-80i16)
    let r = std.simd.i16x16.select(v > std.simd.u8x16.splat(15u8), d, low)
    let buf: [i16; 18] = [20i16; 18]
    std.simd.i16x16.store_slice(r, mut buf, 1u64)
    assert buf[0] == 20i16 && buf[1] == -45i16 && buf[5] == -80i16
    assert buf[16] == 191i16 && buf[17] == 20i16
}
"#;
    let dir = source_tree("contrasts", &[
        ("package.blood", "Package { name: \"contrasts\", caps: [] }\n"),
        ("contrasts.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 2);
}

#[test]
fn blood_predicate_bindings_and_loop_results_keep_scope_and_order() {
    let source = r#"namespace predicates
pub enum Side { Left, Right, Both }
pub fn ready(word: [u8], side: Side) -> bool {
    if side is .Left | .Both {
        for i in 0..word.len() {
            if word[i] == 122u8 { break false }
        } else { true }
    } else { false }
}
pub fn accepts(words: [str]) -> bool {
    words.len() == 2 && ready(words[0], .Left) && !ready(words[1], .Both)
}
test "predicate scope and early break" {
    let code: Option<u64> = .Some(21)
    assert code is .Some { .. }
    assert code is .Some(v) && v * 2 == 42
    let prefix = "blue"
    let words = ["$prefix", "${prefix}z"]
    assert accepts(words)
    assert !ready("blue", .Right)
    assert ready("", .Both)
}
"#;
    let dir = source_tree("predicates", &[
        ("package.blood", "Package { name: \"predicates\", caps: [] }\n"),
        ("predicates.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_compact_record_return_stays_inline_and_receiver_mutates() {
    let source = r#"namespace notes
pub struct Note { pub text: str, pub count: u64 }
@budget(max_heap_allocs: 0, runtime: true)
pub fn note(source: str) -> Note {
    Note { text: source.clone(), count: 0 }
}
pub fn Note.bump(mut n: Note) -> u64 {
    n.count += 1u64
    n.count
}
test "23 byte inline record and mutable receiver" {
    let before = std.perf.heap_allocs()
    let v = note("inline01234567890123456")
    assert std.perf.heap_allocs() == before
    assert v.text == "inline01234567890123456"
    assert v.bump() == 1u64
    assert v.bump() == 2u64
}
"#;
    let dir = source_tree("notes", &[
        ("package.blood", "Package { name: \"notes\", caps: [] }\n"),
        ("notes.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_mutating_call_keeps_eager_field_reads_and_text_vector_owners() {
    let source = r#"namespace phases
pub struct Log { pub flag: u64 }
pub fn Log.step(mut item: Log, current: u64) -> u64 {
    item.flag = 2
    current
}
pub fn toggle(mut item: Log, enabled: bool) -> bool {
    item.flag = 0
    enabled
}
pub fn matches(rows: [str]) -> bool {
    rows.len() == 2 && rows[1] == "red" && rows[0] == "blue"
}
test "borrow before mutation" {
    let item = Log { flag: 7 }
    assert item.step(item.flag + 1) == 8
    assert toggle(mut item, item.flag == 2)
    assert item.flag == 0
    let rows: Vec<str> = []
    rows.push("blue".clone())
    rows.push("green".clone())
    rows[1] = "red".clone()
    assert matches(rows)
}
"#;
    let dir = source_tree("phases", &[
        ("package.blood", "Package { name: \"phases\", caps: [] }\n"),
        ("phases.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_row_temporary_preserves_prior_argument_evaluation() {
    let source = r#"namespace ordered
pub fn step(mut n: u64) -> u64 { n += 1; n }
pub fn append_label(mut n: u64) -> str { n += 1; if n == 2 { "second".clone() } else { "first".clone() } }
pub fn verify(i: u64, labels: [str]) -> bool { i == 1 && labels[0] == "second" }
test "row expressions run once after earlier arguments" {
    let n = 0u64
    assert verify(step(mut n), [append_label(mut n)])
    assert n == 2u64
}
"#;
    let dir = source_tree("ordered", &[
        ("package.blood", "Package { name: \"ordered\", caps: [] }\n"),
        ("ordered.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_nested_call_reads_receiver_and_orders_side_effects() {
    let source = r#"namespace pending
pub struct Log { pub flag: u64 }
pub fn Log.test_values(mut item: Log, left: u64, right: u64) -> u64 {
    item.flag = 0
    left * 10 + right
}
pub fn sample(a: u64, mut n: u64) -> u64 { n += 1; n + a }
test "prepare both arguments before updating the receiver once" {
    let item = Log { flag: 4 }
    let n = 0u64
    assert item.test_values(sample(0u64, mut n), sample(item.flag, mut n)) == 16
    assert item.flag == 0
    assert n == 2
}
"#;
    let dir = source_tree("pending", &[
        ("package.blood", "Package { name: \"pending\", caps: [] }\n"),
        ("pending.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_borrow_origin_and_callbacks_keep_ranges_and_order() {
    let source = r#"namespace events
pub fn tail(skip: u64, data: [u8]) -> [u8] from { data } {
    data[skip..data.len()]
}
pub fn visit(data: [u8], on_event: (u64, u8) -> () from { on_event }) {
    let i = 0u64
    loop {
        if i == data.len() { break }
        let b = data[i]
        match b {
            0 => break,
            _ => on_event(i, b),
        }
        i += 1
    }
}
test "trim and iterate until terminator" {
    let data: [u8; 5] = [9u8, 12, 11, 0, 4]
    let total = 0u64
    visit(tail(1, data)) { i, byte =>
        total += (i+1) * byte.to_u64()
    }
    assert total == 34u64
}
"#;
    let dir = source_tree("events", &[
        ("package.blood", "Package { name: \"events\", caps: [] }\n"),
        ("events.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_try_scope_keeps_prior_mutations_and_short_circuits_remaining_calls() {
    let source = r#"namespace traces
@derive(Copy)
pub struct Problem { pub at: u64 }
pub fn visit(mut pos:u64, limit:u64) fails { Problem } {
    if pos == limit { fail Problem { at: pos } }
    pos += 1
}
test "first error leaves exactly the successful prefix" {
    let count = 0u64
    let stopped: bool = try {
        visit(mut count, 1)?
        visit(mut count, 1)?
        visit(mut count, 7)?
        false
    } catch {
        Problem { at } => at == 1,
    }
    assert stopped
    assert count == 1
    let missing: Option<u64> = .None
    assert (missing ?? 9u64) == 9u64
}
"#;
    let dir = source_tree("traces", &[
        ("package.blood", "Package { name: \"traces\", caps: [] }\n"),
        ("traces.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_wire_buffers_append_network_words_and_preserve_failed_writes() {
    let source = r#"namespace wire
test "hex rollback and network byte order" {
    let out: Vec<u8> = Vec.new<u8>()
    out.push_u16_be(0x1234u16)
    out.push_u24_be(0x00abcdefu32)
    let failed = try { out.push_hex_decoded("11Zf")? } catch {
        std.Malformed { at } => at,
    }
    assert failed == 2u64 && out.len() == 5
    let n = out.push_hex_decoded("aF10")?
    assert n == 2 && out.len() == 7
    assert out[0] == 0x12 && out[1] == 0x34 && out[2] == 0xab && out[4] == 0xef
    let rejected: bool = try { out.set(7, 8u8)?; false } catch {
        std.NotFound { .. } => true,
    }
    assert rejected
    out.consume(4)
    assert out.len() == 3 && out[0] == 0xef && out[1] == 0xaf
    assert (out.try_pop() ?? 0u8) == 0x10
}
"#;
    let dir = source_tree("wire", &[
        ("package.blood", "Package { name: \"wire\", caps: [] }\n"),
        ("wire.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_nested_display_and_keyed_subslice_sort() {
    let source = r#"namespace records
@derive(Copy, Show)
pub enum Tag { Normal, Custom { id:u64, offset:u8 } }
@derive(Copy, Show)
pub struct Item { pub id:u64, pub tag: Tag }
test "derived show retains type labels, order, and option" {
    let item = Item {id:3u64,tag:Tag.Custom { id:42u64, offset:4u8 }}
    let opt:Option<Item> = .Some(item)
    let text: str = std.text.show(opt)
    assert text == "Option.Some { value: Item { id: 3, tag: Tag.Custom { id: 42, offset: 4 } } }"
}
test "sort a view by captured key" {
    let rows: Vec<u64> = Vec.new<u64>()
    rows.push(100u64)
    rows.push(1u64)
    rows.push(3u64)
    rows.push(2u64)
    let key = 3u64
    let slice = rows.slice_mut(1u64,4u64)
    std.slice.sort_unstable_by(mut slice) { a, b => std.Ord.cmp(a ^ key, b ^ key) }
    assert rows[0] == 100 && rows[1] == 3 && rows[2] == 2 && rows[3] == 1
}
"#;
    let dir = source_tree("records_display", &[
        ("package.blood", "Package { name: \"records\", caps: [] }\n"),
        ("records.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 2);
}

#[test]
fn blood_separate_fields_keep_borrowed_input_live_while_writing_output() {
    let source = r#"namespace writes
pub struct Mail {
    pub payload: Vec<u8>
    pub dest: Vec<u8>
    pub index: u64
}
priv fn Mail.append(mut m:Mail, bytes:[u8]) {
    if m.dest.len() < 10 { m.dest.push_bytes(bytes) }
}
priv fn Mail.advance(mut state:Mail) {
    state.index += 1
}
pub fn Mail.transfer(mut state:Mail) {
    let input = state.payload.view_of()
    state.advance()
    state.append(input[state.index..input.len()])
}
test "nonoverlapping receiver paths" {
    let mail = Mail { payload:Vec.new<u8>(), dest:Vec.new<u8>(), index:0 }
    mail.payload.push(7u8)
    mail.payload.push(42u8)
    mail.transfer()
    assert mail.dest.len() == 1 && mail.dest[0] == 42
}
"#;
    let dir = source_tree("writes_projection", &[
        ("package.blood", "Package { name: \"writes\", caps: [] }\n"),
        ("writes.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_invalid_utf8_reports_the_offending_continuation_or_end() {
    let source = r#"namespace offsets
pub fn malformed(input:[u8])->u64 {
    try { std.bytes.validate_utf8(input)?; 99u64 } catch { std.Malformed { at } => at }
}
test "reject at first unavailable or illegal byte" {
    let truncated: [u8; 2] = [65u8, 194]
    let bad: [u8; 3] = [224u8, 143, 191]
    let noncontinuation: [u8; 3] = [239u8, 190, 65]
    let valid: [u8;3] = [239u8, 190, 128]
    assert malformed(truncated) == 2
    assert malformed(bad) == 1
    assert malformed(noncontinuation) == 2
    assert malformed(valid) == 99
}
"#;
    let dir = source_tree("offsets_utf8", &[
        ("package.blood", "Package { name: \"offsets\", caps: [] }\n"),
        ("offsets.blood", source),
    ]);
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_projected_views_and_asserted_event_payloads_remain_borrowed() {
    let source = r#"namespace frame
pub struct Node { pub data: Vec<u8> }
@derive(Copy)
pub enum State { Empty, Progress { done: u64, extra:u64 }, Count(u64) }
pub fn lookup(rows: Vec<Node>, slot:u64) -> Option<view Node> {
    if slot < rows.len() { return .Some(rows[slot]) }
    .None
}
pub fn measure(s:State) -> u64 {
    let assert .Progress { done, extra } = s
    done + extra
}
test "buffer generator and checked patterns" {
    let rows = Vec.new<Node>()
    let data = Vec.from_fn<u8>(263u64, { i => (i + 11u64).to_u8() })
    rows.push(Node { data:move data })
    let assert .Some(first) = lookup(rows,0u64)
    let state: State = .Count(first.data[260u64].to_u64())
    let assert .Count(n) = state
    assert measure(.Progress { extra:n, done:5u64 }) == 20u64
    assert rows[0].data.len() == 263u64
}
"#;
    let dir = source_tree(
        "frame_borrows",
        &[
            ("package.blood", "Package { name: \"frame\", caps: [] }\n"),
            ("frame.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_slice_layout_and_checked_byte_decoding_follow_source_abi() {
    let source = r#"namespace packets
pub struct Frame { pub kind:u8, pub data:[u8], pub count:u32, pub flags:u16 }
@repr(C)
pub struct Wire { pub kind:u8, pub data:[u8], pub count:u32, pub flags:u16 }
pub fn signed(bytes:[u8]) -> i16 {
    std.bytes.load_i16_be(bytes, 0u64)
}
test "stable slice ABI and signed decoding" {
    assert std.mem.size_of<u64>() == 8
    assert std.mem.size_of<Frame>() == 24
    assert std.mem.size_of<Wire>() == 32
    let raw = std.text.from_hex("8000ED9FA0F09F")?
    assert signed(raw.view_of()) == std.i16.MIN
    assert std.bytes.utf8_safe_prefix_len(raw.view_of(), 99u64) == 5
    assert std.bytes.utf8_safe_prefix_len(raw.view_of(), 4u64) == 2
    assert std.bytes.utf8_safe_prefix_len(b"\xed\xa0", 2u64) == 2
}
"#;
    let dir = source_tree(
        "slice_layout",
        &[
            ("package.blood", "Package { name: \"packets\", caps: [] }\n"),
            ("packets.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_inline_callback_and_harness_preserve_mutable_state() {
    let source = r#"
namespace bench_driver
pub fn aggregate(data: [u8], step: ([u8], mut u64) -> ()) -> u64 {
    let n = 17u64
    step(data, mut n)
    step(data, mut n)
    n
}
pub fn run(mut b: std.perf.Bencher, src:[u8]) -> u64 {
    let n=0u64
    while b.step() {
        n += aggregate(src, { bytes,acc => acc = acc * 2 + bytes.len })
    }
    n
}
test "callbacks update the same accumulator" {
    assert aggregate(b"012", { bytes,acc => acc = acc * 2 + bytes.len }) == 77u64
}
"#;
    let dir = source_tree(
        "bench_driver",
        &[
            (
                "package.blood",
                "Package { name: \"bench_driver\", caps: [] }\n",
            ),
            ("fold.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
    let out = dir.with_extension("out");
    let generated = fs::read_to_string(out.join("src/fold.slime")).expect("converted driver");
    let client = r#"
struct Iterations { remaining: u64 }
impl _BloodBenchDriver for Iterations {
    fn step(mut self) -> bool {
        if self.remaining == 0u64 { return false }
        self.remaining -= 1u64
        true
    }
}
test "external harness controls the batch" {
    let mut steps = Iterations { remaining: 3u64 }
    assert run(mut steps, [1u8, 2u8, 3u8]) == 231u64
    assert steps.remaining == 0u64
    assert run(mut steps, [1u8]) == 0u64
}
"#;
    fs::write(dir.join("driver.slime"), format!("{generated}\n{client}"))
        .expect("standalone client");
    run(
        &dir,
        compiler().to_str().expect("compiler"),
        &["test", "driver.slime", "--no-record", "--backend", "jit"],
    );
}

#[test]
fn blood_indexed_assert_borrows_payload_and_snapshots_variant_inputs() {
    let source = r#"namespace packets
pub enum Packet { Empty, Bytes(Vec<u8>) }
@derive(Copy)
pub enum Reason { Missing, Short { needed: u64 } }
pub struct Tracker { pub limit:u64 }
pub fn Tracker.record(mut t:Tracker, old:u64, issue:Reason) {
    let assert .Short { needed } = issue
    t.limit = old + needed
}
pub fn Tracker.update(mut t:Tracker) {
    t.record(t.limit, Reason.Short { needed:t.limit + 3u64 })
}
test "project a borrowed byte stream" {
    let bytes = Vec.new<u8>()
    bytes.push(17u8)
    let rows = Vec.new<Packet>()
    rows.push(Packet.Bytes(move bytes))
    let assert .Bytes(data) = rows[0]
    assert data.view_of()[0] == 17u8
    assert rows.len() == 1u64
    let tracker = Tracker { limit:4u64 }
    tracker.update()
    assert tracker.limit == 11u64
}
"#;
    let dir = source_tree(
        "packets_borrow",
        &[
            ("package.blood", "Package { name: \"packets\", caps: [] }\n"),
            ("packets.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_mutable_integer_result_constrains_later_sign_conversion() {
    let source = r#"namespace offsets
priv fn read_signed(mut x:i64) { x = -32768i64 }
test "keep the signed bits" {
    let x = 0
    read_signed(mut x)
    assert x.to_u64() == 18446744073709518848u64
}
"#;
    let dir = source_tree(
        "offsets_sign",
        &[
            ("package.blood", "Package { name: \"offsets\", caps: [] }\n"),
            ("offsets.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_inline_callee_preserves_recursive_forwarding_and_failure() {
    let source = r#"namespace frames
pub enum Problem { Missing }
@inline(never)
priv fn boundary(n:u64, mut seen:u64) -> u64 fails { Problem } {
    step(n, mut seen)?
}
@inline(always)
priv fn step(n:u64, mut seen:u64) -> u64 fails { Problem } {
    if n == 0u64 { fail .Missing }
    if n == 1u64 { return seen }
    seen += 1u64
    boundary(n - 1u64, mut seen)?
}
test "repeated callbacks" {
    let count = 0u64
    assert boundary(270u64, mut count)? == 269u64
    assert count == 269u64
    assert (try boundary(0u64, mut count)) is .Err(.Missing)
}
"#;
    let dir = source_tree(
        "frames_inline",
        &[
            ("package.blood", "Package { name: \"frames\", caps: [] }\n"),
            ("frames.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_spilled_text_equality_does_not_depend_on_append_history() {
    let source = r#"namespace labels
@derive(Eq)
pub enum Label { Empty, Text(str) }
@budget(max_heap_allocs: 0)
priv fn inline_label() -> Label { .Text("xy") }
test "constructed in different chunks" {
    let a:Label = .Text(std.text.repeat("xy", 13u64))
    assert a == .Text("xyxyxyxyxyxyxyxyxyxyxyxyxy")
    assert a != .Text("xyxyxyxyxyxyxyxyxyxyxyxyxz")
    assert inline_label() == .Text("xy")
}
"#;
    let dir = source_tree(
        "labels_spill",
        &[
            ("package.blood", "Package { name: \"labels\", caps: [] }\n"),
            ("labels.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_generic_edge_bounds_and_borrowed_visitor() {
    let source = r#"
namespace graph_walk
pub struct Edge<N, E> { pub from: N, pub to: N, pub cost: E }
pub fn make<N: Copy,E: Copy>(a:N,b:N,w:E) -> Edge<N,E> {
    Edge<N,E> { from: a, to: b, cost: w }
}
pub fn same<N:Copy + Eq,E>(e: Edge<N,E>) -> bool {
    e.from == e.to
}
pub fn walk(e: Edge<u64,u32>, visit: |u64| -> () from { visit }) {
    visit(e.from)
    visit(e.to)
}
test "generic edge identity and visitor state" {
    let edge = make(3u64,19u64,5u32)
    assert !same(edge)
    assert same(make(71u64,71u64,2u8))
    let total=0u64
    walk(edge) { n => total += n }
    assert total == 22
}
"#;
    let dir = source_tree(
        "graph_edge",
        &[
            (
                "package.blood",
                "Package { name: \"graph_walk\", caps: [] }\n",
            ),
            ("walk.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_parametric_trait_dispatch_tracks_the_borrowed_owner() {
    let source = r#"namespace grades
pub struct Grade<T> { pub value:T }
pub trait Lookup<T> {
    fn read(owner:Self) -> view T from { owner }
}
impl<T> Lookup<T> for Grade<T> {
    fn read(owner:Grade<T>) -> view T { owner.value }
}
pub fn score<P:Lookup<u64>>(owner:P)->u64 {
    owner.read() + 7u64
}
test "borrowed grade" {
    let value=Grade<u64> { value:35u64 }
    assert score(value)==42u64
    assert value.read()==35u64
}
"#;
    let dir = source_tree(
        "grades",
        &[
            ("package.blood", "Package { name: \"grades\", caps: [] }\n"),
            ("grades.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_nested_record_and_optional_buffers_preserve_scope_and_lengths() {
    let source = r#"namespace entries
pub struct Cache { slots:Vec<Cache.Slot> }
@derive(Copy, Eq)
priv struct Cache.Slot { key:u64 }
priv fn Cache.Slot.empty() -> Cache.Slot { Cache.Slot { key:7u64 } }
pub fn Cache.size(table: Cache) -> u64 { table.slots.len() }
test "private nested record and optional buffers" {
    let slots = Vec.filled(5u64, Cache.Slot.empty())
    let pool = Cache { slots:move slots }
    assert pool.size() == 5u64
    assert pool.slots[4].key == 7u64
    let flags:Vec<Option<u64>> = Vec.filled(3u64, .None)
    assert flags[2] is .None
}
"#;
    let dir = source_tree(
        "nested_slots",
        &[
            ("package.blood", "Package { name: \"entries\", caps: [] }\n"),
            ("entries.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_generic_method_declarations_bind_the_instantiated_receiver() {
    let source = r#"namespace roster
pub struct Roster<N, E> { pub node:N, pub edge:E, pub count:u64 }
pub fn Roster.bump<N,E>(mut r:Roster<N,E>, step:u64) {
    r.count += step
}
pub fn Roster.size<N,E>(r:Roster<N,E>) -> u64 { r.count }
test "distinct receiver arguments" {
    let a=Roster<u64,bool> { node:3u64, edge:false, count:2u64 }
    let b=Roster<bool,u32> { node:true, edge:8u32, count:4u64 }
    a.bump(b.size())
    b.bump(a.size())
    assert a.size() == 6u64
    assert b.size() == 10u64
}
"#;
    let dir = source_tree(
        "roster_generics",
        &[
            ("package.blood", "Package { name: \"roster\", caps: [] }\n"),
            ("roster.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_record_positionals_local_namespace_and_frontier_math() {
    let source = r#"namespace frontier
@derive(Copy, Eq)
pub enum Fault { Missing, Mark { slot:u64 } }
pub struct Pair { pub left:Vec<u64>, pub right:Vec<u64> }
priv fn mark(n:u64) -> Fault { .Mark(n) }
pub fn Pair.pop_left(move p:Pair) -> u64 {
    std.mem.swap(mut p.left, mut p.right)
    p.left[0]
}
test "frontier markers" {
    let f = frontier.mark(7u64)
    let assert .Mark(index) = f
    assert index == 7u64
    assert f == Fault.Mark { slot:7u64 }
    assert std.u64.trailing_zeros(0u64) == 64u64
    assert std.u64.trailing_zeros(0x8000000000000000u64) == 63u64
    assert std.u64.isqrt(18446744073709551615u64) == 4294967295u64
    assert std.u64.isqrt(0u64) == 0u64
    assert std.u64.isqrt(80u64) == 8u64
    assert std.f64.MIN == -std.f64.MAX
    assert std.f64.MIN_POSITIVE > 0.0
    let p = Pair { left:Vec.filled(1u64, 1u64), right:Vec.filled(1u64, 3u64) }
    assert p.pop_left() == 3u64
}
"#;
    let dir = source_tree(
        "frontier_positionals",
        &[
            (
                "package.blood",
                "Package { name: \"frontier\", caps: [] }\n",
            ),
            ("frontier.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_option_read() {
    let source = r#"namespace option_read
pub struct Boxed<T> { pub values:Vec<T> }
pub fn Boxed.lookup<T>(r:Boxed<T>, i:u64) -> Option<view T> {
    r.values.get_view(i)
}
pub fn Boxed.bump(mut r:Boxed<u64>) {
    let row:[u64] = r.values.slice_mut(1u64, 2u64)
    row[0] += 4u64
}
test "read after write" {
    let b=Boxed<u64> { values:Vec.filled(2u64, 33u64) }
    b.bump()
    assert b.lookup(0u64) is .Some(33)
    assert b.lookup(1u64) is .Some(37)
    assert b.lookup(2u64) is .None
}
"#;
    let dir = source_tree(
        "option_read",
        &[
            (
                "package.blood",
                "Package { name: \"option_read\", caps: [] }\n",
            ),
            ("option_read.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_search_remove() {
    let source = r#"namespace search_remove
pub fn search(mut values:Vec<u64>, v:u64) -> u64 fails { NotFound } {
    let k = values.view_of().find_index({ item => item == v }) ?? values.len()
    values.swap_remove(k)?
}
pub fn bounded(base:i64, term:i64) -> i64 {
    base.checked_add(term) catch { std.Overflow => { 0i64 } }
}
test "missing search and checked sums" {
    let values = Vec.filled(3u64, 9u64)
    values[2] = 8u64
    assert values.any({ v => v == 8u64 })
    assert search(mut values, 9u64)? == 9u64
    assert values[0] == 8u64
    assert (try { search(mut values, 7u64)? } catch { _ => 20u64 }) == 20u64
    assert bounded(std.i64.MAX, 1i64) == 0i64
    assert bounded(8i64, 2i64) == 10i64
}
"#;
    let dir = source_tree(
        "search_remove",
        &[
            (
                "package.blood",
                "Package { name: \"search_remove\", caps: [] }\n",
            ),
            ("search_remove.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_nested_inputs() {
    let source = r#"namespace nested_inputs
@derive(Copy, Eq)
pub enum Fault { Value { slot:u64 } }
@derive(Copy, Eq)
pub enum More { Value { bits:u32 } }
pub struct Wrapper<T> { pub raw:T }
pub fn Wrapper.fold<T>(w:Wrapper<T>, f:|view T| -> u64) -> u64 { f(w.raw) }
pub fn read(r:Result<u64,Fault>) -> u64 {
    if r is .Err(.Value(j)) { return 1u64 << j }
    0u64
}
test "instantiate closure views and nested payload" {
    let w=Wrapper<u64> { raw:15u64 }
    assert w.fold({ n => n * 2 }) == 30u64
    assert read(.Err(Fault.Value { slot:5u64 })) == 32u64
}
"#;
    let dir = source_tree(
        "nested_inputs",
        &[
            (
                "package.blood",
                "Package { name: \"nested_inputs\", caps: [] }\n",
            ),
            ("nested_inputs.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_writeback() {
    let source = r#"namespace writeback
priv struct Sink { entries:[u32] }
priv trait Write { fn write(mut s:Self, value:u32) }
impl Write for Sink {
    fn write(mut s:Sink, value:u32) { s.entries[0] = value }
}
priv fn apply<S:Write>(mut target:S) { target.write(45u32) }
priv struct Window { entries:[u32], index:u64 }
priv fn Window.new(mut entries:[u32], start:u64) -> Window {
    entries[start] = 4u32
    Window { entries, index:start }
}
priv fn Window.step(mut item:Window, inc:u32) {
    item.entries[item.index] += inc
    item.index += 1u64
}
test "subrange stays live through a generic sink and a cursor" {
    let xs=Vec.filled(5u64, 0u32)
    {
        let s=Sink { entries:xs.slice_mut(2u64, 4u64) }
        apply(mut s)
    }
    assert xs[2] == 45u32
    {
        let data=xs.slice_mut(1u64, 4u64)
        let w=Window.new(mut data, 0u64)
        w.step(5u32)
        w.step(20u32)
    }
    assert xs[0] == 0u32
    assert xs[1] == 9u32
    assert xs[2] == 65u32
    assert xs[3] == 0u32
}
"#;
    let dir = source_tree(
        "writeback",
        &[
            (
                "package.blood",
                "Package { name: \"writeback\", caps: [] }\n",
            ),
            ("writeback.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 4, 1);
}

#[test]
fn blood_unit_nodes() {
    let source = r#"namespace unit_nodes
pub struct Pool<T> { pub data:Vec<T> }
pub fn Pool.read<T>(p:Pool<T>, i:u64) -> Option<view T> {
    p.data.get_view(i)
}
pub fn Pool.add<T: std.Copy>(mut p:Pool<T>, value:T) { p.data.push(value) }
pub fn materialize(count:u64) -> Pool<()> {
    Pool<()> { data:Vec.filled(count, ()) }
}
test "unit payloads occupy slots, void returns remain void" {
    let p=materialize(3u64)
    p.add(())
    assert p.read(3u64) is .Some(())
    assert p.read(4u64) is .None
    assert p.data.len()==4u64
}
"#;
    let dir = source_tree(
        "unit_nodes",
        &[
            (
                "package.blood",
                "Package { name: \"unit_nodes\", caps: [] }\n",
            ),
            ("unit_nodes.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_identity_inputs() {
    let source = r#"namespace identity_inputs
pub trait Lookup<T> { fn read(owner:Self) -> view T from { owner } }
pub struct Row { pub value:u64 }
impl Lookup<u64> for Row { fn read(owner:Row) -> view u64 { owner.value } }
pub fn apply<T,G:Lookup<T>>(r:G, f:|view T| -> u64) -> u64 { f(r.read()) }
pub fn score<G:Lookup<u64>>(r:G) -> u64 { apply(r, { x => x }) }
test "read from constrained identity" {
    let r=Row { value:45u64 }
    assert score(r) == 45u64
}
"#;
    let dir = source_tree(
        "identity_inputs",
        &[
            (
                "package.blood",
                "Package { name: \"identity_inputs\", caps: [] }\n",
            ),
            ("identity_inputs.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_conditional_vec() {
    let source = r#"namespace conditional_vec
pub fn route(keep:bool) -> Vec<u64> {
    let items:Vec<u64> = if keep { [7u64] } else { [] }
    items
}
@budget(max_heap_allocs: 0)
pub fn empty_route() -> u64 { route(false).len() }
test "unselected branch does not allocate" {
    assert route(true)[0] == 7u64
    assert empty_route() == 0u64
}
"#;
    let dir = source_tree(
        "conditional_vec",
        &[
            ("package.blood", "Package { name: \"conditional_vec\", caps: [] }\n"),
            ("conditional_vec.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_fallible_visitors() {
    let source = r#"namespace fallible_visitors
pub struct Stop { pub at:u32 }
pub fn visit(row:[u32], f:|u32| -> () fails E) fails E {
    for n in row { f(n)? }
}
pub fn stop(n:u32) fails { Stop } {
    if n == 5u32 { fail Stop { at:n } }
}
test "callback failure propagates after one successful element" {
    let seen:Vec<u32> = Vec.new<u32>()
    visit([2u32,5u32,9u32], |n| { seen.push(n) })
    assert seen.len() == 3u64
    let got = try visit([2u32,5u32,9u32], |n| { stop(n)? })
    assert got is .Err(_)
}
"#;
    let dir = source_tree(
        "fallible_visitors",
        &[
            (
                "package.blood",
                "Package { name: \"fallible_visitors\", caps: [] }\n",
            ),
            ("fallible_visitors.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_bit_vectors() {
    let source = r#"namespace bit_vectors
pub fn edge_count(input:[u8]) -> u32 {
    let cells = std.simd.u8x16.load(input, 0u64)
    let prev = std.simd.u8x16.alignr(std.simd.u8x16.splat(0u8), cells, 15u32)
    let leading = cells & ~((cells << std.simd.u8x16.splat(1u8)) | (prev >> std.simd.u8x16.splat(7u8)))
    let acc = std.simd.u8x16.udot(std.simd.u32x4.splat(0u32), std.simd.u8x16.popcount(leading), std.simd.u8x16.splat(1u8))
    std.simd.u32x4.reduce_add(acc)
}
test "run starts and high mask" {
    let bytes:[u8; 64]=[0u8; 64]
    bytes[0] = 128u8
    bytes[1] = 7u8
    bytes[15] = 9u8
    bytes[63] = 128u8
    assert edge_count(bytes) == 3u32
    let x=std.simd.u8x64.load(bytes,0u64)
    let z=std.simd.u8x64.splat(0u8)
    assert (x != z).bitmask() == 9223372036854808579u64
    let d = std.simd.u8x32.usdot(std.simd.i32x8.splat(0i32),std.simd.u8x32.splat(127u8),std.simd.i8x32.splat(-2i8))
    assert std.simd.i32x8.reduce_add(d) == -8128i32
    let words = std.simd.u16x16.load(bytes, 0u64)
    assert std.simd.u16x16.reduce_add(words) == 4224u16
}
"#;
    let dir = source_tree(
        "bit_vectors",
        &[
            (
                "package.blood",
                "Package { name: \"bit_vectors\", caps: [] }\n",
            ),
            ("bit_vectors.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_canonical_words() {
    let source = r#"namespace canonical_words
pub fn make(raw:u64) -> std.BitSet {
    let bits=std.BitSet.new()
    assert bits.set(raw)
    assert bits.set(raw)
    bits
}
test "trimming, upper limits and unequal word counts" {
    let a=make(129u64)
    let b=make(3u64)
    assert !a.set(std.BitSet.MAX_BITS)
    assert a.word_len()==3u64
    assert a.len()==1u64
    assert a.words()[2]==2u64
    let both=std.BitSet.union(a,b)
    assert both.get(129u64) && both.get(3u64)
    assert std.BitSet.is_subset(a,both)
    assert std.BitSet.is_disjoint(a,b)
    assert std.BitSet.difference(both,a) == b
    assert std.BitSet.intersection(a,b).is_empty()
    assert std.BitSet.symmetric_difference(both,b) == a
    let vals=Vec.filled(6u64,0u64)
    vals[2]=2u64
    let assert .Some(trimmed)=std.BitSet.from_words(move vals)
    assert trimmed == a
}
"#;
    let dir = source_tree(
        "canonical_words",
        &[
            (
                "package.blood",
                "Package { name: \"canonical_words\", caps: [] }\n",
            ),
            ("canonical_words.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_overlap_words() {
    let source = r#"namespace overlap_words
pub enum Item { No, Full { row:Vec<u16> } }
impl std.Default for Item { fn default() -> Item { .No } }
pub fn remove(mut items:Vec<Item>, index:u64) -> Item {
    let old:Item = std.mem.take(mut items[index])
    old
}
pub fn shorter(a:[u16], b:[u16]) -> ([u16],[u16]) {
    if a.len < b.len { (a,b) } else { (b,a) }
}
test "overlapping copies and owned defaults" {
    let a = Vec.filled(4u64,0u16)
    a[0]=3u16
    a[1]=7u16
    a.copy_within(1u64,0u64,3u64)
    let buf:[u16;2]=[0u16;2]
    assert std.slice.copy_from(mut buf, a.view_of()) == 2u64
    let (short,long) = shorter(a.view_of(),buf)
    assert std.slice.eq(short,long[0..2])
    let items:Vec<Item> = Vec.new<Item>()
    items.push(Item.Full { row: move a })
    let payload = remove(mut items,0u64)
    assert items[0] is .No
    assert payload is .Full { row } && row[2]==7u16
}
"#;
    let dir = source_tree(
        "overlap_words",
        &[
            (
                "package.blood",
                "Package { name: \"overlap_words\", caps: [] }\n",
            ),
            ("overlap_words.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_window_sort() {
    let source = r#"namespace window_sort
@derive(std.Eq)
pub struct Rec { count:u64 }
pub fn first(mut xs:[u32]) -> u32 {
    std.slice.sort_u32(mut xs)
    xs[0]
}
test "typed sorting within windows and writes preserving neighbors" {
    let words:Vec<u32> = Vec.filled<u32>(4u64,7u32)
    words[2] = 3u32
    assert first(mut words[1..3]) == 3u32
    assert words[0] == 7u32
    words.sort()
    assert words[0] == 3u32
    let out:Vec<u8> = Vec.filled<u8>(10u64,11u8)
    out.put_u64_le(1,0xA000_0000_0000_000Bu64.rotate_left(8u64))
    assert out[0] == 11u8 && out[1] == 160u8 && out[2] == 11u8 && out[9] == 11u8
    let a = Rec {count:3u64}
    let b = Rec {count:3u64}
    assert a == b
}
"#;
    let dir = source_tree(
        "window_sort",
        &[
            (
                "package.blood",
                "Package { name: \"window_sort\", caps: [] }\n",
            ),
            ("window_sort.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_owned_arms() {
    let source = r#"namespace owned_arms
pub enum Slot { Empty, Filled { values:Vec<u32> } }
pub enum ReadError { Missing { key:u32 }, Closed }
pub fn extend(move data:Slot, enabled:bool) -> Slot {
    match move data {
        .Filled { values } => match enabled {
            true => { values.push(7u32); Slot.Filled { values:values } },
            false => Slot.Filled { values:values },
        },
        .Empty => .Empty,
    }
}
pub fn fetch(key:u32) -> u32 fails { ReadError } {
    if key == 0u32 { fail ReadError.Missing {key:key} }
    key
}
test "consume a payload once and catch bare block errors" {
    let a:Vec<u32> = Vec.filled<u32>(1u64,4u32)
    let result = extend(Slot.Filled {values:a},true)
    assert match result { .Filled { values } => values[1] == 7u32, _ => false }
    let hit = { let _ = fetch(0u32)?; false } catch {
        ReadError.Missing { key } => key == 0u32,
        other => fail other,
    }
    assert hit
}
"#;
    let dir = source_tree(
        "owned_arms",
        &[
            (
                "package.blood",
                "Package { name: \"owned_arms\", caps: [] }\n",
            ),
            ("owned_arms.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_mask_any() {
    let source = r#"namespace mask_any
pub enum Mode { Use, Invert }
pub fn detected(raw:[u8], mode:Mode) -> bool {
    let a = std.simd.u8x64.load(raw,0u64)
    let zero = std.simd.u8x64.splat(0u8)
    let hit = match mode {
        .Use => a & a,
        .Invert => a & ~a,
    }
    (hit != zero).any()
}
test "match arms preserve high vector mask" {
    let bytes:[u8;64] = [0u8;64]
    assert !detected(bytes,.Use)
    bytes[63] = 1u8
    assert detected(bytes,.Use)
    assert !detected(bytes,.Invert)
}
"#;
    let dir = source_tree(
        "mask_any",
        &[
            (
                "package.blood",
                "Package { name: \"mask_any\", caps: [] }\n",
            ),
            ("mask_any.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_branch_bounds() {
    let source = r#"namespace branch_bounds
pub fn choose(bytes: [u8], count: u64, take_left:bool) -> u64 {
    let a = bytes[0..if take_left { count } else { 0 }]
    let b = bytes[0..if take_left { 0 } else { count }]
    a.len() * 4 + b.len()
}
test "opposite branch bounds retain width" {
    let x:[u8; 3] = [7u8; 3]
    assert choose(x, 2u64, true) == 8u64
    assert choose(x, 3u64, false) == 3u64
}
"#;
    let dir = source_tree(
        "branch_bounds",
        &[
            (
                "package.blood",
                "Package { name: \"branch_bounds\", caps: [] }\n",
            ),
            ("branch_bounds.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_counter_mix() {
    let source = r#"namespace counter_mix
@budget(max_heap_allocs: 0, max_buffer_copies: 0, max_steps: 100000)
pub fn total(items: [u32]) -> u64 {
    let sum = 0u64
    for n in items { sum += n.to_u64() }
    sum
}
pub fn check_total(items: [u32]) needs { std.r#test.Asserts } {
    if total(items) != 19u64 { std.r#test.fail_msg("wrong sum") }
}
test "pure loop checks all three bounds" {
    let xs: [u32; 3] = [1u32,5u32,13u32]
    let before = std.perf.buffer_copies()
    check_total(xs)
    assert std.perf.buffer_copies() == before
}
"#;
    let dir = source_tree(
        "counter_mix",
        &[
            (
                "package.blood",
                "Package { name: \"counter_mix\", caps: [] }\n",
            ),
            ("counter_mix.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_copy_cost() {
    let source = r#"namespace copy_cost
@budget(max_buffer_copies: 1)
pub fn changed(input:Vec<u32>) -> u32 {
    let other = input.clone()
    other[0] = 17u32
    other[0] + input[0]
}
test "one nonempty independent clone" {
    let words:Vec<u32> = Vec.filled<u32>(2u64, 9u32)
    let before = std.perf.buffer_copies()
    assert changed(words) == 26u32
    assert std.perf.buffer_copies() - before == 1u64
}
"#;
    let dir = source_tree(
        "copy_cost",
        &[
            (
                "package.blood",
                "Package { name: \"copy_cost\", caps: [] }\n",
            ),
            ("copy_cost.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_counter_overruns_fail_on_return() {
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    for counter in ["max_buffer_copies", "max_steps"] {
        let source = format!(
            r#"namespace zero
@budget({counter}: 0)
pub fn changed(input:Vec<u32>) -> u32 {{
    let other = input.clone()
    other[0] = 11u32
    return other[0] - input[0]
}}
test "reject the overrun" {{
    let words:Vec<u32> = Vec.filled<u32>(4u64, 2u32)
    assert changed(words) == 9u32
}}
"#
        );
        let dir = source_tree(
            counter,
            &[
                ("package.blood", "Package { name: \"zero\", caps: [] }\n"),
                ("zero.blood", &source),
            ],
        );
        let report = port_package(SourceLang::Blood, &dir, &dir.with_extension("out"), &opts)
            .expect("convert");
        let run = report.slime_check.expect("checked test");
        assert!(run.check_ok, "{run:?}");
        assert_eq!(run.tests_failed, 1, "{counter} {run:?}");
    }
}

#[test]
fn blood_range_derived() {
    let source = r#"namespace range_derived
pub fn counted(mut calls:u64) -> u64 {
    calls += 1
    5u64
}
test "computed ranges evaluate bounds once" {
    let calls = 0u64
    let a = [if i == 2 { (7 + i).to_u32() } else { (i + 1).to_u32() } for i in 1..counted(mut calls)]
    assert calls == 1u64
    assert a.len() == 4u64
    assert a[0] == 2u32 && a[1] == 9u32 && a[3] == 5u32
}
"#;
    let dir = source_tree(
        "range_derived",
        &[
            (
                "package.blood",
                "Package { name: \"range_derived\", caps: [] }\n",
            ),
            ("range_derived.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_arm_commas() {
    let source = r#"namespace arm_commas
pub enum Issue { Bad(u64), Wrong(u64), Fine }
pub fn check_issue(it:Option<Issue>) needs { std.r#test.Asserts } {
    match it { .Some(.Bad(x)) | .Some(.Wrong(x)) => assert x < 3u64, .Some(.Fine) | .None => {} }
}
test "an arm separator stays separate from an assertion message" {
    check_issue(.Some(Issue.Wrong(2u64)))
    check_issue(.Some(Issue.Fine))
    check_issue(.None)
}
"#;
    let dir = source_tree(
        "arm_commas",
        &[
            (
                "package.blood",
                "Package { name: \"arm_commas\", caps: [] }\n",
            ),
            ("arm_commas.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_generated_draws() {
    let source = r#"namespace generated_draws
@trials(13)
@seed(42)
prop "explicit seed and isolated draws" (seed: u64) {
    let first = std.Gen.below(10007)
    let second = std.Gen.below(11)
    if seed == 0 {
        assert first == 0 && second == 0
        return
    }
    match seed {
        2949826092126892291u64 => assert first == 5427 && second == 1,
        127u64 => assert first == 5147 && second == 3,
        10446164177184317730u64 => assert first == 3138 && second == 7,
        18114124049019561668u64 => assert first == 1033 && second == 9,
        3272027361880317973u64 => assert first == 8932 && second == 5,
        5336698626316487531u64 => assert first == 4246 && second == 3,
        12236848000085267009u64 => assert first == 9923 && second == 4,
        2147483647u64 => assert first == 6073 && second == 7,
        10658717428816962167u64 => assert first == 1703 && second == 1,
        1u64 => assert first == 1706 && second == 0,
        4024040214347306988u64 => assert first == 8531 && second == 7,
        57561873003207442u64 => assert first == 7298 && second == 2,
        _ => assert false
    }
}
"#;
    let dir = source_tree(
        "generated_draws",
        &[
            (
                "package.blood",
                "Package { name: \"generated_draws\", caps: [] }\n",
            ),
            ("generated_draws.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_last_property_trial_must_execute() {
    let dir = source_tree(
        "last_draw",
        &[
            (
                "package.blood",
                "Package { name: \"last_draw\", caps: [] }\n",
            ),
            (
                "last_draw.blood",
                r#"namespace last_draw
@trials(13)
@seed(42)
prop "last draw" (n: u64) {
    assert n != 57561873003207442u64
}
"#,
            ),
        ],
    );
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    let report =
        port_package(SourceLang::Blood, &dir, &dir.with_extension("out"), &opts).expect("convert");
    let run = report.slime_check.expect("checked test");
    assert!(run.check_ok, "{run:?}");
    assert_eq!(run.tests_failed, 1, "{run:?}");
}

#[test]
fn blood_record_draws() {
    let source = r#"namespace record_draws
pub fn draw(mut t: std.Tape) -> u64 {
    let n = t.uint_span(10, 300)
    if t.bool() { n } else { n + t.pick(111) }
}
test "recorded choices are offsets with advancing cursor" {
    let t = std.tape.fresh(42u64)
    let rng: std.rand.Rng = std.rand.seeded(42u64)
    let first = rng.below(291)
    let odd = rng.below(2)
    let expected = 10 + first + if odd != 0 { 0 } else { rng.below(111) }
    assert draw(mut t) == expected
    assert t.at == t.draws.len()
    assert t.draws[0] == first && t.draws[1] == odd
    assert t.uint_span(0u64, std.u64.MAX) == rng.next()
}
"#;
    let dir = source_tree(
        "record_draws",
        &[
            (
                "package.blood",
                "Package { name: \"record_draws\", caps: [] }\n",
            ),
            ("record_draws.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_vector_edits() {
    let source = r#"namespace vector_edits
test "ordered edits preserve the source and reject invalid slots" {
    let base:Vec<u64> = [1, 2, 3]
    let rows:Vec<u64> = [5]
    rows.append_copy(base)
    assert rows.view_of()[1..].eq(base.view_of())
    assert rows.remove_copy(1)? == 1
    rows.insert_copy(2, 9)?
    assert rows[0] == 5 && rows[1] == 2 && rows[2] == 9 && rows[3] == 3
    assert base.len() == 3 && base[0] == 1
    assert !(rows.view_of().eq(base.view_of()))
    match try rows.remove_copy(4) { .Ok(_) => assert false, .Err => assert true }
    assert rows.len() == 4
}
"#;
    let dir = source_tree(
        "vector_edits",
        &[
            (
                "package.blood",
                "Package { name: \"vector_edits\", caps: [] }\n",
            ),
            ("vector_edits.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_byte_edits() {
    let source = r#"namespace byte_edits
test "decimal boundaries and ranged byte queries" {
    let bytes = std.bytes.Bytes.new()
    bytes.push_u64(0)
    bytes.push_u64(std.u64.MAX)
    let data = bytes.view_of()
    assert data.eq("018446744073709551615")
    assert !data.eq("018446744073709551616")
    assert std.bytes.count_byte(data, '0') == 3
    assert std.bytes.find(data, 1, data.len(), "44") == 3
    assert std.bytes.find(data, 1, 3, "44") == 3
    assert std.bytes.find(data, 2, 7, "") == 2
    assert std.bytes.rfind_byte(data, '0') == .Some(13)
    assert std.bytes.find_any2(data,'4','8') == .Some(2)
    assert std.bytes.find_any2(data,'a','b') == .None
}
"#;
    let dir = source_tree(
        "byte_edits",
        &[
            (
                "package.blood",
                "Package { name: \"byte_edits\", caps: [] }\n",
            ),
            ("byte_edits.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_mask_operations() {
    let source = r#"namespace mask_operations
test "lane boundaries and exact scalar arithmetic" {
    let bytes:[u8] = "AZ@[]az}{!00000Y012345678901234Z"
    let v = std.simd.u8x32.load(bytes,0)
    let lower = std.simd.u8x32.to_ascii_lower(v)
    let mixed = std.simd.u8x32.in_range(v,65u8,90u8)
    let expected = std.simd.u8x32.load("az@[]az}{!00000y012345678901234z",0)
    assert !(lower != expected).any()
    assert mixed.bitmask() == 0x8000_8003u32
    assert mixed.bitmask().popcount() == 4u32
    assert std.u8.isqrt(255u8) == 15u8
    assert std.u16.isqrt(65534u16) == 255u16
    assert std.u32.isqrt(65535u32*65535u32 - 1u32) == 65534u32
    assert std.u64.saturating_mul(std.u64.MAX,2) == std.u64.MAX
    assert std.u64.saturating_mul(0,std.u64.MAX) == 0
    assert std.u64.saturating_add(std.u64.MAX,1) == std.u64.MAX
    assert std.rand.splitmix_word(42u64,1u64) == 2949826092126892291u64
}
"#;
    let dir = source_tree(
        "mask_operations",
        &[
            (
                "package.blood",
                "Package { name: \"mask_operations\", caps: [] }\n",
            ),
            ("mask_operations.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_verify_campaign() {
    // Captured from the pinned dependency's VM, including all 14 shrinking
    // evaluations and one final strict tracing replay, in execution order.
    let source = r#"namespace campaign
priv fn check_points(move name: str, limit: u64, mut calls: u64, mut trace: u64) -> verify.Proof<()> {
    verify.check(name: name, seed: 17u64, trials: 21u64, shrink_replays: 14u64) { mut t =>
        calls += 1
        let n = t.uint_span(3,53)
        let step = t.pick(11)
        t.show("n", n)
        t.show("step", step)
        trace = trace.wrapping_mul(31u64).wrapping_add(n + 100u64 * step)
        n + step <= limit
    }
}
test "sample shrink replay and exact failure filter" {
    let calls = 0u64
    let trace = 0u64
    check_points("sound",63,mut calls,mut trace).assert_ok()
    assert calls == 21
    let bad = check_points("bad",19,mut calls,mut trace)
    verify.assert_all_break([
        verify.breaks("high",bad,op: .Some("property"), kind: .Some(.Custom("falsified"))),
    ])
    assert calls == 37
    assert trace == 9175259178303411586u64
}
"#;
    let dir = source_tree(
        "campaign",
        &[
            (
                "package.blood",
                r#"Package { name:"campaign", src:".", caps:[], deps:[Dep { name:"verify" }] }"#,
            ),
            ("campaign.blood", source),
        ],
    );
    check(SourceLang::Blood, &dir, 1, 1, 1);
    let opts = PortOptions {
        verify_with_slime: Some(compiler()),
        ..Default::default()
    };
    for (expected, wrong) in [("property", "wrong_op"), ("falsified", "wrong_kind")] {
        fs::write(dir.join("campaign.blood"), source.replace(expected, wrong)).expect("bad filter");
        let report = port_package(SourceLang::Blood, &dir, &dir.with_extension(wrong), &opts)
            .expect("negative case");
        let run = report.slime_check.expect("checked test");
        assert!(run.check_ok, "{run:?}");
        assert_eq!(run.tests_failed, 1, "{run:?}");
    }
}

#[test]
fn blood_derived_bounds() {
    let source = r#"namespace derived_bounds
test "an outer name survives range construction" {
    let _blood_sequence_end = 13u64
    let _blood_sequence_start = 19u64
    let derived = [i + _blood_sequence_start + _blood_sequence_end for i in 1..3]
    assert derived.len() == 2
    assert derived[0] == 33 && derived[1] == 34
}
"#;
    let dir = source_tree(
        "derived_bounds",
        &[
            (
                "package.blood",
                "Package { name: \"derived_bounds\", caps: [] }\n",
            ),
            ("derived_bounds.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_signed_spans() {
    let source = r#"namespace signed_spans
test "narrow signed capacity is the distance across zero" {
    let lo = -127i8
    let hi = 126i8
    let ns = [n for n in lo..hi]
    assert ns.len() == 253 && ns[0] == lo && ns[127] == 0 && ns[252] == 125i8
    let lower = -15i16
    let end = -9i16
    let neg = [n + 1i16 for n in lower..end]
    let none = [n for n in end..lower]
    assert neg.len() == 6 && neg[0] == -14i16 && neg[5] == -9i16
    assert none.len() == 0
}
"#;
    let dir = source_tree(
        "signed_spans",
        &[
            (
                "package.blood",
                "Package { name: \"signed_spans\", caps: [] }\n",
            ),
            ("signed_spans.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_owned_search() {
    let source = r#"namespace owned_search
pub struct Name { pub label: Option<str> }
pub fn recover(raw: std.bytes.Bytes) -> str { raw.to_str() ?? "broken" }
test "search keeps decoded strings owned across inline and spill" {
    let bytes = std.bytes.Bytes.new()
    bytes.push_str("aα β")
    let x: str = bytes.to_str() ?? ""
    assert x.contains("α ") && x.starts_with("a") && x.ends_with("β")
    assert x.contains("") && x.len == 6
    bytes.push_str("more than the inline storage can hold")
    let kept = recover(bytes)
    assert kept.contains("inline") && !kept.ends_with("β")
    bytes.push_byte(255u8)
    assert recover(bytes) == "broken"
    std.r#test.assert_eq_str("snapshot",x,"aα β")
}
"#;
    let dir = source_tree(
        "owned_search",
        &[
            (
                "package.blood",
                "Package { name: \"owned_search\", caps: [] }\n",
            ),
            ("owned_search.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_qualified_tags() {
    let source = r#"namespace qualified_tags
@derive(std.Eq, Copy, std.Show)
pub enum Status { Ready, Bad { at:u64 } }
pub fn status(bad:bool) -> Option<Status> {
    if bad { Option.Some(Status.Bad(31)) } else { Option.None }
}
pub fn label(bad:bool) -> Option<str> {
    let result:Option<str> = Option.None
    if status(bad) is .Some(e) { result = Option.Some(std.text.show(e)) }
    result
}
test "qualified tags own their assigned text" {
    let value = match label(true) { .Some(s) => s, .None => "" }
    assert value.contains("Bad")
    assert label(false) is .None
    assert std.text.show(Status.Ready).contains("Ready")
    assert std.text.show(Status.Bad(17)).contains("17")
    let shown = match status(false) { .Some(e) => std.text.show(e), .None => "Ok" }
    assert shown == "Ok"
}
"#;
    let dir = source_tree(
        "qualified_tags",
        &[
            (
                "package.blood",
                "Package { name: \"qualified_tags\", caps: [] }\n",
            ),
            ("qualified_tags.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_bytes_window() {
    let source = r#"namespace bytes_window
pub fn append(mut bytes:std.bytes.Bytes, mut count:u64) -> u64 {
    bytes.write_spare(6, |mut w: std.bytes.SpareWriter| -> () {
        w.push('a')
        w.push_bytes("bc")
        count = w.written_len() + w.total_len()
    })
}
test "the borrowed spare writer commits only its written prefix" {
    let bytes = std.bytes.Bytes.new()
    bytes.push_byte('X')
    let count = 0u64
    assert append(mut bytes,mut count) == 3
    assert count == 7
    assert bytes.view_of().eq("Xabc")
}
"#;
    let dir = source_tree(
        "bytes_window",
        &[
            (
                "package.blood",
                "Package { name: \"bytes_window\", caps: [] }\n",
            ),
            ("bytes_window.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_key_owners() {
    let source = r#"namespace key_owners
pub struct Labels { pub origin: Option<str> }
pub fn ordered(left: str, right: str) -> bool {
    std.text.cmp(left,right) is .Less
}
test "owned keys retain their original bytes and support borrowed lookups" {
    let source = "x-ab+z"
    let seen: Set<str> = Set.new()
    let _ = seen.insert(source[2..4].clone())
    let _ = seen.insert("β")
    let _ = seen.insert("ab")
    assert seen.len() == 2
    assert seen.contains_str("ab") && !seen.contains_str("AB")
    assert seen.contains_str("β")
    assert ordered("ab", "ab1") && ordered("a", "β")
    assert !ordered("β", "b") && !ordered("abc", "abc")
}
"#;
    let dir = source_tree(
        "key_owners",
        &[
            (
                "package.blood",
                "Package { name: \"key_owners\", caps: [] }\n",
            ),
            ("key_owners.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_shared_slot() {
    let source = r#"namespace shared_slot
struct Cache { data: Vec<u8> }

pub fn open() -> u64 {
    let data: Vec<u8> = []
    data.push(98u8)
    let item = Cache { data: move data }
    match std.hot.try_box_new_shared<Cache>(move item) {
        .Ok(key) => key,
        .Err(_) => 0u64,
    }
}

pub fn update(key: u64) -> bool {
    let .Some(item) = std.hot.try_box_take<Cache>(key) else { return false }
    defer { std.hot.box_put<Cache>(key, move item) }
    if std.hot.try_box_drop<Cache>(key) { return false }
    item.data.push(44u8)
    item.data.len() == 2u64
}

test "shared cache survives deferred release" {
    let key = open()
    assert key != 0u64
    assert update(key)
    assert std.hot.try_box_drop<Cache>(key)
    assert !std.hot.try_box_drop<Cache>(key)
}
"#;
    let dir = source_tree(
        "shared_slot",
        &[
            (
                "package.blood",
                "Package { name: \"shared_slot\", caps: [] }\n",
            ),
            ("shared_slot.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_return_slot() {
    let source = r#"namespace return_slot
@derive(Copy)
pub struct Stop { pub at: u64 }
pub struct Cache { pub data: Vec<u8> }

@budget(max_buffer_copies: 0, max_steps: 100000)
pub fn change(key: u64, n: u8) fails { Stop } {
    let .Some(item) = std.hot.try_box_take<Cache>(key) else { fail Stop { at: 0u64 } }
    defer { std.hot.box_put<Cache>(key, move item) }
    item.data.push(n)
    if n == 15u8 { return }
    fail Stop { at: item.data.len() }
}
test "restore final owned state on early return and error" {
    let data:Vec<u8> = []
    let item = Cache { data: move data }
    let .Ok(key) = std.hot.try_box_new_shared<Cache>(move item) else { assert false; return }
    let before = std.perf.buffer_copies()
    change(key, 15u8)?
    let stopped: bool = try { change(key, 16u8)?; false } catch { Stop { at } => at == 2u64 }
    assert stopped
    let .Some(saved) = std.hot.try_box_into_inner<Cache>(key) else { assert false; return }
    assert saved.data.len() == 2u64
    assert saved.data[0] == 15u8
    assert saved.data[1] == 16u8
    assert std.perf.buffer_copies() == before
}
"#;
    let dir = source_tree(
        "return_slot",
        &[
            (
                "package.blood",
                "Package { name: \"return_slot\", caps: [] }\n",
            ),
            ("return_slot.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_carrier_views() {
    let source = r#"namespace carrier_views
@derive(Copy)
pub struct RangeMark { pub lo:u64, pub hi:u64 }
pub fn RangeMark.read(r:RangeMark, data:[u8]) -> [u8] { data[r.lo..r.hi] }
pub fn choose(a:str, b:str, before:bool) -> view str { if before { a } else { b } }
pub fn floor(n:u32) -> u32 { n.isqrt() }
test "borrow either input and preserve integer boundaries" {
    let bytes:[u8;3] = [4u8,9u8,8u8]
    let r = RangeMark { lo:1u64, hi:3u64 }
    assert r.read(bytes)[0] == 9u8
    assert choose("good","bad",true) == "good"
    assert choose("bad","good",false) == "good"
    assert floor(81u32) == 9u32
    assert (std.u64.MAX).isqrt() == 4_294_967_295
}
"#;
    let dir = source_tree(
        "carrier_views",
        &[
            (
                "package.blood",
                "Package { name: \"carrier_views\", caps: [] }\n",
            ),
            ("carrier_views.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_move_fields() {
    let source = r#"namespace move_fields
pub struct Summary { pub left:Vec<u8>, pub right:Vec<u8>, pub total:u64 }
pub fn sum(a:[u8], b:[u8]) -> u64 { a[0].to_u64() + b[0].to_u64() }
pub fn wrap(x:u8) -> Summary {
    let left:Vec<u8> = []
    let right:Vec<u8> = []
    left.push(x)
    right.push(45u8)
    Summary { left, right, total: sum(left,right) }
}
test "read inputs before transferring into the result" {
    let copies = std.perf.buffer_copies()
    let r = wrap(12u8)
    assert r.total == 57u64
    assert r.left[0] == 12u8
    assert r.right[0] == 45u8
    assert std.perf.buffer_copies() == copies
}
"#;
    let dir = source_tree(
        "move_fields",
        &[
            (
                "package.blood",
                "Package { name: \"move_fields\", caps: [] }\n",
            ),
            ("move_fields.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_terminal_cells() {
    let source = r#"namespace terminal_cells
pub fn edge(bytes:[u8], offset:u64) -> u64 { std.text.next_grapheme_bytes(bytes,offset) }
pub fn cells(s:str) -> u64 { std.text.grapheme_width(s) }
test "preserve clusters and advance past single malformed bytes" {
    let bad:[u8;5] = [99u8,0xc3u8,0xccu8,0x81u8,0x85u8]
    assert edge(bad,0u64) == 1u64
    assert edge(bad,1u64) == 2u64
    assert edge(bad,2u64) == 4u64
    assert edge(bad,99u64) == 5u64
    assert edge("áb",0u64) == 3u64
    assert edge("🇺🇸A",0u64) == 8u64
    assert edge("👨‍👩‍👦",0u64) == 18u64
    assert edge("\r\nx",0u64) == 2u64
    assert cells("👨‍👩‍👦") == 2u64
    assert cells("á") == 1u64
    assert cells("กำ") == 1u64
    assert cells("́") == 0u64
    assert cells("界") == 2u64
}
"#;
    let dir = source_tree(
        "terminal_cells",
        &[
            (
                "package.blood",
                "Package { name: \"terminal_cells\", caps: [] }\n",
            ),
            ("terminal_cells.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_sink_dispatch() {
    let source = r#"namespace sink_dispatch
priv trait Collect { fn add_item(mut out:Self, item:u32) }
priv struct Bag { sum:u32 }
impl Collect for Bag {
    fn add_item(mut out:Bag, item:u32) { out.sum += item }
}
priv fn dispatch<C:Collect>(mut out:C, item:u32) {
    Collect.add_item(mut out, item)
}
priv fn copies<N:Copy>(n:u64, move value:N) -> Vec<N> {
    Vec.filled(n, move value)
}
test "explicit trait name keeps a mutable receiver and fills accept different widths" {
    let out=Bag {sum:7u32}
    let narrow=copies(2u64, 5u32)
    let wide=copies(3u64, 12345678901u64)
    dispatch(mut out, narrow[1])
    assert out.sum==12u32
    assert wide[2]==12345678901u64
}
"#;
    let dir = source_tree(
        "sink_dispatch",
        &[
            (
                "package.blood",
                "Package { name: \"sink_dispatch\", caps: [] }\n",
            ),
            ("sink_dispatch.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_truncate_tail() {
    let source = r#"namespace truncate_tail
@overflow(wrap)
pub fn discard(mut values:Vec<u64>, n:u64) {
    values.truncate(values.len()-n)
}
test "truncate observes the original size before opening the mutable loan" {
    let data=Vec.filled(4u64, 7u64)
    discard(mut data,1u64)
    assert data.len()==3u64
    discard(mut data,3u64)
    assert data.len()==0u64
}
"#;
    let dir = source_tree(
        "truncate_tail",
        &[
            (
                "package.blood",
                "Package { name: \"truncate_tail\", caps: [] }\n",
            ),
            ("truncate_tail.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_truncate_branches() {
    let source = r#"namespace truncate_branches
priv struct Storage { items:Vec<u64> }
priv fn cap(mut data:Storage, length:u64) {
    data.items.truncate(if data.items.len()>length {length} else {data.items.len()})
}
test "conditional counts read the receiver before mutation" {
    let store=Storage { items: Vec.filled(4u64, 8u64) }
    cap(mut store,7u64)
    assert store.items.len()==4u64
    cap(mut store,2u64)
    assert store.items.len()==2u64
}
"#;
    let dir = source_tree(
        "truncate_branches",
        &[
            ("package.blood", "Package { name: \"truncate_branches\", caps: [] }\n"),
            ("truncate_branches.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_reader_views() {
    let source = r#"namespace reader_views
@derive(Copy)
pub struct Tape { bytes:[u8], offset:u64 }
pub fn Tape.window(cursor:Tape) -> [u8] { cursor.bytes[cursor.offset..cursor.bytes.len()] }
test "copied view methods keep receiver lifetime" {
    let t=Tape { bytes:"xyz", offset:1u64 }
    assert t.window().len()==2u64
    assert t.window()[0u64]==121u8
}
"#;
    let dir = source_tree(
        "reader_views",
        &[
            ("package.blood", "Package { name: \"reader_views\", caps: [] }\n"),
            ("reader_views.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_repeated_search() {
    let source = r#"namespace repeated_search
@budget(max_steps: 1_000_000, max_heap_allocs: 0)
pub fn locate(data:[u8], base:u64, end:u64, what:[u8]) -> u64 {
    std.bytes.find(data,base,end,what)
}
test "long repeated prefixes stay bounded with no scratch allocation" {
    let bytes=Vec.filled(512u64,82u8)
    let needle=Vec.filled(190u64,82u8)
    needle[189u64] = 67u8
    assert locate(bytes.view_of(),0u64,512u64,needle.view_of()) == 512u64
    bytes[511u64] = 67u8
    assert locate(bytes.view_of(),9u64,512u64,needle.view_of()) == 322u64
    assert locate(bytes.view_of(),9u64,511u64,needle.view_of()) == 511u64
    assert locate("cbbababbabax",1u64,10u64,"babb") == 4u64
    assert locate("abbbabababa",0u64,11u64,"abababa") == 4u64
    assert locate("",0u64,0u64,"") == 0u64
}
"#;
    let dir = source_tree(
        "repeated_search",
        &[
            ("package.blood", "Package { name: \"repeated_search\", caps: [] }\n"),
            ("repeated_search.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_linear_scan() {
    let source = r#"namespace linear_scan
@budget(max_steps: 500_000, max_heap_allocs: 0)
pub fn locate(data:[u8], what:[u8]) -> u64 {
    std.bytes.find(data,0u64,data.len(),what)
}
test "non-periodic suffix cannot trigger repeated scans" {
    let bytes=Vec.filled(2039u64,0xffu8)
    let target=Vec.filled(503u64,0xffu8)
    assert locate(bytes.view_of(),target.view_of()) == 0u64
    target[502u64] = 0u8
    assert locate(bytes.view_of(),target.view_of()) == 2039u64
}
"#;
    let dir = source_tree(
        "linear_scan",
        &[
            ("package.blood", "Package { name: \"linear_scan\", caps: [] }\n"),
            ("linear_scan.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_const_blocks() {
    let source = r#"namespace const_blocks
priv const COUNT: u64 = {
    let pairs: [(u64, u64); 3] = [(1,4), (2,5), (3,6)]
    let sum:u64 = 0u64
    for (i,j) in pairs {
        if i != 2u64 { sum += i+j }
    }
    sum
}
priv const TOTAL:u64 = COUNT+8u64
pub fn constant() -> u64 { TOTAL }
test "dependent constants see the computed local" {
    assert constant()==22u64
}
"#;
    let dir = source_tree(
        "const_blocks",
        &[
            (
                "package.blood",
                "Package { name: \"const_blocks\", caps: [] }\n",
            ),
            ("const_blocks.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_concat_bytes() {
    let source = r#"namespace concat_bytes
pub fn joined(prefix:str, suffix:str) -> Vec<u8> {
    std.bytes.of_str(prefix.concat(suffix).concat("!"))
}
test "a retained byte vector owns its UTF-8 content and a view uses a byte range" {
    let v=joined("π","漢")
    assert v.len()==6u64
    assert v.view_range(2u64,5u64)[2u64]==0xa2u8
    v.push(0u8)
    assert v[6u64]==0u8
    assert std.bytes.of_str("").len()==0u64
}
"#;
    let dir = source_tree(
        "concat_bytes",
        &[
            (
                "package.blood",
                "Package { name: \"concat_bytes\", caps: [] }\n",
            ),
            ("concat_bytes.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_bit_edges() {
    let source = r#"namespace bit_edges
pub fn mask(n:u64, k:u64) -> bool { n.mask_below().bit(k) }
test "saturate at word width and read the sign position" {
    assert !mask(0u64,0u64)
    assert mask(63u64,62u64)
    assert !mask(63u64,63u64)
    assert mask(64u64,63u64)
    assert mask(std.u64.MAX,63u64)
    assert std.u64.mask_below(7u64)==127u64
    assert std.u64.bit(2u64,1u64)
}
"#;
    let dir = source_tree(
        "bit_edges",
        &[
            (
                "package.blood",
                "Package { name: \"bit_edges\", caps: [] }\n",
            ),
            ("bit_edges.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_mut_choice() {
    let source = r#"namespace mut_choice
priv struct Pool { items:Vec<u8> }
priv fn mark(mut buf:[u8]) {
    if buf.len()>0u64 { buf[0u64]=88u8 }
}
priv fn visit(mut p:Pool,yes:bool,mut n:u64) {
    let row:[u8]=if yes {
        n+=1u64
        p.items.slice_mut(n,3u64)
    } else { p.items.slice_mut(0u64,0u64) }
    mark(mut row)
}
test "evaluate the selected range endpoints once and retain mutable storage" {
    let n:u64=0u64
    let p=Pool {items:Vec.filled(4u64,0u8)}
    visit(mut p,false,mut n)
    assert n==0u64
    visit(mut p,true,mut n)
    assert n==1u64
    assert p.items[1u64]==88u8
}
"#;
    let dir = source_tree(
        "mut_choice",
        &[
            (
                "package.blood",
                "Package { name: \"mut_choice\", caps: [] }\n",
            ),
            ("mut_choice.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_mixed_windows() {
    let source = r#"namespace mixed_windows
pub fn sum(data:Vec<u8>) -> u64 {
    let slices:[[u8];4]=[b"",b"\xff\0",data,b"abcd"]
    let total=0u64
    for bytes in slices {
        total+=bytes.len()
        if bytes.len()>0u64 { total+=bytes[0u64].to_u64() }
    }
    total
}
test "mixed byte windows borrow their owners" {
    let bytes=Vec.filled(3u64,17u8)
    assert sum(bytes)==378u64
    assert bytes[0u64]==17u8
}
"#;
    let dir = source_tree(
        "mixed_windows",
        &[
            (
                "package.blood",
                "Package { name: \"mixed_windows\", caps: [] }\n",
            ),
            ("mixed_windows.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_result_owners() {
    let source = r#"namespace result_owners
@derive(Copy,Eq)
pub struct Count { n:u64 }
@derive(Copy,Eq)
pub enum Bad { Empty { pos:u64 }, Long { pos:u64 } }
pub fn Count.checked(c:Count) -> Count fails { Bad } {
    if c.n==0u64 { fail Bad.Empty { pos:3u64 } }
    c
}
test "catch uses the enum type and try retains both result arms" {
    let c=Count { n:0u64 }
    let left=try c.checked()
    let right=try c.checked()
    assert left == right
    let value:u64=try {c.checked()?.n} catch {
        Bad.Empty { .. } => 5u64,
        Bad.Long { .. } => 9u64,
    }
    assert value==5u64
}
"#;
    let dir = source_tree(
        "result_owners",
        &[
            (
                "package.blood",
                "Package { name: \"result_owners\", caps: [] }\n",
            ),
            ("result_owners.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_impl_self() {
    let source = r#"namespace impl_self
@derive(Copy)
priv struct Segment { size:u64 }
priv fn Segment.part(s:Segment,data:[u8]) -> [u8] { data[0u64..s.size] }
priv struct Log { spans:Vec<Segment>, stored:Vec<Vec<u8>> }
priv trait Match { fn check(mut log:Self, bytes:[u8]) -> bool }
impl Match for Log {
    fn check(mut log:Self, bytes:[u8]) -> bool {
        let span=log.spans[0u64]
        span.part(bytes).eq(log.stored[0u64])
    }
}
test "Self receiver fields keep concrete types in impl bodies" {
    let list=Log { spans:Vec.new<Segment>(), stored:Vec.new<Vec<u8>>() }
    list.spans.push(Segment {size:2u64})
    list.stored.push(std.bytes.of_str("ab"))
    assert list.check(b"abc")
}
"#;
    let dir = source_tree(
        "impl_self",
        &[
            (
                "package.blood",
                "Package { name: \"impl_self\", caps: [] }\n",
            ),
            ("impl_self.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_branch_text() {
    let source = r#"namespace branch_text
pub fn count(s:str, yes:bool) -> u64 {
    let head = if yes { "" } else { s.concat("x") }
    let cases:[(str,u64);3]=[("a$head",2u64), (s.clone(),3u64), (s.concat("b"),4u64)]
    let n=0u64
    for (name,k) in cases { n+=name.len*k }
    n
}
test "tuple rows retain dynamic text through the loop" {
    assert count("foo",true)==27u64
    assert count("foo",false)==35u64
}
"#;
    let dir = source_tree(
        "branch_text",
        &[
            (
                "package.blood",
                "Package { name: \"branch_text\", caps: [] }\n",
            ),
            ("branch_text.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_sibling_call() {
    let source = r#"namespace sibling_call
priv struct Store { data:Vec<u64>, tally:u64, count:u64 }
priv fn bump(mut s:Store, n:u64){s.count+=n}
priv fn record(mut s:Store, input:[u64]){
    bump(mut s,input.len)
    if input.len>0u64 {s.tally+=input[0u64]}
}
test "borrowed data outlives sibling writes through a private helper" {
    let s=Store {data:Vec.filled(3u64,7u64), tally:0u64,count:0u64}
    let row=s.data.view_of()
    record(mut s,row)
    record(mut s,s.data.view_of())
    assert s.tally==14u64
    assert s.count==6u64
    assert row[1u64]==7u64
}
"#;
    let dir = source_tree(
        "sibling_call",
        &[
            (
                "package.blood",
                "Package { name: \"sibling_call\", caps: [] }\n",
            ),
            ("sibling_call.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_early_visitor() {
    let source = r#"namespace early_visitor
@derive(Copy)
pub struct Empty {}
@derive(Copy)
pub struct Stop {pub n:u64}
@inline
pub fn each(row:[u64], visit:(u64)->()) fails { Empty } {
    if row.len==0 {fail Empty {}}
    for x in row {visit(x)}
}
pub fn stop_on_four(row:[u64]) fails {Empty, Stop} {
    let count:u64=0
    each(row) {x =>
        count+=1
        if x==4u64 {fail Stop {n:count}}
        if x==0u64 {fail Empty {}}
    }?
}
test "visitor fails before reading later entries and preserves the payload" {
    let row=[8u64,4u64,0u64]
    let index:u64=try {stop_on_four(row)?;0u64} catch {
        Stop {n}=>n,
        e=>fail e,
    }
    assert index==2u64
    let visits:u64=0
    each(row) {x => visits+=x }?
    assert visits==12u64
}
"#;
    let dir = source_tree(
        "early_visitor",
        &[
            (
                "package.blood",
                "Package { name: \"early_visitor\", caps: [] }\n",
            ),
            ("early_visitor.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_qualified_slots() {
    let source = r#"namespace qualified_slots
pub trait Append {
    fn add(mut row:Self, n:u64)
}
impl Append for Vec<u64> {
    fn add(mut row:Self, n:u64) { row.push(n+1u64) }
}
pub struct Bucket {pub total:u64}
impl Append for Bucket {
    fn add(mut row:Self,n:u64) { row.total+=n }
}
test "direct qualified calls use the selected concrete receiver type" {
    let row=Vec.new<u64>()
    let box1=Bucket {total:2u64}
    Append.add(mut row, 7u64)
    Append.add(mut box1, 9u64)
    assert box1.total==11u64
    assert row[0u64]==8u64
}
"#;
    let dir = source_tree(
        "qualified_slots",
        &[
            (
                "package.blood",
                "Package { name: \"qualified_slots\", caps: [] }\n",
            ),
            ("qualified_slots.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_repeated_choice() {
    let source = r#"namespace repeated_choice
pub enum Choice { All, Limited(Vec<u64>) }
pub struct Filter {pub choice:Choice, pub seen:u64}
pub fn scan(move filter:Filter) -> Filter {
    let f=move filter
    for i in 0u64..6u64 {
        let pass=match f.choice {
            .All => true,
            .Limited(indices) => f.seen<indices.len() && indices[f.seen]==i,
        }
        if pass {f.seen+=1u64}
    }
    move f
}
test "repeat selection while keeping the vector in its owner" {
    let entries = Vec.new<u64>()
    entries.push(2u64)
    entries.push(5u64)
    let got=scan(Filter{choice:.Limited(move entries), seen:0u64})
    assert got.seen==2u64
    assert got.choice is .Limited(cols) && cols[1u64]==5u64
}
"#;
    let dir = source_tree(
        "repeated_choice",
        &[
            (
                "package.blood",
                "Package { name: \"repeated_choice\", caps: [] }\n",
            ),
            ("repeated_choice.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_selected_transfer() {
    let source = r#"namespace selected_transfer
pub enum Choice { Empty, Full(Vec<u64>) }
pub struct Store { pub choice:Choice }
pub fn release(move items:Store)->Vec<u64> {
    match items.choice {
        .Empty=>Vec.new<u64>(),
        .Full(data)=>data,
    }
}
test "return transfers a payload from the consumed field" {
    let values=Vec.filled(2u64,39u64)
    let out=release(Store{choice:.Full(move values)})
    assert out[0u64]==39u64
}
"#;
    let dir = source_tree(
        "selected_transfer",
        &[
            (
                "package.blood",
                "Package { name: \"selected_transfer\", caps: [] }\n",
            ),
            ("selected_transfer.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_variant_defaults() {
    let source = r#"namespace variant_defaults
@derive(Copy)
pub enum Steps { By { size:u64=3 }, Unit }
pub fn span(s:Steps)->u64 {
    match s { .By {size} => size, .Unit => 1 }
}
test "defaults and explicit variants retain their stride" {
    assert span(.By {}) == 3u64
    assert span(Steps.By {size:9}) == 9u64
    assert span(.Unit) == 1u64
}
"#;
    let dir = source_tree(
        "variant_defaults",
        &[
            (
                "package.blood",
                "Package { name: \"variant_defaults\", caps: [] }\n",
            ),
            ("variant_defaults.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_loop_parameters() {
    let source = r#"namespace loop_parameters
pub fn cycle(count:u64)->u64 {
    loop (i:u64=count, a:u64=2, b:u64=5) {
        if i==0 {break a*10+b}
        continue(i-1,b,a)
    }
}
pub fn search(xs:[u64])->Option<u64>{
    let found = loop (i:u64=0, best:Option<u64> = .None) {
        if i==xs.len {break best}
        if xs[i]==3 {continue(i+1,.Some(i))}
        continue(i+1,best)
    }
    found
}
test "next state observes old fields and returns the last hit" {
    assert cycle(0)==25
    assert cycle(3)==52
    assert cycle(4)==25
    assert search([3u64,4u64,3u64]) is .Some(x) && x==2
    assert search([8u64]) is .None
}
"#;
    let dir = source_tree(
        "loop_parameters",
        &[
            (
                "package.blood",
                "Package { name: \"loop_parameters\", caps: [] }\n",
            ),
            ("loop_parameters.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_ordered_tasks() {
    let source = r#"namespace ordered_tasks
priv fn grow(n:u64, delta:u64)->Vec<u64>{
    let out=Vec.new<u64>()
    for i in 0..n {out.push(delta+i)}
    out
}
pub fn collect(xs:[u64], delta:u64)->Vec<Vec<u64>> needs { std.tasks.Tasks } {
    std.tasks.par_map<u64, Vec<u64>>(xs, { count: u64 => grow(count,delta) })
}
test "parallel rows preserve source order and nested ownership through the join" {
    provide { std.tasks.PoolTasks } {
        let out=collect([0u64,2u64,4u64,1u64],9u64)
        assert out.len()==4u64
        assert out[0u64].len()==0u64
        assert out[1u64][1u64]==10u64
        assert out[2u64][3u64]==12u64
        assert out[3u64][0u64]==9u64
        let empty=collect([],23u64)
        assert empty.len()==0u64
    }
}
"#;
    let dir = source_tree(
        "ordered_tasks",
        &[
            (
                "package.blood",
                "Package { name: \"ordered_tasks\", caps: [.Scheduler] }\n",
            ),
            ("ordered_tasks.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_pool_requires_a_manifest_grant() {
    let shared = r#"namespace ungranted
pub fn rows(xs:[u64])->Vec<u64> {
    provide { std.tasks.PoolTasks } {
        std.tasks.par_map<u64,u64>(xs,{ n:u64 => n+1u64 })
    }
}
"#;
    for (name, manifest) in [
        ("absent", r#"Package { name:"absent", caps: [] }"#),
        (
            "quoted",
            r#"Package { name:"quoted", description:"caps:[.Scheduler]", caps:[] }"#,
        ),
        (
            "testing",
            r#"Package { name:"testing", caps:[], test_caps:[.Scheduler] }"#,
        ),
        (
            "nested",
            r#"Package { name:"nested", metadata: Extra {caps:[.Scheduler]}, caps:[] }"#,
        ),
    ] {
        let source = source_tree(name, &[("package.blood", manifest), ("rows.blood", shared)]);
        let problem = port_package(
            SourceLang::Blood,
            &source,
            &source.with_extension("out"),
            &PortOptions::default(),
        )
        .expect_err("cannot build a task pool without a package grant");
        assert!(problem.to_string().contains("Scheduler"), "{problem}");
    }
}

#[test]
fn blood_real_constants() {
    let source = r#"namespace real_constants
priv const INF:f64=std.f64.INFINITY
priv const BAD:f64=std.f64.NAN
pub fn large(x:f64)->bool {x<INF && BAD!=BAD}
test "positive infinity and quiet NaN survive as constants" {
    assert large(1.0e200)
    assert !large(INF)
}
"#;
    let dir = source_tree(
        "real_constants",
        &[
            (
                "package.blood",
                "Package { name: \"real_constants\", caps: [] }\n",
            ),
            ("real_constants.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_chunk_mut() {
    let source = r#"namespace chunk_mut
pub struct Row { cells: Vec<u64> }
priv fn extend(mut r: Row, key:u64){r.cells.push(key)}
pub fn update(mut rows:[Row], width:u64) needs { std.tasks.Tasks } {
    std.tasks.par_for_chunks_mut<Row>(mut rows,width,{ g:u64, mut part:[Row] => {
        for item in mut part { extend(mut item,g+1u64) }
    } })
}
pub fn groups(ids:[u64])->Vec<u64> needs { std.tasks.Tasks } {
    std.tasks.par_map<u64,u64>(ids,{ id:u64 => id*3u64 })
}
test "parallel chunk writes preserve nested storage and partial final group" {
    provide { std.tasks.PoolTasks } {
        let rows=Vec.new<Row>()
        for i in 0u64..5u64 {rows.push(Row {cells:Vec.new<u64>()})}
        update(mut rows.view_of_mut(),2u64)
        update(mut rows.view_of_mut(),4u64)
        let counts=groups([1u64,3u64,2u64])
        assert counts[1u64]==9u64 && counts[2u64]==6u64
        for i in 0u64..5u64 {
            assert rows[i].cells.len()==2u64
            assert rows[i].cells[0u64]==i/2u64+1u64
            assert rows[i].cells[1u64]==i/4u64+1u64
        }
    }
}
"#;
    let dir = source_tree(
        "chunk_mut",
        &[
            (
                "package.blood",
                "Package { name: \"chunk_mut\", caps: [.Scheduler] }\n",
            ),
            ("chunk_mut.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 3, 1);
}

#[test]
fn blood_lane_float() {
    let source = r#"namespace lane_float
pub fn fold(data:[f32])->f32 {
    let a=std.simd.f32x8.load_slice(data,1u64)
    let x=std.simd.f32x8.splat(2.0f32)
    let p=a.fma(x,x)
    let b=std.simd.f32x8.select(a>x,p,a)
    assert (a>x).bitmask()==252u32
    b.reduce_add()
}
pub fn distance(data:[f64])->f64 {
    let a=std.simd.f64x2.load_slice(data,0u64)
    let x=a.max(-a)
    let b=x.to_array()
    x.reduce_add()+b[1u64]
}
test "float lanes retain partial loads, mask order and fused rounding" {
    assert fold([0.0f32,1.0f32,2.0f32,3.0f32,4.0f32,5.0f32,6.0f32,7.0f32,8.0f32])==81.0f32
    assert distance([2.0f64,-4.0f64])==10.0f64
    let x=1.000244140625f32
    let z=std.f32.from_bits(1u32)
    assert std.f32.fma(x,x,z).to_bits()==0x3f801001u32
    assert std.f32.fma(x,x,-z).to_bits()==0x3f801000u32
}
"#;
    let dir = source_tree(
        "lane_float",
        &[
            (
                "package.blood",
                "Package { name: \"lane_float\", caps: [] }\n",
            ),
            ("lane_float.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_heap_order() {
    let source = r#"namespace heap_order
@derive(Copy,Ord)
pub struct Entry { score:f64, ordinal:u64 }
pub fn order(move values: Vec<Entry>)->Vec<u64>{
    let heap=std.BinaryHeap.from_vec(move values)
    let rows=Vec.new<u64>()
    let used:Set<u64> = []
    loop {
        let pick:Option<Entry> = loop {
            let .Some(v)=heap.pop() else {break .None}
            if !used.contains(v.ordinal) {break .Some(v)}
        }
        let .Some(x)=pick else {break}
        used.insert(x.ordinal)
        rows.push(x.ordinal)
    }
    rows
}
test "max heap order follows the declared fields and pop exhausts cleanly" {
    let v=Vec.new<Entry>()
    v.push(Entry {score:1.0,ordinal:5})
    v.push(Entry {score:4.0,ordinal:2})
    v.push(Entry {score:4.0,ordinal:7})
    v.push(Entry {score:1.0,ordinal:2})
    let sorted=order(move v)
    assert sorted.len()==3u64
    assert sorted[0u64]==7u64 && sorted[1u64]==2u64 && sorted[2u64]==5u64
}
"#;
    let dir = source_tree(
        "heap_order",
        &[
            (
                "package.blood",
                "Package { name: \"heap_order\", caps: [] }\n",
            ),
            ("heap_order.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_window_collections() {
    let source = r#"namespace window_collections
pub struct Part { weights:Vec<f64> }
pub fn total(parts:[Part])->f64{
    let total:f64=0.0
    for i in 0u64..parts.len() { for w in parts[i].weights { total+=w } }
    total
}
pub fn select(xs:Vec<f64>, k:u64)->Option<f64> {
    let sub=xs[1u64..xs.len()].to_vec()
    sub.get_cloned(k)
}
test "read nested rows and shuffle a subrange without touching its tail" {
    let rng=std.rand.seeded(12u64)
    let row:Vec<f64> = [0.0f64,4.0f64,5.0f64,2.0f64]
    rng.shuffle(mut row.slice_mut(1u64,row.len()-1u64))
    assert row[0u64]==0.0f64 && row[3u64]==2.0f64
    assert select(row,2u64) is .Some(n) && n==2.0f64
    assert select(row,3u64) is .None
    let parts=Vec.new<Part>()
    parts.push(Part {weights:move row})
    let bound=4.0*(total(parts)+4.0)*std.f64.EPSILON
    assert bound.is_finite() && total(parts)==11.0f64
}
"#;
    let dir = source_tree(
        "window_collections",
        &[
            (
                "package.blood",
                "Package { name: \"window_collections\", caps: [] }\n",
            ),
            ("window_collections.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_scheduler_scope_and_transfer_bounds() {
    let manifest = r#"Package {name:"pool_scope", caps:[.Scheduler]}"#;
    let call = r#"namespace pool_scope
pub fn work(xs:[u64])->Vec<u64> {
    std.tasks.par_map<u64,u64>(xs,{ value:u64 => value+1u64 })
}
"#;
    let input = source_tree(
        "pool_scope",
        &[("package.blood", manifest), ("scope.blood", call)],
    );
    port_package(
        SourceLang::Blood,
        &input,
        &input.with_extension("out"),
        &PortOptions::default(),
    )
    .expect_err("a grant cannot replace an explicit provider or declared task requirement");
    let forwarded = r#"namespace pool_scope
pub fn work(xs:[u64])->Vec<u64> needs {std.tasks.Tasks} {
    std.tasks.par_map<u64,u64>(xs,{ value:u64 => value+1u64 })
}
pub fn share<T:std.Shareable>(value:T)->bool {true}
pub fn transfer<T:std.Portable>(move value:T)->bool {true}
"#;
    let input = source_tree(
        "pool_forward",
        &[("package.blood", manifest), ("scope.blood", forwarded)],
    );
    let output = input.with_extension("out");
    port_package(SourceLang::Blood, &input, &output, &PortOptions::default())
        .expect("forwarded provider");
    let code = fs::read_to_string(output.join("src/scope.slime")).expect("generated declarations");
    assert!(
        code.contains("share<T: Sync>") && code.contains("transfer<T: Send>"),
        "{code}"
    );
    assert!(
        code.contains("uses { Tasks }") || code.contains("_blood_scheduler: _BloodScheduler"),
        "{code}"
    );
}

#[test]
fn blood_chunk_callbacks_retain_a_review_obligation_for_cross_row_access() {
    let source = r#"namespace boundary_rows
pub fn broadcast(mut rows:[u64]) needs { std.tasks.Tasks } {
    std.tasks.par_for_chunks_mut<u64>(mut rows,2u64,{ g:u64, mut part:[u64] => {
        let first=part[0u64]
        for value in mut part {value=first+g}
    } })
}
"#;
    let dir = source_tree(
        "boundary_rows",
        &[
            (
                "package.blood",
                "Package { name: \"boundary_rows\", caps: [.Scheduler] }\n",
            ),
            ("edge.blood", source),
        ],
    );
    let report = port_package(
        SourceLang::Blood,
        &dir,
        &dir.with_extension("out"),
        &PortOptions::default(),
    )
    .expect("translation report");
    assert_eq!(report.parse_errors, 0);
    assert_eq!(report.prod_fns_clean, 0);
    assert_eq!(report.diag_counts.get("M_BLOOD_WORKER"), Some(&1));
}

#[test]
fn blood_associated_projection() {
    let source = r#"namespace associated_projection
pub trait Sample<P> {
   fn at(xs:[Self], index:u64)->P
}
impl Sample<u64> for u32 {
   fn at(xs:[u32], index:u64)->u64 { xs[index].to_u64()+1u64 }
}
pub fn second<T:std.Copy + std.Shareable + Sample<P>, P:std.Shareable>(data:[T])->P{
    Sample.at(data,1u64)
}
test "associated operation uses a scalar receiver bound inferred from a slice" {
    assert second<u32,u64>([3u32,8u32])==9u64
}
"#;
    let dir = source_tree(
        "associated_projection",
        &[
            (
                "package.blood",
                "Package { name: \"associated_projection\", caps: [] }\n",
            ),
            ("associated_projection.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_read_row() {
    let source = r#"namespace read_row
struct Record { numbers:Vec<u32> }
struct Table { rows:Vec<Record> }
fn choose(mut next:u64)->u64 { let at=next;next+=1u64;at }
fn read(mut t:Table)->u64 {
   let next=0u64
   let row=t.rows.view_of()[choose(mut next)]
   next+row.numbers[0u64].to_u64()+row.numbers[1u64].to_u64()
}
test "an indexed row borrows its vector field and evaluates its index once" {
   let t=Table { rows:[Record {numbers:[3u32,5u32]}] }
   assert read(mut t)==9u64
   assert t.rows[0u64].numbers[1u64]==5u32
}
"#;
    let dir = source_tree(
        "read_row",
        &[
            (
                "package.blood",
                "Package { name: \"read_row\", caps: [] }\n",
            ),
            ("read_row.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_path_literals() {
    let source = r###"namespace path_literals
pub fn key()->str {r#"this "quoted" \path\name"#}
test "hash delimiters and raw paths do not interpolate" {
    let dir=r"data\root\"
    assert dir=="data\\root\\"
    assert key()=="this \"quoted\" \\path\\name"
}
"###;
    let dir = source_tree(
        "path_literals",
        &[
            (
                "package.blood",
                "Package { name: \"path_literals\", caps: [] }\n",
            ),
            ("path_literals.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_record_results() {
    let source = r#"namespace record_results
pub fn select(valid:bool)->std.Result<Option<Vec<u64>>,u32> {
    if !valid { return std.Result<Option<Vec<u64>>,u32>.Err {error: 23u32} }
    let values:Vec<u64> = [5u64,6u64]
    let value=Option<Vec<u64>>.Some {value:move values}
    Result<Option<Vec<u64>>,u32>.Ok {value:move value}
}
test "named success and error fields retain their nested values" {
    let .Ok(xs)=select(true) else {assert false; return}
    let .Some(row)=xs else {assert false; return}
    assert row[1u64]==6u64
    assert select(false) is .Err(code) && code==23u32
}
"#;
    let dir = source_tree(
        "record_results",
        &[
            (
                "package.blood",
                "Package { name: \"record_results\", caps: [] }\n",
            ),
            ("record_results.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_nested_policy() {
    let source = r#"namespace nested_policy
@derive(Copy)
pub struct Rule { policy:Rule.Policy }
@derive(Copy)
pub enum Rule.Policy { None, Flag(u64) }
pub fn value(input:Rule)->u64{
    match input.policy { .Flag(n)=>n, .None=>0u64 }
}
test "nested enum paths are distinct from top-level Option" {
    assert value(Rule {policy: Rule.Policy.Flag(9u64)})==9u64
    assert value(Rule {policy: .None})==0u64
}
"#;
    let dir = source_tree(
        "nested_policy",
        &[
            (
                "package.blood",
                "Package { name: \"nested_policy\", caps: [] }\n",
            ),
            ("nested_policy.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_explicit_try_result() {
    let source = r#"namespace explicit_try_result
@derive(Copy,Eq)
pub enum Problem { Missing }
pub fn positive(n:u32)->u32 fails {Problem} {
    if n==0u32 {fail Problem.Missing}
    n+1u32
}
pub fn inspect(n:u32)->Result<u32,Problem> {
    try {positive(n)?}
}
test "try keeps failures inside the local expression in tests and pure functions" {
    let got:Result<u32,Problem> = try {positive(0u32)?}
    assert got is .Err(.Missing)
    assert (try {positive(2u32)?}) is .Ok(v) && v==3u32
    assert inspect(0u32) is .Err(.Missing)
}
"#;
    let dir = source_tree(
        "explicit_try_result",
        &[
            (
                "package.blood",
                "Package { name: \"explicit_try_result\", caps: [] }\n",
            ),
            ("explicit_try_result.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_digest_api() {
    let source = r#"namespace digest_api
pub fn split(data:[u8])->bool {
    let ctx=std.hash.Blake3.new()
    ctx.update(data[0u64..1u64])
    let first=ctx.finish()
    ctx.update(data[1u64..data.len()])
    let direct=std.hash.blake3(data)
    std.crypto.ct_eq_fixed(direct,ctx.finish()) && !std.crypto.ct_eq_fixed(first,direct)
}
pub fn sha_wipe(data:[u8])->bool {
    let ctx=std.crypto.Sha256.new()
    ctx.update(data)
    let digest=ctx.finish()
    assert ctx.is_wiped()
    ctx.reset()
    assert !ctx.is_wiped()
    ctx.update(data)
    std.crypto.ct_eq_fixed(ctx.finish(),digest) && std.crypto.ct_eq_fixed(std.crypto.sha256(data), digest)
}
test "standard hash wrappers preserve source streaming semantics" {
    assert split([65u8,66u8,67u8])
    assert sha_wipe([65u8,66u8])
}
"#;
    let dir = source_tree(
        "digest_api",
        &[
            (
                "package.blood",
                "Package { name: \"digest_api\", caps: [] }\n",
            ),
            ("digest_api.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_length_checks() {
    let source = r#"namespace length_checks
pub fn same(a:[u8],b:[u8])->bool { std.crypto.ct_eq_fixed(a,b) }
test "equal length comparison accepts non-digest slices" {
    assert same([1u8,2u8,3u8],[1u8,2u8,3u8])
    assert !same([0u8,1u8],[0u8,3u8])
}
"#;
    let dir = source_tree(
        "length_checks",
        &[
            (
                "package.blood",
                "Package { name: \"length_checks\", caps: [] }\n",
            ),
            ("length_checks.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_fallible_slot() {
    let source = r#"namespace fallible_slot
@derive(Copy,Eq)
struct Row { x:u64 }
test "indexed stores preserve old values on error" {
    let rows:Vec<Row> = [Row {x:2u64},Row {x:7u64}]
    let ok = try { rows.set(1u64,Row {x:3u64})? }
    assert ok is .Ok(_)
    let bad = try { rows.set(2u64,Row {x:9u64})? }
    assert bad is .Err(_)
    assert rows[1u64].x == 3u64
}
"#;
    let dir = source_tree(
        "fallible_slot",
        &[
            (
                "package.blood",
                "Package { name: \"fallible_slot\", caps: [] }\n",
            ),
            ("fallible_slot.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 0, 1);
}

#[test]
fn blood_rows_equal() {
    let source = r#"namespace rows_equal
@derive(Copy)
struct Item { rank:u64, stamp:u64 }
impl std.Eq for Item {
    fn eq(a:Item,b:Item)->bool { a.rank==b.rank }
}
@derive(Eq)
struct Group { data:Vec<Item>, seq:u64 }
test "derived equality uses the user comparator and cloned rows are independent" {
    let group=Group {data:[Item {rank:7u64,stamp:2u64},Item {rank:5u64,stamp:4u64}],seq:3u64}
    let other=Group {data:[Item {rank:7u64,stamp:1u64},Item {rank:5u64,stamp:2u64}],seq:3u64}
    assert group == other
    let reversed=group.clone()
    reversed.data.swap(0u64,1u64)
    assert group!=reversed
    assert group.data[0u64].rank==7u64
    reversed.data.reverse()
    assert group==reversed
}
"#;
    let dir = source_tree(
        "rows_equal",
        &[
            (
                "package.blood",
                "Package { name: \"rows_equal\", caps: [] }\n",
            ),
            ("rows_equal.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_fixed_concat() {
    let source = r#"namespace fixed_concat
fn tail(texts:[str])->u64 { texts[0u64].len()+texts[1u64].len() }
test "named text rows and indexed appends stay live" {
    let owned: str = std.text.repeat("X", 3u64)
    let rows:[str;2]=[owned,"Z"]
    assert tail(rows)==4u64
    let items:Vec<str> = ["a","bb"]
    assert tail(items.view_of())==3u64
    let nums:Vec<u64>=[4u64]
    nums.push(nums[0u64])
    assert nums[1u64]==4u64
}
"#;
    let dir = source_tree(
        "fixed_concat",
        &[
            (
                "package.blood",
                "Package { name: \"fixed_concat\", caps: [] }\n",
            ),
            ("fixed_concat.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_hex_slices() {
    let source = r#"namespace hex_slices
pub fn first_bad(s:str,mut out:[u8])->u64 {
    let n=std.enc.hex_decode(s,mut out) catch {
        std.Malformed {at} => return at
    }
    n + 100u64
}
test "hex decode honors prefix writes and length checks" {
    let a:[u8;3]=[12u8,13u8,14u8]
    assert first_bad("0aBx",mut a)==3u64
    assert a[0u64]==10u8 && a[1u64]==13u8
    assert first_bad("ABC",mut a)==3u64
    assert first_bad("deadbeef",mut a)==6u64
    assert a[0u64]==10u8
    assert first_bad("Ff11",mut a)==102u64
    let bytes=std.slice.to_vec(a)
    let out:str = "p"
    std.enc.push_hex(mut out,bytes.view_of(),2u64)
    assert out=="pff11"
}
"#;
    let dir = source_tree(
        "hex_slices",
        &[
            (
                "package.blood",
                "Package { name: \"hex_slices\", caps: [] }\n",
            ),
            ("hex_slices.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}

#[test]
fn blood_owned_keys() {
    let source = r#"namespace owned_keys
struct Registry { ids:Map<str,u8> }
fn add(mut reg:Registry, key:str) {
    reg.ids.insert(key.clone(), 7u8)
}
fn pop(mut reg:Registry,key:str)->bool {
    reg.ids.remove(key) is .Some(_)
}
test "pending keys outlive their input and invalid UTF-8 is absent" {
    let state=Registry { ids:Map.new<str,u8>() }
    {
        let key=std.text.repeat("μ",18u64)
        add(mut state,key)
    }
    let lookup=std.text.repeat("μ",18u64)
    assert state.ids.contains_str(lookup)
    assert state.ids.contains_bytes(lookup)
    assert !state.ids.contains_bytes([255u8])
    assert pop(mut state,lookup)
    assert state.ids.is_empty()
}
"#;
    let dir = source_tree(
        "owned_keys",
        &[
            (
                "package.blood",
                "Package { name: \"owned_keys\", caps: [] }\n",
            ),
            ("owned_keys.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_key_text() {
    let source = r#"namespace key_text
@budget(max_heap_allocs: 0)
fn matches_key(raw:[u8], want:str)->bool {
    std.json.key_eq(raw,want)
}
fn unpack(raw:[u8])->str {
    let value:str=std.json.key_str(raw) catch {
        std.json.Bad { .. } => return "bad"
    }
    value
}
test "escaped JSON keys compare without allocation and reject bad escapes" {
    assert matches_key("a\\u0062\\n","ab\n")
    assert matches_key("x\\ud83d\\ude80","x🚀")
    assert !matches_key("\\ud83d","")
    assert !matches_key("a\"b","a\"b")
    assert unpack("a\\u0062")=="ab"
    assert unpack("\\uD800")=="�"
    assert matches_key("\\ud83d","�")
    assert unpack("\\x")=="bad"
}
"#;
    let dir = source_tree(
        "key_text",
        &[
            (
                "package.blood",
                "Package { name: \"key_text\", caps: [] }\n",
            ),
            ("key_text.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 2, 1);
}

#[test]
fn blood_json_bytes() {
    let source = r#"namespace json_bytes
@budget(max_heap_allocs:0)
fn emit(mut out: std.bytes.Bytes, text:str) {
    std.json.push_str(mut out,text)
    out.push_i64(-9223372036854775807i64 - 1i64)
}
test "preallocated JSON output preserves exact count and empty tail sizing" {
    let value:str = "μ\n\\\""
    let n = std.json.str_encoded_len(value)
    let dst:[u8;4]=[0u8;4]
    let at:u64 = 0u64
    std.json.put_str(mut dst,mut at,value)
    assert at == n
    let buf = std.bytes.Bytes.with_capacity(96u64)
    emit(mut buf,value)
    assert buf.len()==n+20u64
    assert dst[0u64] == 34u8 && dst[1u64] == 206u8
    assert buf.into_str_lossy()=="\"μ\\n\\\\\\\"\"-9223372036854775808"
}
"#;
    let dir = source_tree(
        "json_bytes",
        &[
            (
                "package.blood",
                "Package { name: \"json_bytes\", caps: [] }\n",
            ),
            ("json_bytes.blood", source),
        ],
    );
    if let Ok(bin) = std::env::var("BLOOD_BIN") {
        run(&dir, &bin, &["test", "--offline"]);
    }
    check(SourceLang::Blood, &dir, 1, 1, 1);
}
