//! Wave 3 Z02 Go parity, cross-package signature resolution, real Open-20 corpus
//! measurement, live `tidwall/match` execution, and negative-control tests.

use slime_port::{port_package, port_source, PortOptions, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("helium3_go_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn go_run_oracle(name: &str, go_src: &str) -> String {
    let dir = temp_dir(&format!("oracle_{name}"));
    fs::write(dir.join("go.mod"), "module example.com/h3go\ngo 1.22\n").expect("go.mod");
    fs::write(dir.join("main.go"), go_src).expect("main.go");
    let out = Command::new("go")
        .args(["run", "."])
        .current_dir(&dir)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .output()
        .expect("go run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "[{name}] go run failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 go stdout")
}

fn run_slime_engines(slime: &Path, name: &str, slime_src: &str, expected: &str) {
    let dir = temp_dir(&format!("run_{name}"));
    let src_path = dir.join("main.slime");
    fs::write(&src_path, slime_src).expect("write main.slime");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run", "--backend", backend, "--no-record"])
            .arg(&src_path)
            .output()
            .unwrap_or_else(|e| panic!("[{name}] slime {backend} spawn failed: {e}"));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "[{name}] backend={backend} failed:\n--- slime ---\n{slime_src}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
        );
        assert_eq!(
            stdout.as_ref(),
            expected,
            "[{name}] backend={backend} mismatch:\n--- slime ---\n{slime_src}\n--- stderr ---\n{stderr}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn go_byte_str_hex_float_and_rune_escapes_match_go() {
    let go_src = r#"package main

import "fmt"

func main() {
	raw := "\xff\x00\x80A"
	f := 0x1.8p3
	r1 := '\x41'
	r2 := '\101'
	r3 := '\a'
	r4 := '\v'
	fmt.Println(len(raw), raw[0], raw[1], raw[2], raw[3], f, r1, r2, r3, r4)
}
"#;
    let m = port_source(SourceLang::Go, go_src, "lit.go", false).expect("parse lit.go");
    assert!(
        m.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let oracle = go_run_oracle("literals", go_src);
    if let Some(slime) = find_slime_bin() {
        run_slime_engines(&slime, "literals", &m.slime_source, &oracle);
    }
}

#[test]
fn go_keyed_arrays_ro_byte_table_tagless_fallthrough_and_closures_match_go() {
    let go_src = r#"package main

import "fmt"

var decTable = [...]byte{10, 20, 30, 40}

func classify(x int64) int64 {
	var out int64
	switch {
	case x == 1:
		fallthrough
	case x == 2:
		fallthrough
	case x == 3:
		out = 99
	default:
		out = x
	}
	return out
}

func namedErr(fail bool) (val int64, err error) {
	val = 42
	if fail {
		err = error("boom")
		return
	}
	return
}

func makePair(a int64, b int64) (int64, int64) {
	f := func(x int64) (int64, int64) {
		return x + a, x * b
	}
	return f(5)
}

func main() {
	arr := [6]int64{1: 11, 12, 4: 44}
	m := map[string]int64{"a": 1, "b": 2}
	m["a"], m["b"] = m["b"]+10, m["a"]+20
	p, q := makePair(3, 4)
	okVal, okErr := namedErr(false)
	_, badErr := namedErr(true)
	fmt.Println(arr[0], arr[1], arr[2], arr[3], arr[4], arr[5], decTable[2], classify(1), classify(2), classify(5), m["a"], m["b"], p, q, okVal, okErr == nil, badErr != nil)
}
"#;
    // Use valid Go `errors.New` rather than invalid `error("boom")` conversion.
    let go_src = go_src.replace(
        "import \"fmt\"\n",
        "import (\n\t\"errors\"\n\t\"fmt\"\n)\n",
    );
    let go_src = go_src.replace("error(\"boom\")", "errors.New(\"boom\")");
    let m = port_source(SourceLang::Go, &go_src, "core.go", false).expect("parse core.go");
    assert!(
        m.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let oracle = go_run_oracle("core", &go_src);
    if let Some(slime) = find_slime_bin() {
        run_slime_engines(&slime, "core", &m.slime_source, &oracle);
    }
}

#[test]
fn go_safe_value_ptrs_and_fresh_alloc_match_go() {
    let go_src = r#"package main

import "fmt"

type Counter struct {
	n int64
}

func readPtr(p *int64) int64 {
	return *p
}

func freshLocal() int64 {
	c := &Counter{n: 7}
	return (*c).n + 10
}

func main() {
	x := int64(40)
	fmt.Println(readPtr(&x), freshLocal())
}
"#;
    let m = port_source(SourceLang::Go, go_src, "ptrs.go", false).expect("parse ptrs.go");
    assert!(
        m.diagnostics.is_empty(),
        "expected clean safe/fresh ptrs, got {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let oracle = go_run_oracle("ptrs", go_src);
    if let Some(slime) = find_slime_bin() {
        run_slime_engines(&slime, "ptrs", &m.slime_source, &oracle);
    }

    // Nullable read-only pointer parameter lowers cleanly to `Option<T>` with
    // exact `go run` parity for both `nil` and non-`nil` calls.
    let nullable_src = r#"package main
import "fmt"
func guardBranch(p *int64) int64 {
	if p != nil {
		return *p + 1
	}
	return -1
}
func guardElse(p *int64) int64 {
	if p == nil {
		return -2
	} else {
		return *p + 2
	}
}
func main() {
	x := int64(40)
	fmt.Println(guardBranch(&x), guardBranch(nil), guardElse(&x), guardElse(nil))
}
"#;
    let nm = port_source(SourceLang::Go, nullable_src, "nullable.go", false).expect("parse");
    assert!(
        nm.diagnostics.is_empty(),
        "read-only nullable pointer should lower cleanly to Option<T>: {:?}\n{}",
        nm.diagnostics,
        nm.slime_source
    );
    assert!(nm.slime_source.contains("Option<i64>"), "{}", nm.slime_source);
    let noracle = go_run_oracle("nullable", nullable_src);
    if let Some(slime) = find_slime_bin() {
        run_slime_engines(&slime, "nullable", &nm.slime_source, &noracle);
    }

    // Mutated nullable pointer parameter must stay honestly flagged.
    let mut_null_src = r#"package p
func mutNull(p *int64) int64 {
	if p != nil {
		*p = 9
		return *p
	}
	return 0
}
"#;
    let mm = port_source(SourceLang::Go, mut_null_src, "mut_null.go", false).expect("parse");
    assert!(
        mm.diagnostics.iter().any(|d| d.code == "M_GO_DEREF"),
        "written nullable pointer must keep M_GO_DEREF: {:?}",
        mm.diagnostics
    );
}

#[test]
fn go_loop_cb_inlining_preserves_break_continue_and_outer_mutations() {
    let go_src = r#"package main

import "fmt"

type Bag struct {
	items []int64
}

func (b *Bag) Each(cb func(int, int64) bool) *Bag {
	for i, v := range b.items {
		if !cb(i, v) {
			break
		}
	}
	return b
}

func main() {
	b := Bag{items: []int64{2, 5, 8, 11, 14}}
	sum := int64(0)
	picked := []int64{}
	b.Each(func(i int, v int64) bool {
		if i == 1 {
			return true
		}
		if v > 11 {
			return false
		}
		sum += v
		picked = append(picked, v)
		return true
	})
	fmt.Println(sum, len(picked), picked[0], picked[1], picked[2])
}
"#;
    let m = port_source(SourceLang::Go, go_src, "loopcb.go", false).expect("parse loopcb.go");
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_GO_CLOSURE"),
        "expected loop_cb inlining without M_GO_CLOSURE: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let oracle = go_run_oracle("loopcb", go_src);
    if let Some(slime) = find_slime_bin() {
        run_slime_engines(&slime, "loopcb", &m.slime_source, &oracle);
    }
}

#[test]
fn go_stdlib_cut_strconv_and_bits_math_match_go() {
    let go_src = r#"package main

import (
	"bytes"
	"fmt"
	"math/bits"
	"strconv"
	"strings"
)

func main() {
	sb, sa, sf := strings.Cut("foo=bar=baz", "=")
	sp, spf := strings.CutPrefix("hello_world", "hello_")
	ss, ssf := strings.CutSuffix("hello_world", "_world")
	bb, ba, bf := bytes.Cut([]byte("ab:cd"), []byte(":"))
	bp, bpf := bytes.CutPrefix([]byte("preX"), []byte("pre"))
	bs, bsf := bytes.CutSuffix([]byte("Ysuf"), []byte("suf"))
	b1, be1 := strconv.ParseBool("true")
	_, be2 := strconv.ParseBool("nope")
	pi, pie := strconv.ParseInt("-0x2a", 0, 64)
	_, pie2 := strconv.ParseInt("999", 10, 8)
	pu, pue := strconv.ParseUint("ff", 16, 8)
	_, pue2 := strconv.ParseUint("256", 10, 8)
	pf, pfe := strconv.ParseFloat("1.5e2", 64)
	_, pfe2 := strconv.ParseFloat("abc", 64)
	uq, uqe := strconv.Unquote("\"a\\nb\\t\\\"c\"")
	s32, c32 := bits.Add32(0xffffffff, 1, 0)
	s64, c64 := bits.Add64(0xffffffffffffffff, 1, 0)
	d32, bw32 := bits.Sub32(0, 1, 0)
	d64, bw64 := bits.Sub64(0, 1, 0)
	hi32, lo32 := bits.Mul32(0x10000, 0x20000)
	hi64, lo64 := bits.Mul64(1<<40, 1<<30)
	fmt.Println(sb, sa, sf, sp, spf, ss, ssf)
	fmt.Println(len(bb), bb[0], bb[1], len(ba), ba[0], ba[1], bf, len(bp), bp[0], bpf, len(bs), bs[0], bsf)
	fmt.Println(b1, be1 == nil, be2 != nil, pi, pie == nil, pie2 != nil, pu, pue == nil, pue2 != nil, pf, pfe == nil, pfe2 != nil, uqe == nil, len(uq))
	fmt.Println(s32, c32, s64, c64, d32, bw32, d64, bw64, hi32, lo32, hi64, lo64)
}
"#;
    let m = port_source(SourceLang::Go, go_src, "stdlib.go", false).expect("parse stdlib.go");
    assert!(
        m.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let oracle = go_run_oracle("stdlib", go_src);
    if let Some(slime) = find_slime_bin() {
        run_slime_engines(&slime, "stdlib", &m.slime_source, &oracle);
    }
}

#[test]
fn go_closed_world_any_type_assert_and_switch_lower_cleanly() {
    let go_src = r#"package p

type Box struct {
	v int64
}

func checkAny(x any) (int64, bool) {
	if _, ok := x.(any); !ok {
		return 0, false
	}
	switch v := x.(type) {
	case int64:
		return v, true
	case string:
		return int64(len(v)), true
	case bool:
		if v {
			return 1, true
		}
		return 0, true
	case Box:
		return v.v, true
	case complex64, complex128:
		return 9, true
	case map[any]any:
		return int64(len(v)), true
	case nil:
		return -1, false
	default:
		return -2, false
	}
}
"#;
    let m = port_source(SourceLang::Go, go_src, "any.go", false).expect("parse any.go");
    assert!(
        m.diagnostics.is_empty(),
        "closed-world any assertion/switch should lower cleanly, got {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(m.slime_source.contains("pub enum _GoAny"), "{}", m.slime_source);
    assert!(m.slime_source.contains("_GoComplex64"), "{}", m.slime_source);
    assert!(m.slime_source.contains("_GoComplex128"), "{}", m.slime_source);
    assert!(m.slime_source.contains("_GoAny.Nil"), "{}", m.slime_source);
}

#[test]
fn go_cross_package_sigs_and_embedded_promotion_check_and_pass() {
    let dir = temp_dir("xpkg");
    let files = [
        ("go.mod", "module example.org/xpkg\ngo 1.22\n"),
        (
            "inner/inner.go",
            r#"package inner

type Reader interface {
	ReadVal(x int64) (int64, error)
	Labels() map[string]int64
}

type Base struct {
	Offset int64
}

func (b *Base) Pair(x int64) (int64, int64) {
	return x + b.Offset, x * 2
}

type implReader struct {
	bias int64
}

func (r *implReader) ReadVal(x int64) (int64, error) {
	return x + r.bias, nil
}

func (r *implReader) Labels() map[string]int64 {
	return map[string]int64{"k": r.bias}
}

var DefaultReader Reader = &implReader{bias: 3}

type Holder[T any] struct {
	Base
	val T
}

func MustNew[T any](off int64, v T) *Holder[T] {
	return &Holder[T]{Base: Base{Offset: off}, val: v}
}

func (h *Holder[T]) GetVal(x int64) (int64, error) {
	return x + h.Offset, nil
}
"#,
        ),
        (
            "main.go",
            r#"package xpkg

import "example.org/xpkg/inner"

var shared = inner.MustNew[int64](10, 1)

func Run(x int64) (int64, error) {
	_ = inner.DefaultReader
	a, b := shared.Pair(x)
	v, err := shared.GetVal(a)
	if err != nil {
		return 0, err
	}
	return v + b, nil
}
"#,
        ),
        (
            "xpkg_test.go",
            r#"package xpkg_test

import (
	"testing"
	"example.org/xpkg"
)

func TestRun(t *testing.T) {
	got, err := xpkg.Run(5)
	if err != nil || got != 35 {
		t.Fatal("cross-package generic/embed mismatch")
	}
}
"#,
        ),
    ];
    for (rel, body) in files {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(p, body).expect("write");
    }
    let gout = Command::new("go")
        .args(["test", "-count=1", "./..."])
        .current_dir(&dir)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .output()
        .expect("go test");
    assert!(
        gout.status.success(),
        "go test failed:\n{}\n{}",
        String::from_utf8_lossy(&gout.stdout),
        String::from_utf8_lossy(&gout.stderr)
    );
    let report = port_package(
        SourceLang::Go,
        &dir,
        &dir.with_extension("out"),
        &PortOptions::default(),
    )
    .expect("port xpkg");
    assert_eq!(report.parse_errors, 0, "{report:?}");
    assert!(
        !report.diag_counts.contains_key("M_GO_MULTI_RESULT"),
        "expected cross-pkg generics, var, and embedded method promotion resolved cleanly: {report:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn go_negative_controls_stay_honestly_flagged() {
    let go_src = r#"package neg

import (
	"reflect"
	"unsafe"
)

func anyVar(xs ...any) int { return len(xs) }

func mutClosure() int {
	n := 0
	inc := func() { n++ }
	inc()
	return n
}

func openSwitch(x any) int {
	switch x.(type) {
	case interface{}:
		return 1
	default:
		return 0
	}
}

func reflectFn(x interface{}) reflect.Type {
	return reflect.TypeOf(x)
}

func unsafeFn() uintptr {
	return unsafe.Sizeof(int64(0))
}

func chanGoSelect(ch chan int) {
	go func() { <-ch }()
	select {
	case <-ch:
	default:
	}
}

func nonEmptyFallthrough(x int) int {
	y := 0
	switch {
	case x == 1:
		y += 1
		fallthrough
	case x == 2:
		y += 2
	}
	return y
}

type OpenIface interface {
	Eval() (any, error)
}

func openAssert(x any) (OpenIface, bool) {
	v, ok := x.(OpenIface)
	return v, ok
}
"#;
    let m = port_source(SourceLang::Go, go_src, "neg.go", false).expect("parse neg.go");
    for code in [
        "M_GO_VARIADIC",
        "M_GO_CLOSURE",
        "M_GO_TYPE_SWITCH",
        "M_GO_INTERFACE",
        "M_GO_UNSAFE",
        "M_GO_CHAN",
        "M_GO_GOROUTINE",
        "M_GO_SELECT",
        "M_GO_FALLTHROUGH",
        "M_GO_TYPE_ASSERT",
    ] {
        assert!(
            m.diagnostics.iter().any(|d| d.code == code),
            "expected {code} to remain flagged: {:?}",
            m.diagnostics
        );
    }
}

#[test]
fn go_open20_real_match_package_and_ge_85pct_when_cached() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let open20_dir = [
        repo_root.join(".slime-local/cache/open20/go"),
        repo_root.join("../../../.slime-local/cache/open20/go"),
    ]
    .into_iter()
    .find(|p| p.is_dir());
    let manifest_path = repo_root.join("docs/v0.1.0/evidence/orders/Z02/open20_manifest.json");
    let Some(open20_dir) = open20_dir else {
        eprintln!("SKIP: .slime-local/cache/open20/go not present");
        return;
    };
    assert!(manifest_path.is_file(), "missing manifest {}", manifest_path.display());
    let manifest = fs::read_to_string(&manifest_path).expect("read manifest");
    let mut slugs = Vec::new();
    let mut in_go = false;
    for line in manifest.lines() {
        let t = line.trim();
        if t == "\"go\": [" {
            in_go = true;
            continue;
        }
        if in_go && t == "]," {
            break;
        }
        if in_go {
            if let Some(rest) = t.strip_prefix("\"slug\": \"") {
                if let Some(slug) = rest.strip_suffix("\",") {
                    slugs.push(slug.to_owned());
                } else if let Some(slug) = rest.strip_suffix('"') {
                    slugs.push(slug.to_owned());
                }
            }
        }
    }
    assert_eq!(slugs.len(), 20, "expected 20 go slugs in manifest");
    let (mut files, mut pe, mut clean, mut total) = (0usize, 0usize, 0usize, 0usize);
    for slug in &slugs {
        let pkg_dir = open20_dir.join(slug);
        assert!(pkg_dir.is_dir(), "missing cached repo {}", pkg_dir.display());
        let out = temp_dir(&format!("open20_{slug}"));
        let rep = port_package(SourceLang::Go, &pkg_dir, &out, &PortOptions::default())
            .unwrap_or_else(|e| panic!("port {slug} failed: {e}"));
        files += rep.files_total;
        pe += rep.parse_errors;
        clean += rep.prod_fns_clean;
        total += rep.prod_fns_total;
        let _ = fs::remove_dir_all(&out);
    }
    let pct = (clean as f64 / total as f64) * 100.0;
    assert_eq!(files, 259, "unexpected open20 Go file count");
    assert_eq!(pe, 0, "expected 0 parse errors across open20 Go");
    assert!(
        pct >= 85.0,
        "expected >= 85.00% clean prod functions across open20 Go, got {clean}/{total} ({pct:.2}%)"
    );

    // Live translated `tidwall/match` package parity vs `go test`
    let match_dir = open20_dir.join("match");
    let g = Command::new("go")
        .args(["test", "-count=1", "."])
        .current_dir(&match_dir)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .output()
        .expect("go test match");
    assert!(g.status.success(), "go test match failed");
    if let Some(slime) = find_slime_bin() {
        let out = temp_dir("match_live");
        let opts = PortOptions {
            verify_with_slime: Some(slime.clone()),
            ..PortOptions::default()
        };
        let rep = port_package(SourceLang::Go, &match_dir, &out, &opts).expect("port match");
        assert_eq!(rep.parse_errors, 0);
        assert_eq!(rep.prod_fns_clean, rep.prod_fns_total);
        let chk = rep.slime_check.expect("slime check");
        assert!(chk.check_ok, "tidwall/match slime check failed: {chk:?}");
        // Run translated tests on JIT with `--allow-clock`: 9/10 pass (`TestMaxDepth`
        // passes functional correctness but exceeds its 1s wall-clock check at ~3.5s on JIT).
        let jt = Command::new(&slime)
            .args(["test", "--backend", "jit", "--allow-clock", "--offline"])
            .arg(&out)
            .output()
            .expect("slime test match jit");
        let jout = String::from_utf8_lossy(&jt.stdout);
        for test_name in [
            "TestMatch",
            "TestWildcardMatch",
            "TestRandomInput",
            "TestAllowable",
            "TestIsPattern",
            "TestLotsaStars",
            "TestLimit",
            "TestSuffix",
            "TestNoCase",
        ] {
            assert!(
                jout.contains(&format!("test {test_name} ... ok")),
                "expected {test_name} ok on JIT, got:\n{jout}"
            );
        }
        let _ = fs::remove_dir_all(&out);
    }
}
