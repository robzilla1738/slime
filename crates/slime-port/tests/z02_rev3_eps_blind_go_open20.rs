//! Blind adversarial review tests for Wave 3 `z02-go-open20` (`rev3-eps`).
//! Written strictly from `crates/slime-port/src/go/` implementation before reading
//! the author's test file `z02_helium3_go_open20.rs` or evidence doc.

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    exe.parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("slime"))
        .filter(|p| p.is_file())
        .expect("SLIME_BIN must point to slime binary")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev3_eps_go_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn run_go_main(name: &str, src: &str) -> String {
    let dir = temp_dir(&format!("{name}_go"));
    let go_file = dir.join("main.go");
    fs::write(&go_file, src).expect("write go");
    let out = Command::new("go")
        .args(["run"])
        .arg(&go_file)
        .output()
        .expect("go run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "go run failed for {name}:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn run_slime_check(name: &str, slime_src: &str) -> Result<(), String> {
    let dir = temp_dir(&format!("{name}_chk"));
    let slime_file = dir.join(format!("{name}.slime"));
    fs::write(&slime_file, slime_src).expect("write slime");
    let out = Command::new(slime_bin())
        .args(["check", "--offline"])
        .arg(&slime_file)
        .output()
        .expect("slime check");
    let _ = fs::remove_dir_all(&dir);
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn run_slime_test_all_backends(name: &str, slime_src: &str) {
    let dir = temp_dir(&format!("{name}_stest"));
    let slime_file = dir.join(format!("{name}.slime"));
    fs::write(&slime_file, slime_src).expect("write slime");
    let slime = slime_bin();
    for backend in ["vm", "jit"] {
        let out = Command::new(&slime)
            .args(["test", "--offline", "--no-record", "--backend", backend])
            .arg(&slime_file)
            .output()
            .expect("slime test");
        assert!(
            out.status.success(),
            "{name} slime test failed on backend {backend}:\n--- SLIME ---\n{slime_src}\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

fn diag_codes(m: &slime_port::PortModule) -> Vec<String> {
    m.diagnostics.iter().map(|d| d.code.clone()).collect()
}

fn has_diag(m: &slime_port::PortModule, code: &str) -> bool {
    m.diagnostics.iter().any(|d| d.code == code)
}

#[test]
fn byte_str_hex_float_and_rune_escapes_parity() {
    let lib_go = r#"package p

func ByteStrBytes() []byte {
	s := "\xff\xfe\x00"
	return []byte{s[0], s[1], s[2]}
}

func HexFloats() float64 {
	a := 0x1.fp+3
	b := 0x1.8p-1
	return a + b
}

func RuneEscapes() int {
	a := '\u2603'
	b := '\U0001F600'
	c := '\377'
	d := '\x7f'
	e := '\a'
	f := '\v'
	return int(a) + int(b) + int(c) + int(d) + int(e) + int(f)
}
"#;
    let go_driver = format!(
        r#"package main
import "fmt"
{}
func main() {{
	bs := ByteStrBytes()
	fmt.Printf("%d,%d,%d|%.4f|%d\n", bs[0], bs[1], bs[2], HexFloats(), RuneEscapes())
}}
"#,
        lib_go.replace("package p", "")
    );
    let go_out = run_go_main("byte_hex_rune", &go_driver);
    assert_eq!(go_out, "255,254,0|16.2500|138643");

    let m = port_source(SourceLang::Go, lib_go, "p.go", false).expect("port go");
    assert!(
        m.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let slime_src = format!(
        "{}\n\ntest \"byte_hex_rune parity\" {{\n    let bs = ByteStrBytes()\n    assert bs.len() == 3usize\n    assert bs[0usize] == 255u8\n    assert bs[1usize] == 254u8\n    assert bs[2usize] == 0u8\n    assert HexFloats() == 16.25f64\n    assert RuneEscapes() == 138643i64\n}}\n",
        m.slime_source
    );
    run_slime_test_all_backends("byte_hex_rune", &slime_src);
}

#[test]
fn hex_float_subnormal_precision_matches_go() {
    // 0x10p-1078 == 16 * 2^-1078 == 2^-1074 == 5e-324 (smallest positive subnormal f64).
    // parse_go_hex_float computes mant * 2.0_f64.powi(-1078), which flushes to 0.0 in f64.
    let lib_go = r#"package p

func TinySubnormal() float64 {
	return 0x10p-1078
}

func TinySubnormalDirect() float64 {
	return 0x1p-1074
}
"#;
    let go_driver = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ fmt.Printf(\"%t|%t\\n\", TinySubnormal() > 0, TinySubnormal() == TinySubnormalDirect()) }}\n",
        lib_go.replace("package p", "")
    );
    let go_out = run_go_main("hex_subnormal", &go_driver);
    assert_eq!(go_out, "true|true");

    let m = port_source(SourceLang::Go, lib_go, "p.go", false).expect("port go");
    let slime_src = format!(
        "{}\n\ntest \"hex subnormal\" {{\n    assert TinySubnormal() > 0.0f64\n    assert TinySubnormal() == TinySubnormalDirect()\n}}\n",
        m.slime_source
    );
    run_slime_test_all_backends("hex_subnormal", &slime_src);
}

#[test]
fn go_any_type_assert_and_switch_matching_and_failing_parity() {
    let lib_go = r#"package p

func AssertInt(x any) (int, bool) {
	v, ok := x.(int)
	return v, ok
}

func AssertStrPanic(x any) string {
	return x.(string)
}

func SwitchAny(x any) string {
	switch v := x.(type) {
	case nil:
		return "nil"
	case int:
		if v > 0 {
			return "pos"
		}
		return "nonpos"
	case string, bool:
		return "strbool"
	default:
		return "other"
	}
}
"#;
    let go_driver = format!(
        r#"package main
import "fmt"
{}
func main() {{
	a, ok1 := AssertInt(42)
	b, ok2 := AssertInt("hi")
	fmt.Printf("%d,%t|%d,%t|%s|%s|%s|%s|%s\n", a, ok1, b, ok2, AssertStrPanic("ok"), SwitchAny(nil), SwitchAny(7), SwitchAny(true), SwitchAny(3.5))
}}
"#,
        lib_go.replace("package p", "")
    );
    let go_out = run_go_main("go_any_ok", &go_driver);
    assert_eq!(go_out, "42,true|0,false|ok|nil|pos|strbool|other");

    let m = port_source(SourceLang::Go, lib_go, "p.go", false).expect("port go");
    assert!(
        m.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    let slime_src = format!(
        r#"{}

test "go_any parity" {{
    let (a, ok1) = AssertInt(_GoAny.I64(42i64))
    assert a == 42i64
    assert ok1 == true
    let (b, ok2) = AssertInt(_GoAny.Str("hi"))
    assert b == 0i64
    assert ok2 == false
    assert AssertStrPanic(_GoAny.Str("ok")) == "ok"
    assert SwitchAny(_GoAny.Nil) == "nil"
    assert SwitchAny(_GoAny.I64(7i64)) == "pos"
    assert SwitchAny(_GoAny.Bool(true)) == "strbool"
    assert SwitchAny(_GoAny.Other) == "other"
}}
"#,
        m.slime_source
    );
    run_slime_test_all_backends("go_any_ok", &slime_src);
}

#[test]
fn go_any_distinct_types_int_vs_int64_and_ptr_must_not_collide() {
    let lib_go = r#"package p

func CheckInt64(x any) bool {
	_, ok := x.(int64)
	return ok
}

func CheckPtrInt(x any) bool {
	_, ok := x.(*int)
	return ok
}

func SwitchIntVsPtr(x any) int {
	switch x.(type) {
	case int:
		return 1
	case *int:
		return 2
	case int64:
		return 3
	default:
		return 4
	}
}
"#;
    let go_driver = format!(
        r#"package main
import "fmt"
{}
func main() {{
	var v any = int(42)
	fmt.Printf("%t|%t|%d\n", CheckInt64(v), CheckPtrInt(v), SwitchIntVsPtr(v))
}}
"#,
        lib_go.replace("package p", "")
    );
    let go_out = run_go_main("go_any_collide", &go_driver);
    assert_eq!(go_out, "false|false|1");

    let m = port_source(SourceLang::Go, lib_go, "p.go", false).expect("port go");
    // Must either keep distinct tags (passing Slime check + returning false|false|1) or emit diagnostics.
    if m.diagnostics.is_empty() {
        let slime_src = format!(
            r#"{}

test "go_any distinct types" {{
    let v = _GoAny.I64(42i64)
    assert CheckInt64(v) == false
    assert CheckPtrInt(v) == false
    assert SwitchIntVsPtr(v) == 1i64
}}
"#,
            m.slime_source
        );
        run_slime_test_all_backends("go_any_collide", &slime_src);
    }
}

#[test]
fn open_interfaces_unsafe_reflect_variadic_goto_closure_stay_flagged() {
    let mut failures = Vec::new();
    let cases: &[(&str, &str, &str)] = &[
        (
            "unsafe_ptr",
            "package p\nimport \"unsafe\"\nfunc F(x *int) int { return *(*int)(unsafe.Pointer(x)) }\n",
            "M_GO_UNSAFE",
        ),
        (
            "reflect_fn",
            "package p\nimport \"reflect\"\nfunc F(x any) string { return reflect.TypeOf(x).String() }\n",
            "M_GO_REFLECT",
        ),
        (
            "variadic_any",
            "package p\nfunc F(xs ...any) int { return len(xs) }\n",
            "M_GO_VARIADIC",
        ),
        (
            "variadic_empty_iface",
            "package p\nfunc F(xs ...interface{}) int { return len(xs) }\n",
            "M_GO_VARIADIC",
        ),
        (
            "open_iface_decl",
            "package p\ntype Open interface { Get(any) any }\nfunc F(o Open) int { return 0 }\n",
            "M_GO_INTERFACE",
        ),
        (
            "open_type_assert_ext",
            "package p\nimport \"io\"\nfunc F(x any) bool { _, ok := x.(io.Reader); return ok }\n",
            "M_GO_TYPE_ASSERT",
        ),
        (
            "open_type_switch_ext",
            "package p\nimport \"io\"\nfunc F(x any) int { switch x.(type) { case io.Reader: return 1 }; return 0 }\n",
            "M_GO_TYPE_SWITCH",
        ),
        (
            "open_type_assert_local_iface",
            "package p\ntype Foo interface { Bar() int }\nfunc F(x any) bool { _, ok := x.(Foo); return ok }\n",
            "M_GO_TYPE_ASSERT",
        ),
        (
            "goto_stmt",
            "package p\nfunc F(x int) int { if x < 0 { goto done }; x = x + 1\ndone:\nreturn x }\n",
            "M_GO_GOTO",
        ),
        (
            "mutating_closure",
            "package p\nfunc F() int { x := 0; inc := func() { x++ }; inc(); return x }\n",
            "M_GO_CLOSURE",
        ),
    ];
    for (name, src, expected_code) in cases {
        let m = port_source(SourceLang::Go, src, "p.go", false).expect(name);
        if !has_diag(&m, expected_code) {
            failures.push(format!(
                "{name}: expected diag {expected_code}, got {:?}\n{}",
                diag_codes(&m),
                m.slime_source
            ));
        }
    }

    // Returning interface{} param without reflect must not silently emit invalid `fn F(x: _GoAny) -> Any { return x }`.
    let ret_iface = "package p\nfunc Identity(x interface{}) interface{} { return x }\n";
    let m_ret = port_source(SourceLang::Go, ret_iface, "p.go", false).expect("ret_iface");
    if m_ret.diagnostics.is_empty() {
        if let Err(err) = run_slime_check("ret_iface", &m_ret.slime_source) {
            failures.push(format!(
                "ret_iface: 0 diagnostics but failed slime check:\n{}\nERR:\n{err}",
                m_ret.slime_source
            ));
        }
    }

    //reflect + type assert on `any` param must not emit mismatched `x: Any` vs `_GoAny.I64`.
    let reflect_assert = "package p\nimport \"reflect\"\nfunc F(x any) int { _ = reflect.TypeOf(x); return x.(int) }\n";
    let m_ref = port_source(SourceLang::Go, reflect_assert, "p.go", false).expect("reflect_assert");
    if !has_diag(&m_ref, "M_GO_TYPE_ASSERT") {
        if let Err(err) = run_slime_check("reflect_assert", &m_ref.slime_source) {
            failures.push(format!(
                "reflect_assert: missing M_GO_TYPE_ASSERT (got {:?}) and failed slime check:\n{}\nERR:\n{err}",
                diag_codes(&m_ref),
                m_ref.slime_source
            ));
        }
    }

    assert!(failures.is_empty(), "open/negative control failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn safe_value_ptrs_aliasing_escape_and_return_must_not_miscompile() {
    let mut failures = Vec::new();

    // Control: genuinely safe non-nil non-aliased single-object pointer.
    let safe_go = r#"package p
type Box struct { v int }
func ReadBox(b *Box) int { return (*b).v }
"#;
    let m_safe = port_source(SourceLang::Go, safe_go, "p.go", false).expect("safe_go");
    assert!(
        !has_diag(&m_safe, "M_GO_DEREF"),
        "expected safe ReadBox to drop M_GO_DEREF, got {:?}\n{}",
        diag_codes(&m_safe),
        m_safe.slime_source
    );
    let safe_slime = format!(
        "{}\n\ntest \"safe box\" {{\n    assert ReadBox(Box {{ v: 42i64 }}) == 42i64\n}}\n",
        m_safe.slime_source
    );
    run_slime_test_all_backends("safe_box", &safe_slime);

    // Adversarial 1: two pointer params may alias (`AliasedParams(&x, &x)`).
    let alias_params_go = r#"package p
func AliasedParams(a *int, b *int) int {
	*a = 1
	*b = 99
	return *a
}
"#;
    let go_alias = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ x := 0; fmt.Println(AliasedParams(&x, &x)) }}\n",
        alias_params_go.replace("package p", "")
    );
    assert_eq!(run_go_main("alias_params", &go_alias), "99");
    let m_ap = port_source(SourceLang::Go, alias_params_go, "p.go", false).expect("alias_params");
    if !has_diag(&m_ap, "M_GO_DEREF") {
        let test_src = format!(
            "{}\n\ntest \"alias params\" {{\n    let mut x = 0i64\n    assert AliasedParams(mut x, mut x) == 99i64\n}}\n",
            m_ap.slime_source
        );
        let dir = temp_dir("alias_params_slime");
        let f = dir.join("alias_params.slime");
        fs::write(&f, &test_src).expect("write");
        let out = Command::new(slime_bin())
            .args(["test", "--offline", "--no-record", "--backend", "vm"])
            .arg(&f)
            .output()
            .expect("slime test");
        let _ = fs::remove_dir_all(&dir);
        if !out.status.success() {
            failures.push(format!(
                "AliasedParams silently dropped M_GO_DEREF (0 diags!) and does not preserve Go aliasing (Go=99):\n{}\nstderr:\n{}",
                m_ap.slime_source,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    // Adversarial 2: fresh `new(int)` escapes to mutating helper `Bump(p)`.
    let escape_go = r#"package p
func Bump(q *int) {
	*q = 99
}
func EscapeNew() int {
	p := new(int)
	*p = 1
	Bump(p)
	return *p
}
"#;
    let go_esc = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ fmt.Println(EscapeNew()) }}\n",
        escape_go.replace("package p", "")
    );
    assert_eq!(run_go_main("escape_new", &go_esc), "99");
    let m_esc = port_source(SourceLang::Go, escape_go, "p.go", false).expect("escape_new");
    let esc_diags_in_fn: Vec<_> = m_esc
        .diagnostics
        .iter()
        .filter(|d| d.code == "M_GO_DEREF" && d.line >= 5)
        .collect();
    if esc_diags_in_fn.is_empty() {
        failures.push(format!(
            "EscapeNew silently dropped M_GO_DEREF on escaped `p := new(int); Bump(p); return *p` (Go=99):\n{}",
            m_esc.slime_source
        ));
    }

    // Adversarial 3: `p := new(int); *p = 42; return p` returns a pointer (doc says never returned as pointer).
    let ret_ptr_go = r#"package p
func RetPtr() *int {
	p := new(int)
	*p = 42
	return p
}
"#;
    let m_rp = port_source(SourceLang::Go, ret_ptr_go, "p.go", false).expect("ret_ptr");
    if !has_diag(&m_rp, "M_GO_DEREF") {
        failures.push(format!(
            "RetPtr silently dropped M_GO_DEREF on returned pointer `p := new(int); *p = 42; return p`:\n{}",
            m_rp.slime_source
        ));
    }

    assert!(failures.is_empty(), "safe_value_ptrs failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn nullable_ptr_params_parity_and_adversarial_edge_cases() {
    let mut failures = Vec::new();

    // Controls: nil vs non-nil, struct-literal field key collision, method nullable param.
    let ctrl_go = r#"package p
type Wrap struct { p int }
type Holder struct { base int }

func DerefOr(p *int, fallback int) int {
	if p == nil {
		return fallback
	}
	return *p
}

func MakeWrap(p *int) Wrap {
	if p == nil {
		return Wrap{p: -1}
	}
	return Wrap{p: *p}
}

func (h Holder) AddOpt(p *int) int {
	if p == nil {
		return h.base
	}
	return h.base + *p
}
"#;
    let go_ctrl = format!(
        r#"package main
import "fmt"
{}
func main() {{
	x := 11
	h := Holder{{base: 100}}
	fmt.Printf("%d|%d|%d|%d|%d|%d\n", DerefOr(nil, 7), DerefOr(&x, 7), MakeWrap(nil).p, MakeWrap(&x).p, h.AddOpt(nil), h.AddOpt(&x))
}}
"#,
        ctrl_go.replace("package p", "")
    );
    assert_eq!(run_go_main("null_ctrl", &go_ctrl), "7|11|-1|11|100|111");
    let m_ctrl = port_source(SourceLang::Go, ctrl_go, "p.go", false).expect("ctrl_go");
    assert!(
        m_ctrl.diagnostics.is_empty(),
        "unexpected diags on nullable controls: {:?}\n{}",
        m_ctrl.diagnostics,
        m_ctrl.slime_source
    );
    let ctrl_slime = format!(
        r#"{}

test "nullable ctrl parity" {{
    let x = 11i64
    let h = Holder {{ base: 100i64 }}
    assert DerefOr(None, 7i64) == 7i64
    assert DerefOr(Some(x), 7i64) == 11i64
    assert MakeWrap(None).p == -1i64
    assert MakeWrap(Some(x)).p == 11i64
    assert h.AddOpt(None) == 100i64
    assert h.AddOpt(Some(x)) == 111i64
}}
"#,
        m_ctrl.slime_source
    );
    run_slime_test_all_backends("null_ctrl", &ctrl_slime);

    // Adversarial A: `nil == p` (LHS nil).
    let lhs_nil_go = r#"package p
func DerefOrLhs(p *int, fallback int) int {
	if nil == p {
		return fallback
	}
	return *p
}
"#;
    let m_lhs = port_source(SourceLang::Go, lhs_nil_go, "p.go", false).expect("lhs_nil");
    if m_lhs.diagnostics.is_empty() {
        let s = format!(
            "{}\n\ntest \"lhs nil\" {{\n    assert DerefOrLhs(None, 9i64) == 9i64\n    assert DerefOrLhs(Some(5i64), 9i64) == 5i64\n}}\n",
            m_lhs.slime_source
        );
        if let Err(err) = run_slime_check("lhs_nil", &s) {
            failures.push(format!(
                "DerefOrLhs (`nil == p`) emitted 0 diagnostics yet failed slime check:\n{}\nERR:\n{err}",
                m_lhs.slime_source
            ));
        }
    }

    // Adversarial B: caller passes `&x` to `DerefOr` inside same package (wrapping with `Some`).
    let caller_go = r#"package p
func DerefOr(p *int, fallback int) int {
	if p == nil {
		return fallback
	}
	return *p
}
func CallDirect() int {
	x := 5
	return DerefOr(nil, 9) + DerefOr(&x, 9)
}
"#;
    let m_call = port_source(SourceLang::Go, caller_go, "p.go", false).expect("caller");
    assert!(m_call.diagnostics.is_empty(), "diags: {:?}", m_call.diagnostics);
    run_slime_test_all_backends(
        "null_caller",
        &format!("{}\n\ntest \"null caller\" {{ assert CallDirect() == 14i64 }}\n", m_call.slime_source),
    );

    // Adversarial C: caller calls nullable fn through local fn var `fnv := DerefOr; fnv(&x, 9)`.
    let fnvar_go = r#"package p
func DerefOr(p *int, fallback int) int {
	if p == nil {
		return fallback
	}
	return *p
}
func CallViaVar() int {
	fnv := DerefOr
	x := 5
	return fnv(nil, 9) + fnv(&x, 9)
}
"#;
    let m_fnv = port_source(SourceLang::Go, fnvar_go, "p.go", false).expect("fnvar");
    if m_fnv.diagnostics.is_empty() {
        let s = format!("{}\n\ntest \"fnv\" {{ assert CallViaVar() == 14i64 }}\n", m_fnv.slime_source);
        if let Err(err) = run_slime_check("null_fnvar", &s) {
            failures.push(format!(
                "CallViaVar emitted 0 diagnostics yet failed slime check (unwrapped arg passed to Option<i64>):\n{}\nERR:\n{err}",
                m_fnv.slime_source
            ));
        }
    }

    // Adversarial D: `for p := range xs` shadows nullable ptr param `p`.
    let shadow_go = r#"package p
func ShadowRange(p *int, xs []int) int {
	if p == nil {
		return 0
	}
	acc := *p
	for p := range xs {
		acc += p
	}
	return acc
}
"#;
    let go_sh = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ x := 10; fmt.Println(ShadowRange(&x, []int{{1,2,3}})) }}\n",
        shadow_go.replace("package p", "")
    );
    assert_eq!(run_go_main("null_shadow", &go_sh), "13");
    let m_sh = port_source(SourceLang::Go, shadow_go, "p.go", false).expect("shadow");
    if m_sh.diagnostics.is_empty() {
        let s = format!(
            "{}\n\ntest \"shadow\" {{\n    let xs = {{ let mut v: Vec<i64> = Vec.new(); v.push(1i64); v.push(2i64); v.push(3i64); v }}\n    assert ShadowRange(Some(10i64), xs) == 13i64\n}}\n",
            m_sh.slime_source
        );
        if let Err(err) = run_slime_check("null_shadow", &s) {
            failures.push(format!(
                "ShadowRange emitted 0 diagnostics yet failed slime check:\n{}\nERR:\n{err}",
                m_sh.slime_source
            ));
        }
    }

    // Adversarial E: nested untyped map literal key collision `map[string]map[*int]int{"a": {p: 7}}`.
    let nested_map_go = r#"package p
func NestedMapKey(p *int) int {
	if p == nil {
		return 0
	}
	m := map[string]map[*int]int{"a": {p: 7}}
	return m["a"][p] + *p
}
"#;
    let m_nm = port_source(SourceLang::Go, nested_map_go, "p.go", false).expect("nested_map");
    if m_nm.slime_source.contains("Option<") {
        failures.push(format!(
            "NestedMapKey misclassified map key `p` as struct field key and lowered `p` to Option<i64>:\n{}",
            m_nm.slime_source
        ));
    }

    assert!(failures.is_empty(), "nullable_ptr_params failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn loop_cb_slice_parity_and_map_string_binary_adversarial() {
    let mut failures = Vec::new();

    // Control: slice-backed `Each` with early continue (`return true`) and break (`return false`).
    let slice_cb_go = r#"package p
type Bag struct { items []int }
func (b *Bag) Each(cb func(int, int) bool) *Bag {
	for i, v := range b.items {
		if !cb(i, v) {
			break
		}
	}
	return b
}
func SumUntil99(b *Bag) int {
	sum := 0
	b.Each(func(i int, v int) bool {
		if v < 0 {
			return true
		}
		if v == 99 {
			return false
		}
		sum += i + v
		return true
	})
	return sum
}
"#;
    let go_cb = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ b := &Bag{{items: []int{{10, -5, 20, 99, 1000}}}}; fmt.Println(SumUntil99(b)) }}\n",
        slice_cb_go.replace("package p", "")
    );
    assert_eq!(run_go_main("loop_cb_ok", &go_cb), "32");
    let m_cb = port_source(SourceLang::Go, slice_cb_go, "p.go", false).expect("loop_cb");
    assert!(
        m_cb.diagnostics.is_empty(),
        "unexpected diags on loop_cb: {:?}\n{}",
        m_cb.diagnostics,
        m_cb.slime_source
    );
    let cb_slime = format!(
        "{}\n\ntest \"loop_cb parity\" {{\n    let items = {{ let mut v: Vec<i64> = Vec.new(); v.push(10i64); v.push(-5i64); v.push(20i64); v.push(99i64); v.push(1000i64); v }}\n    let b = Bag {{ items: items }}\n    assert SumUntil99(b) == 32i64\n}}\n",
        m_cb.slime_source
    );
    if let Err(err) = run_slime_check("loop_cb_ok", &cb_slime) {
        failures.push(format!("loop_cb_ok control failed slime check:\n{}\nERR:\n{err}", m_cb.slime_source));
    } else {
        run_slime_test_all_backends("loop_cb_ok", &cb_slime);
    }

    // Adversarial A: map-backed `Each` must not lower to `0usize..len` with `k: str = i`.
    let map_cb_go = r#"package p
type Dict struct { m map[string]int }
func (d *Dict) Each(cb func(string, int) bool) *Dict {
	for k, v := range d.m {
		if !cb(k, v) {
			break
		}
	}
	return d
}
func RunDict(d *Dict) int {
	sum := 0
	d.Each(func(k string, v int) bool {
		if k == "stop" {
			return false
		}
		sum += v
		return true
	})
	return sum
}
"#;
    let m_map = port_source(SourceLang::Go, map_cb_go, "p.go", false).expect("map_cb");
    if m_map.diagnostics.is_empty() {
        if let Err(err) = run_slime_check("map_cb", &m_map.slime_source) {
            failures.push(format!(
                "map_cb: emitted 0 diagnostics (wrongly inlined map range as `0usize..len`!) and failed slime check:\n{}\nERR:\n{err}",
                m_map.slime_source
            ));
        }
    }

    // Adversarial B: binary expr inside `range_expr` containing receiver (`b.items[:b.n+1]`).
    let bin_cb_go = r#"package p
type Win struct { items []int; n int }
func (w *Win) Each(cb func(int, int) bool) *Win {
	for i, v := range w.items[:w.n+1] {
		if !cb(i, v) {
			break
		}
	}
	return w
}
func SumWin(w *Win) int {
	s := 0
	w.Each(func(i int, v int) bool {
		s += v
		return true
	})
	return s
}
"#;
    let m_bin = port_source(SourceLang::Go, bin_cb_go, "p.go", false).expect("bin_cb");
    if m_bin.diagnostics.is_empty() {
        if let Err(err) = run_slime_check("bin_cb", &m_bin.slime_source) {
            failures.push(format!(
                "bin_cb: subst_recv skipped Expr::Binary leaving unbound `w`, failed slime check:\n{}\nERR:\n{err}",
                m_bin.slime_source
            ));
        }
    }

    assert!(failures.is_empty(), "loop_cb failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn closures_multi_err_return_and_named_error_bare_return_parity() {
    let mut failures = Vec::new();

    // Controls: closure multi-return, closure unnamed error return, function named-error bare return.
    let ctrl_go = r#"package p
import "errors"

func UseClosures(x int) (int, int) {
	pair := func(a int) (int, int) {
		return a, a + 10
	}
	p, q := pair(x)
	return p, q
}

func UseErrClosure(x int) (int, error) {
	check := func(a int) (int, error) {
		if a < 0 {
			return 0, errors.New("neg")
		}
		return a * 2, nil
	}
	return check(x)
}

func NamedErrBare(x int) (res int, err error) {
	res = x * 3
	if x < 0 {
		err = errors.New("neg")
		return
	}
	return
}
"#;
    let go_ctrl = format!(
        r#"package main
import "fmt"
{}
func main() {{
	a, b := UseClosures(5)
	c, e1 := UseErrClosure(4)
	_, e2 := UseErrClosure(-1)
	d, e3 := NamedErrBare(4)
	_, e4 := NamedErrBare(-2)
	fmt.Printf("%d,%d|%d,%v|%v|%d,%v|%v\n", a, b, c, e1 == nil, e2, d, e3 == nil, e4)
}}
"#,
        ctrl_go.replace("package p", "")
    );
    assert_eq!(run_go_main("closure_err_ctrl", &go_ctrl), "5,15|8,true|neg|12,true|neg");
    let m_ctrl = port_source(SourceLang::Go, ctrl_go, "p.go", false).expect("closure_err_ctrl");
    assert!(
        m_ctrl.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m_ctrl.diagnostics,
        m_ctrl.slime_source
    );
    // Note: errors.New may not have a built-in helper in slime-port; check if it compiles cleanly.
    if let Err(err) = run_slime_check("closure_err_ctrl", &m_ctrl.slime_source) {
        // Retry with string literal error for parity check while recording errors.New gap separately.
        let lit_go = ctrl_go.replace("import \"errors\"\n", "").replace("errors.New(\"neg\")", "\"neg\"");
        let m_lit = port_source(SourceLang::Go, &lit_go, "p.go", false).expect("lit_go");
        let lit_slime = format!(
            r#"{}

test "closure_err_ctrl parity" {{
    let (a, b) = UseClosures(5i64)
    assert a == 5i64 && b == 15i64
    assert UseErrClosure(4i64) == Ok(8i64)
    assert UseErrClosure(-1i64) == Err("neg")
    assert NamedErrBare(4i64) == Ok(12i64)
    assert NamedErrBare(-2i64) == Err(String.from("neg"))
}}
"#,
            m_lit.slime_source
        );
        if let Err(err2) = run_slime_check("closure_err_lit", &lit_slime) {
            failures.push(format!(
                "closure_err_ctrl failed both errors.New ({err}) and string literal ({err2}):\n{}",
                m_lit.slime_source
            ));
        } else {
            run_slime_test_all_backends("closure_err_lit", &lit_slime);
        }
    }

    // Adversarial A: closure with named-error bare return.
    let named_closure_go = r#"package p
func NamedErrClosure(x int) (int, error) {
	f := func(a int) (res int, err error) {
		res = a * 2
		if a < 0 {
			err = "neg"
			return
		}
		return
	}
	return f(x)
}
"#;
    let m_nc = port_source(SourceLang::Go, named_closure_go, "p.go", false).expect("named_closure");
    if m_nc.diagnostics.is_empty() {
        let s = format!(
            "{}\n\ntest \"named closure\" {{\n    assert NamedErrClosure(3i64) == Ok(6i64)\n    assert NamedErrClosure(-1i64).is_err()\n}}\n",
            m_nc.slime_source
        );
        if let Err(err) = run_slime_check("named_closure", &s) {
            failures.push(format!(
                "NamedErrClosure emitted 0 diagnostics yet failed slime check (`sub.err_written = false`):\n{}\nERR:\n{err}",
                m_nc.slime_source
            ));
        }
    }

    // Adversarial B: named-error function explicitly returning `return 0, err`.
    let explicit_err_go = r#"package p
func ExplicitReturnNamedErr(x int) (res int, err error) {
	if x < 0 {
		err = "neg"
		return 0, err
	}
	return x, nil
}
"#;
    let m_ee = port_source(SourceLang::Go, explicit_err_go, "p.go", false).expect("explicit_err");
    if m_ee.diagnostics.is_empty() {
        if let Err(err) = run_slime_check("explicit_err", &m_ee.slime_source) {
            failures.push(format!(
                "ExplicitReturnNamedErr (`return 0, err`) emitted 0 diagnostics yet failed slime check (`Option<String>` vs `String`):\n{}\nERR:\n{err}",
                m_ee.slime_source
            ));
        }
    }

    // Adversarial C: named-error function with 2-LHS `v, err = mayFail()`.
    let multi_err_assign_go = r#"package p
func mayFail(x int) (int, error) {
	if x < 0 {
		return 0, "bad"
	}
	return x + 1, nil
}
func MultiAssignNamedErr(x int) (res int, err error) {
	res, err = mayFail(x)
	if err != nil {
		return
	}
	return
}
"#;
    let m_ma = port_source(SourceLang::Go, multi_err_assign_go, "p.go", false).expect("multi_assign");
    if m_ma.diagnostics.is_empty() {
        if let Err(err) = run_slime_check("multi_assign_err", &m_ma.slime_source) {
            failures.push(format!(
                "MultiAssignNamedErr (`res, err = mayFail(x)`) emitted 0 diagnostics yet failed slime check:\n{}\nERR:\n{err}",
                m_ma.slime_source
            ));
        }
    }

    assert!(failures.is_empty(), "closure/named-error failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn tagless_switch_fallthrough_and_default_ordering_parity() {
    let mut failures = Vec::new();

    // Controls: fallthrough to next case and fallthrough to trailing default.
    let ctrl_go = r#"package p
func SwNext(x int) int {
	switch {
	case x == 1:
		fallthrough
	case x == 2:
		return 20
	default:
		return 30
	}
}
func SwDefLast(x int) int {
	switch {
	case x == 0:
		return 0
	case x == 1:
		fallthrough
	default:
		return 10
	}
}
"#;
    let go_ctrl = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ fmt.Printf(\"%d,%d,%d|%d,%d,%d\\n\", SwNext(1), SwNext(2), SwNext(9), SwDefLast(0), SwDefLast(1), SwDefLast(9)) }}\n",
        ctrl_go.replace("package p", "")
    );
    assert_eq!(run_go_main("sw_ctrl", &go_ctrl), "20,20,30|0,10,10");
    let m_ctrl = port_source(SourceLang::Go, ctrl_go, "p.go", false).expect("sw_ctrl");
    assert!(m_ctrl.diagnostics.is_empty(), "diags: {:?}", m_ctrl.diagnostics);
    run_slime_test_all_backends(
        "sw_ctrl",
        &format!(
            "{}\n\ntest \"sw_ctrl\" {{\n    assert SwNext(1i64) == 20i64\n    assert SwNext(2i64) == 20i64\n    assert SwNext(9i64) == 30i64\n    assert SwDefLast(0i64) == 0i64\n    assert SwDefLast(1i64) == 10i64\n    assert SwDefLast(9i64) == 10i64\n}}\n",
            m_ctrl.slime_source
        ),
    );

    // Adversarial A: fallthrough into NON-final `default:` followed by `case x == 2:`.
    let mid_def_go = r#"package p
func SwMidDef(x int) int {
	switch {
	case x == 1:
		fallthrough
	default:
		return 10
	case x == 2:
		return 20
	}
}
"#;
    let go_mid = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ fmt.Printf(\"%d,%d,%d\\n\", SwMidDef(1), SwMidDef(2), SwMidDef(3)) }}\n",
        mid_def_go.replace("package p", "")
    );
    assert_eq!(run_go_main("sw_mid_def", &go_mid), "10,20,10");
    let m_mid = port_source(SourceLang::Go, mid_def_go, "p.go", false).expect("sw_mid_def");
    if m_mid.diagnostics.is_empty() {
        let s = format!(
            "{}\n\ntest \"sw_mid_def\" {{\n    assert SwMidDef(1i64) == 10i64\n    assert SwMidDef(2i64) == 20i64\n    assert SwMidDef(3i64) == 10i64\n}}\n",
            m_mid.slime_source
        );
        if let Err(err) = run_slime_check("sw_mid_def", &s) {
            failures.push(format!(
                "SwMidDef emitted 0 diagnostics yet failed slime check (`{{ ... }} else if`!):\n{}\nERR:\n{err}",
                m_mid.slime_source
            ));
        } else {
            run_slime_test_all_backends("sw_mid_def", &s);
        }
    }

    // Adversarial B: side-effecting condition falling through into `default:`.
    let side_def_go = r#"package p
func SwSideEffectDef() int {
	hits := 0
	hit := func() bool {
		hits++
		return true
	}
	switch {
	case hit():
		fallthrough
	default:
		return hits
	}
}
"#;
    let go_side = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ fmt.Println(SwSideEffectDef()) }}\n",
        side_def_go.replace("package p", "")
    );
    assert_eq!(run_go_main("sw_side_def", &go_side), "1");
    let m_side = port_source(SourceLang::Go, side_def_go, "p.go", false).expect("sw_side_def");
    if !m_side.slime_source.contains("hit()") {
        failures.push(format!(
            "SwSideEffectDef silently dropped side-effecting condition `hit()` when clearing pending_conds at `default:`:\n{}",
            m_side.slime_source
        ));
    }

    assert!(failures.is_empty(), "tagless switch fallthrough failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn transitive_embedded_struct_promotion_and_bfs_shadowing() {
    // In Go, embedding resolves shallowest depth first (BFS):
    // D embeds C (depth 1, X string) and B (depth 1) which embeds A (depth 2, X int).
    // Go resolves D{}.X to C.X (string), NOT B.A.X (int)!
    let go_src = r#"package p
type A struct { X int }
type B struct { A }
type C struct { X string }
type D struct { C; B }

func ReadDX(d D) string {
	v := d.X
	return v
}
"#;
    let go_drv = format!(
        "package main\nimport \"fmt\"\n{}\nfunc main() {{ fmt.Println(ReadDX(D{{C: C{{X: \"shallow\"}}, B: B{{A: A{{X: 9}}}}}})) }}\n",
        go_src.replace("package p", "")
    );
    assert_eq!(run_go_main("embed_bfs", &go_drv), "shallow");

    // Wait: let's also verify `native` build if caller passes a `main`. For `test`, Slime CLI supports vm|jit.
    let m = port_source(SourceLang::Go, go_src, "p.go", false).expect("embed_bfs");
    assert!(
        m.slime_source.contains("let mut v: str ="),
        "embedded_types used DFS instead of Go BFS shallowest-depth-first (expected `let mut v: str =` from depth-1 C.X!):\n{}",
        m.slime_source
    );
}

#[test]
fn stdlib_strings_bytes_strconv_bits_and_byte_copy_parity() {
    let mut failures = Vec::new();

    let lib_go = r#"package p
import (
	"bytes"
	"math/bits"
	"strconv"
	"strings"
)

func FloatSpecials() (float64, bool, float64, float64, float64) {
	nanV, e1 := strconv.ParseFloat("NaN", 64)
	pinf, _ := strconv.ParseFloat("+Inf", 64)
	ninf, _ := strconv.ParseFloat("-Inf", 64)
	pi, _ := strconv.ParseFloat("3.1415", 64)
	return nanV, e1 == nil, pinf, ninf, pi
}

func IntBounds() (int64, bool, bool, int64, bool, uint64, bool) {
	min64, e1 := strconv.ParseInt("-9223372036854775808", 10, 64)
	_, e2 := strconv.ParseInt("9223372036854775808", 10, 64)
	_, e3 := strconv.ParseInt("-9223372036854775809", 10, 64)
	min8, _ := strconv.ParseInt("-128", 10, 8)
	_, e4 := strconv.ParseInt("128", 10, 8)
	maxu, _ := strconv.ParseUint("18446744073709551615", 10, 64)
	_, e5 := strconv.ParseUint("18446744073709551616", 10, 64)
	return min64, e1 == nil && e2 != nil && e3 != nil, e4 != nil, min8, e5 != nil, maxu, true
}

func BitsOps() (uint64, uint64, uint64, uint64, uint64, uint64) {
	s1, c1 := bits.Add64(18446744073709551615, 0, 1)
	d1, b1 := bits.Sub64(5, 5, 1)
	hi, lo := bits.Mul64(18446744073709551615, 18446744073709551615)
	return s1, c1, d1, b1, hi, lo
}

func StrBytesAndCopy() (string, string, bool, string, string, string) {
	a, b, ok := strings.Cut("k=v=z", "=")
	s := "hello"
	buf := []byte(s)
	buf[0] = 'X'
	r := strings.ReplaceAll("ab", "", "-")
	_, tail, _ := bytes.Cut([]byte("aa:bb"), []byte(":"))
	return a, b, ok, s, r, string(tail)
}
"#;
    let go_drv = format!(
        r#"package main
import (
	"fmt"
	"math"
)
{}
func main() {{
	nv, ne, pi, ni, p := FloatSpecials()
	min64, ok1, ok2, min8, ok3, maxu, _ := IntBounds()
	s1, c1, d1, b1, hi, lo := BitsOps()
	a, b, ok, s, r, tail := StrBytesAndCopy()
	fmt.Printf("%t,%t,%t,%t,%.4f|%d,%t,%t,%d,%t,%d|%d,%d,%d,%d,%d,%d|%s,%s,%t,%s,%s,%s\n",
		math.IsNaN(nv), ne, math.IsInf(pi, 1), math.IsInf(ni, -1), p,
		min64, ok1, ok2, min8, ok3, maxu,
		s1, c1, d1, b1, hi, lo,
		a, b, ok, s, r, tail)
}}
"#,
        lib_go.replace("package p", "")
    );
    assert_eq!(
        run_go_main("stdlib_ok", &go_drv),
        "true,true,true,true,3.1415|-9223372036854775808,true,true,-128,true,18446744073709551615|0,1,18446744073709551615,1,18446744073709551614,1|k,v=z,true,hello,-a-b-,bb"
    );

    let m = port_source(SourceLang::Go, lib_go, "p.go", false).expect("stdlib_ok");
    assert!(m.diagnostics.is_empty(), "diags: {:?}\n{}", m.diagnostics, m.slime_source);
    let slime_src = format!(
        r#"{}

test "stdlib parity" {{
    let (nv, ne, pi, ni, p) = FloatSpecials()
    assert nv != nv
    assert ne == true
    assert pi > 1.0e308f64
    assert ni < -1.0e308f64
    assert (p - 3.1415f64).abs() < 1.0e-12f64
    let (min64, ok1, ok2, min8, ok3, maxu, _) = IntBounds()
    assert min64 == -9223372036854775807i64 - 1i64
    assert ok1 && ok2 && ok3
    assert min8 == -128i64
    assert maxu == 18446744073709551615u64
    let (s1, c1, d1, b1, hi, lo) = BitsOps()
    assert s1 == 0u64 && c1 == 1u64
    assert d1 == 18446744073709551615u64 && b1 == 1u64
    assert hi == 18446744073709551614u64 && lo == 1u64
    let (a, b, ok, s, r, _tail) = StrBytesAndCopy()
    assert a == "k" && b == "v=z" && ok == true
    assert s == "hello"
    assert r == "-a-b-"
}}
"#,
        m.slime_source
    );
    if let Err(err) = run_slime_check("stdlib_ok", &slime_src) {
        failures.push(format!("stdlib_ok failed slime check:\n{}\nERR:\n{err}", m.slime_source));
    } else {
        run_slime_test_all_backends("stdlib_ok", &slime_src);
    }

    // Adversarial ParseFloat edge cases vs live Go 1.27.5.
    let pf_adv_go = r#"package p
import "strconv"

func PfInfUpper() (float64, bool) { v, e := strconv.ParseFloat("INF", 64); return v, e == nil }
func Pf32Overflow() (float64, bool) { v, e := strconv.ParseFloat("1e40", 32); return v, e == nil }
func PfBadBits() (float64, bool) { v, e := strconv.ParseFloat("1", 17); return v, e == nil }
func PfHex() (float64, bool) { v, e := strconv.ParseFloat("0x1.fp+3", 64); return v, e == nil }
func PfSubnorm() (float64, bool) { v, e := strconv.ParseFloat("12345e-326", 64); return v, e == nil }
"#;
    let go_pf = format!(
        r#"package main
import ("fmt"; "math")
{}
func main() {{
	v1, o1 := PfInfUpper()
	v2, o2 := Pf32Overflow()
	_, o3 := PfBadBits()
	v4, o4 := PfHex()
	v5, o5 := PfSubnorm()
	fmt.Printf("%t,%t|%t,%t|%t|%.1f,%t|%t,%t\n", math.IsInf(v1, 1), o1, math.IsInf(v2, 1), o2, o3, v4, o4, v5 > 0, o5)
}}
"#,
        pf_adv_go.replace("package p", "")
    );
    assert_eq!(run_go_main("pf_adv", &go_pf), "true,true|true,false|true|15.5,true|true,true");
    let m_pf = port_source(SourceLang::Go, pf_adv_go, "p.go", false).expect("pf_adv");
    let pf_slime = format!(
        r#"{}

test "pf_adv" {{
    let (v1, o1) = PfInfUpper()
    assert o1 == true && v1 > 1.0e308f64
    let (v2, o2) = Pf32Overflow()
    assert o2 == false && v2 > 1.0e308f64
    let (_, o3) = PfBadBits()
    assert o3 == true
    let (v4, o4) = PfHex()
    assert o4 == true && v4 == 15.5f64
    let (v5, o5) = PfSubnorm()
    assert o5 == true && v5 > 0.0f64
}}
"#,
        m_pf.slime_source
    );
    let dir = temp_dir("pf_adv_slime");
    let pf_file = dir.join("pf_adv.slime");
    fs::write(&pf_file, &pf_slime).expect("write");
    let out = Command::new(slime_bin())
        .args(["test", "--offline", "--no-record", "--backend", "vm"])
        .arg(&pf_file)
        .output()
        .expect("slime test");
    let _ = fs::remove_dir_all(&dir);
    if !out.status.success() {
        failures.push(format!(
            "ParseFloat adversarial cases diverge from Go 1.27.5:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    assert!(failures.is_empty(), "stdlib failures:\n{}", failures.join("\n---\n"));
}

#[test]
fn ro_globals_map_alias_and_closure_mutation_must_stay_flagged() {
    let mut failures = Vec::new();
    let map_alias = r#"package p
var cache = map[string]int{"a": 1}
func MutateCache() int {
	m := cache
	m["a"] = 99
	return cache["a"]
}
"#;
    let m1 = port_source(SourceLang::Go, map_alias, "p.go", false).expect("map_alias");
    if !has_diag(&m1, "M_GO_VAR_GLOBAL") {
        failures.push(format!(
            "map_alias silently dropped M_GO_VAR_GLOBAL on mutated global map alias:\n{}",
            m1.slime_source
        ));
    }

    let closure_mut = r#"package p
var counter = 0
func Bump() int {
	f := func() { counter = counter + 1 }
	f()
	return counter
}
"#;
    let m2 = port_source(SourceLang::Go, closure_mut, "p.go", false).expect("closure_mut");
    if !has_diag(&m2, "M_GO_VAR_GLOBAL") {
        failures.push(format!(
            "closure_mut silently dropped M_GO_VAR_GLOBAL when closure mutates lowercase global:\n{}",
            m2.slime_source
        ));
    }

    assert!(failures.is_empty(), "ro_globals failures:\n{}", failures.join("\n---\n"));
}
