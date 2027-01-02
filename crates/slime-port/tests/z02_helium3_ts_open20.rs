//! Open-source 20-package TypeScript migration profiler, honest negative
//! controls, and live `node` parity suite across Slime VM, JIT, and Native.

use slime_port::{port_package, port_source, PortOptions, SourceLang};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn open20_ts_root() -> PathBuf {
    if let Ok(p) = std::env::var("OPEN20_TS_DIR") {
        return PathBuf::from(p);
    }
    let direct = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(".slime-local/cache/open20/ts");
    if direct.is_dir() {
        direct
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../..")
            .join(".slime-local/cache/open20/ts")
    }
}

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.parent()?.join("slime");
    cand.is_file().then_some(cand)
}

fn collect_ts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            name,
            ".git" | "node_modules" | "target" | "dist" | "build" | "vendor" | "testdata"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_ts(&path, out);
        } else if SourceLang::TypeScript.matches_source(&path) {
            out.push(path);
        }
    }
}

fn run_node(name: &str, ts_src: &str) -> String {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("helium3_node_{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let tsf = tmp.join(format!("{name}.ts"));
    fs::write(&tsf, ts_src).expect("write ts");
    let out = Command::new("node")
        .arg(&tsf)
        .output()
        .expect("execute node");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        out.status.success(),
        "[{name}] node failed:\n--- stderr ---\n{stderr}\n--- ts ---\n{ts_src}"
    );
    stdout
}

fn run_slime_3engines(slime: &Path, name: &str, slime_src: &str, expected_stdout: &str) {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("helium3_slime_{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let src_path = tmp.join("main.slime");
    fs::write(&src_path, slime_src).expect("write main.slime");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run", "--backend", backend, "--no-record"])
            .arg(&src_path)
            .output()
            .unwrap_or_else(|e| panic!("failed running slime ({backend}): {e}"));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "[{name}] backend={backend} failed:\n--- slime ---\n{slime_src}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
        );
        assert_eq!(
            stdout.as_ref(),
            expected_stdout,
            "[{name}] backend={backend} stdout mismatch:\n--- slime ---\n{slime_src}\n--- stderr ---\n{stderr}"
        );
    }
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn helium3_ts_new_lowerings_match_node_3engines() {
    let ts_src = r#"
interface Config {
    lang?: string | undefined;
    scale: number;
}

interface InnerBox {
    val: number;
}
interface NodeBox {
    val: number;
    child?: InnerBox | null;
}

class CheckedVal {
    n: number = 0;
    constructor(n: number) {
        this.n = n;
    }
    get positive(): number {
        if (this.n < 0) {
            throw Error("neg");
        }
        return this.n;
    }
}

function checkedDiv(a: number, b: number): number {
    if (b === 0) {
        throw new Error("div0");
    }
    return a / b;
}

function callChecked(a: number, b: number): number {
    return checkedDiv(a, b) + 1;
}

function tryCatchDemo(x: number): string {
    let out = "ok";
    let fin = "";
    try {
        if (x < 0) {
            throw new RangeError("bad");
        }
        out = "pos";
    } catch (e) {
        out = `err:${e}`;
    } finally {
        fin = ":f";
    }
    return out + fin;
}

function optChainDemo(n: NodeBox | null, cb: ((v: number) => number) | undefined, xs: number[] | null): number {
    const deep = n?.child?.val ?? -1;
    const called = cb?.(5) ?? 0;
    const elem = xs?.[1] ?? -9;
    return deep + called + elem;
}

function helpersDemo(): string {
    const s = "  Hello World  ".trim().slice(0, 5);
    const tail = "abcdef".slice(-2);
    const code = "AZ".charCodeAt(1);
    const rep = "a-b-a".replaceAll("a", "x");
    const isArr = Array.isArray([1, 2]) && !Array.isArray(s);
    const nanOk = Number.isNaN(0 / 0) && Number.isFinite(42) && Number.isInteger(7.0) && !Number.isInteger(7.5);
    const sameOk = Object.is(0 / 0, 0 / 0) && !Object.is(0, -0);
    const tStr = `${typeof 1}:${typeof "a"}:${typeof true}`;
    return `${s}|${tail}|${code}|${rep}|${isArr}|${nanOk}|${sameOk}|${tStr}`;
}

function spreadAndForInDemo(): number {
    const m: Record<string, number> = { a: 10, b: 20 };
    const m2 = { ...m, b: 25, c: 5 };
    let sum = 0;
    for (const k in m2) {
        sum += m2[k] ?? 0;
    }
    const base: Config = { lang: "en", scale: 2 };
    const upd: Config = { ...base, scale: 3 };
    let fields = 0;
    for (const k in upd) {
        fields += k.length;
    }
    const pair = [4, 6, 8];
    const [head, ...rest] = pair;
    const seq = (sum += 1, sum);
    return seq + upd.scale + fields + head + rest.length + Object.keys(m2).length;
}

function main(): void {
    const a: InnerBox = { val: 7 };
    const b: NodeBox = { val: 1, child: a };
    const inc = (v: number): number => v + 2;
    const pos = new CheckedVal(9);
    const tc1 = tryCatchDemo(1);
    const tc2 = tryCatchDemo(-1);
    const opt1 = optChainDemo(b, inc, [10, 20]);
    const opt2 = optChainDemo(null, undefined, null);
    const h = helpersDemo();
    const sf = spreadAndForInDemo();
    console.log(`${pos.positive}|${callChecked(10, 2)}|${tc1}|${tc2}|${opt1}|${opt2}|${h}|${sf}`);
}
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "helium3_ts.ts", false)
        .expect("parse helium3_ts.ts");
    // Print diagnostics if any helper is not yet clean so failures are actionable.
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_TS_THROW"),
        "sync Error throws must lower cleanly:\n{:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_TS_TRY_CATCH"),
        "sync direct try/catch must lower cleanly:\n{:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_TS_OPTIONAL_CHAIN"),
        "typed optional chaining must lower cleanly:\n{:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_TS_FOR_IN"),
        "Map/struct for..in must lower cleanly:\n{:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(
        m.slime_source.contains("Result<f64, String>"),
        "checkedDiv/callChecked/positive must emit Result<f64, String>:\n{}",
        m.slime_source
    );
    assert!(
        m.result_conversions >= 3,
        "expected >= 3 Result conversions (CheckedVal.positive, checkedDiv, callChecked): got {}",
        m.result_conversions
    );

    // Check pure non-Error-object-formatted subset live across VM/JIT/Native:
    let parity_ts = r#"
interface Config {
    lang?: string | undefined;
    scale: number;
}
interface InnerBox {
    val: number;
}
interface NodeBox {
    val: number;
    child?: InnerBox | null;
}
function tryCatchMsg(x: number): string {
    let out = "ok";
    try {
        if (x < 0) {
            throw new RangeError("bad");
        }
        out = "pos";
    } catch (e) {
        out = "caught";
    }
    return out;
}
function optChainDemo(n: NodeBox | null, cb: ((v: number) => number) | undefined, xs: number[] | null): number {
    const deep = n?.child?.val ?? -1;
    const called = cb?.(5) ?? 0;
    const elem = xs?.[1] ?? -9;
    return deep + called + elem;
}
function helpersDemo(): string {
    const s = "  Hello World  ".trim().slice(0, 5);
    const tail = "abcdef".slice(-2);
    const code = "AZ".charCodeAt(1);
    const rep = "a-b-a".replaceAll("a", "x");
    const isArr = Array.isArray([1, 2]) && !Array.isArray(s);
    const nanOk = Number.isNaN(0 / 0) && Number.isFinite(42) && Number.isInteger(7.0) && !Number.isInteger(7.5);
    const sameOk = Object.is(0 / 0, 0 / 0) && !Object.is(0, -0);
    const tStr = `${typeof 1}:${typeof "a"}:${typeof true}`;
    return `${s}|${tail}|${code}|${rep}|${isArr}|${nanOk}|${sameOk}|${tStr}`;
}
function main(): void {
    const a: InnerBox = { val: 7 };
    const b: NodeBox = { val: 1, child: a };
    const inc = (v: number): number => v + 2;
    const cfg: Config = { lang: "en", scale: 2 };
    const upd: Config = { ...cfg, scale: 3 };
    let fields = 0;
    for (const k in upd) {
        fields += k.length;
    }
    const pair = [4, 6, 8];
    const [head, ...rest] = pair;
    const sum = head + rest.length + fields + upd.scale;
    console.log(`${tryCatchMsg(1)}|${tryCatchMsg(-1)}|${optChainDemo(b, inc, [10, 20])}|${optChainDemo(null, undefined, null)}|${helpersDemo()}|${sum}`);
}
"#;
    let pm = port_source(SourceLang::TypeScript, parity_ts, "helium3_parity.ts", false)
        .expect("parse helium3_parity.ts");
    assert_eq!(
        pm.clean_prod_fn_count(),
        pm.prod_fn_count(),
        "expected all parity fns clean, diags: {:?}\n{}",
        pm.diagnostics,
        pm.slime_source
    );
    let expected = run_node("helium3_parity", &format!("{parity_ts}\nmain();\n"));
    if let Some(slime) = find_slime_bin() {
        let runnable = pm
            .slime_source
            .replace("fn main() {", "pub fn main() uses { Console } {");
        run_slime_3engines(&slime, "helium3_parity", &runnable, &expected);
    }
}

#[test]
fn helium3_ts_real_open20_ufo_matches_node_3engines() {
    let root = open20_ts_root();
    if !root.is_dir() {
        return;
    }
    let ufo_utils = fs::read_to_string(root.join("ufo/src/utils.ts")).expect("read ufo/src/utils.ts");
    let m = port_source(SourceLang::TypeScript, &ufo_utils, "ufo/src/utils.ts", false)
        .expect("parse ufo/src/utils.ts");
    // Extract only the unedited pure translated functions (no regex globals needed).
    let mut keep = Vec::new();
    let mut inside = false;
    let mut depth = 0i32;
    let targets = [
        "pub fn isRelative(",
        "pub fn hasLeadingSlash(",
        "pub fn withoutLeadingSlash(",
        "pub fn withLeadingSlash(",
        "pub fn isEmptyURL(",
        "pub fn isNonEmptyURL(",
    ];
    for line in m.slime_source.lines() {
        if !inside && targets.iter().any(|t| line.starts_with(t)) {
            inside = true;
            depth = 0;
        }
        if inside {
            keep.push(line);
            for ch in line.chars() {
                if ch == '{' {
                    depth += 1;
                } else if ch == '}' {
                    depth -= 1;
                }
            }
            if depth == 0 && !line.trim().is_empty() {
                inside = false;
                keep.push("");
            }
        }
    }
    assert!(
        keep.len() >= 18,
        "failed extracting translated ufo utils functions:\n{}",
        m.slime_source
    );
    let pure_js = r#"
function isRelative(inputString) {
  return ["./", "../"].some((string_) => inputString.startsWith(string_));
}
function hasLeadingSlash(input = "") {
  return input.startsWith("/");
}
function withoutLeadingSlash(input = "") {
  return (hasLeadingSlash(input) ? input.slice(1) : input) || "/";
}
function withLeadingSlash(input = "") {
  return hasLeadingSlash(input) ? input : "/" + input;
}
function isEmptyURL(url) {
  return !url || url === "/";
}
function isNonEmptyURL(url) {
  return url && url !== "/";
}
console.log([
  isRelative('./a'), isRelative('../a'), isRelative('/a'),
  hasLeadingSlash('/a'), hasLeadingSlash('a'),
  withoutLeadingSlash('/foo'), withoutLeadingSlash('foo'),
  withLeadingSlash('/foo'), withLeadingSlash('foo'),
  isEmptyURL(''), isEmptyURL('/'), isEmptyURL('/a'),
  Boolean(isNonEmptyURL('')), Boolean(isNonEmptyURL('/')), Boolean(isNonEmptyURL('/a'))
].join(','));
"#;
    let expected = run_node("ufo_utils_oracle", pure_js);
    if let Some(slime) = find_slime_bin() {
        let real_driver = format!(
            "{}\npub fn main() uses {{ Console }} {{\n  let a = isRelative(\"./a\")\n  let b = isRelative(\"../a\")\n  let c = isRelative(\"/a\")\n  let d = hasLeadingSlash(\"/a\")\n  let e = hasLeadingSlash(\"a\")\n  let f = withoutLeadingSlash(\"/foo\")\n  let g = withoutLeadingSlash(\"foo\")\n  let h = withLeadingSlash(\"/foo\")\n  let i = withLeadingSlash(\"foo\")\n  let j = isEmptyURL(\"\")\n  let k = isEmptyURL(\"/\")\n  let l = isEmptyURL(\"/a\")\n  let m = isNonEmptyURL(\"\")\n  let n = isNonEmptyURL(\"/\")\n  let o = isNonEmptyURL(\"/a\")\n  println(\"{{a}},{{b}},{{c}},{{d}},{{e}},{{f}},{{g}},{{h}},{{i}},{{j}},{{k}},{{l}},{{m}},{{n}},{{o}}\")\n}}\n",
            keep.join("\n"),
        );
        run_slime_3engines(&slime, "ufo_utils", &real_driver, &expected);
    }
}

#[test]
fn helium3_ts_negative_controls_stay_honest() {
    let cases = [
        ("async fn", "export async function f(): Promise<number> { return 1; }", "M_TS_ASYNC"),
        ("async arrow", "export const f = async (): Promise<number> => 1;", "M_TS_ASYNC"),
        ("non-Error throw", "export function f(): number { throw 42; }", "M_TS_THROW"),
        ("external try/catch", "export function f(s: string): string { try { return decodeURIComponent(s); } catch { return s; } }", "M_TS_TRY_CATCH"),
        ("try/catch early return", "export function f(x: number): number { try { if (x < 0) throw new Error(\"x\"); return x; } catch { return 0; } }", "M_TS_TRY_CATCH"),
        ("try/catch in loop", "export function f(n: number): number { try { for (let i = 0; i < n; i++) { throw new Error(\"x\"); } } catch { return 0; } return 1; }", "M_TS_TRY_CATCH"),
        ("explicit any", "export function f(x: any): number { return x; }", "M_TS_ANY"),
        ("as unknown cast", "export function f(x: number): number { return x as unknown as number; }", "M_TS_ANY"),
        ("literal regex", "export const r = (s: string): boolean => /abc/.test(s);", "M_TS_REGEX"),
        ("dynamic for..in", "export function f(o: any): number { let s = 0; for (const k in o) { s += k.length; } return s; }", "M_TS_FOR_IN"),
        ("unknown destructuring", "export function f(o: any): number { const { a } = o; return a; }", "M_TS_DYNAMIC"),
        ("untyped optional chain", "export function f(o: any): number { return o?.a ?? 0; }", "M_TS_OPTIONAL_CHAIN"),
    ];
    for (label, src, expected_code) in cases {
        let m = port_source(SourceLang::TypeScript, src, "neg.ts", false)
            .unwrap_or_else(|e| panic!("[{label}] failed to parse: {e}"));
        assert!(
            m.diagnostics.iter().any(|d| d.code == expected_code),
            "[{label}] expected diagnostic {expected_code}, got {:?}",
            m.diagnostics
        );
        assert_eq!(
            m.clean_prod_fn_count(),
            0,
            "[{label}] must not count as clean: {:?}",
            m.diagnostics
        );
    }
}

#[test]
fn open20_ts_packages_parse_and_profile() {
    let root = open20_ts_root();
    if !root.is_dir() {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium3_open20_pkg_checks");
    let _ = fs::remove_dir_all(&tmp);
    for (pkg, min_clean, max_err) in [
        ("mitt", 1usize, 0usize),
        ("ms", 7, 0),
        ("sourcemap-codec", 18, 0),
        ("ufo", 52, 0),
        ("tinybench", 24, 0),
    ] {
        let rep = port_package(
            SourceLang::TypeScript,
            &root.join(pkg),
            &tmp.join(pkg),
            &PortOptions::default(),
        )
        .unwrap_or_else(|e| panic!("port_package({pkg}) failed: {e}"));
        assert!(
            rep.parse_errors <= max_err,
            "[{pkg}] parse_errors={} > {max_err}",
            rep.parse_errors
        );
        assert!(
            rep.prod_fns_clean >= min_clean,
            "[{pkg}] prod_fns_clean={} < {min_clean}",
            rep.prod_fns_clean
        );
    }
    let _ = fs::remove_dir_all(&tmp);

    // Full 19-package (excluding zod collision handled by package.rs) file-level non-TSX error check.
    let mut non_tsx_errs = Vec::new();
    let mut files_n = 0usize;
    let mut parse_err = 0usize;
    let mut total_prod = 0usize;
    let mut clean_prod = 0usize;
    let mut diag_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("read open20 ts root")
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for repo in dirs {
        let mut files = Vec::new();
        collect_ts(&repo, &mut files);
        for p in files {
            files_n += 1;
            let Ok(src) = fs::read_to_string(&p) else {
                continue;
            };
            let rel = p
                .strip_prefix(&root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            let is_test = SourceLang::TypeScript.is_test_file(p.strip_prefix(&repo).unwrap_or(&p));
            match port_source(SourceLang::TypeScript, &src, &rel, is_test) {
                Ok(m) => {
                    total_prod += m.prod_fn_count();
                    clean_prod += m.clean_prod_fn_count();
                    for d in m.diagnostics {
                        *diag_counts.entry(d.code).or_default() += 1;
                    }
                }
                Err(e) => {
                    parse_err += 1;
                    if !rel.ends_with(".tsx") {
                        non_tsx_errs.push(format!("{rel} :: {e}"));
                    }
                }
            }
        }
    }
    println!(
        "OPEN20_TS_ALL20_FILE_LEVEL: files={files_n} parse_err={parse_err} prod={clean_prod}/{total_prod} ({:.2}%) diags={diag_counts:?}",
        if total_prod > 0 { (clean_prod as f64 / total_prod as f64) * 100.0 } else { 0.0 }
    );
    assert!(
        non_tsx_errs.is_empty(),
        "expected 0 non-TSX parse errors across all 20 pinned repos, got {}:\n{}",
        non_tsx_errs.len(),
        non_tsx_errs.join("\n")
    );
}
