//! Regression tests for Ticket 16: looping over any borrowed list cleanly,
//! matching/if-let on list items, zero `.clone()`, zero extra heap allocs,
//! and no broken `.clone()` fix appended after a closing brace `}`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-t16-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

const LOOP_SPELLING_SOURCE: &str = r#"
struct Item {
    id: i32,
    name: String,
}

@no_alloc
fn sum_for_borrowed(items: Vec<Item>) -> i32 {
    let mut total = 0
    for it in items {
        total += it.id
    }
    total
}

@no_alloc
fn sum_for_view(items: view Vec<Item>) -> i32 {
    let mut total = 0
    for it in items {
        total += it.id
    }
    total
}

@no_alloc
fn sum_for_iter(items: Vec<Item>) -> i32 {
    let mut total = 0
    for it in items.iter() {
        total += it.id
    }
    total
}

@no_alloc
fn sum_for_iter_view(items: view Vec<Item>) -> i32 {
    let mut total = 0
    for it in items.iter() {
        total += it.id
    }
    total
}

@no_alloc
fn sum_iter_map(items: Vec<Item>) -> i32 {
    items.iter().map(|it| it.id).sum()
}

@no_alloc
fn sum_iter_filter_map_view(items: view Vec<Item>) -> i32 {
    items.iter().filter(|it| it.id > 20).map(|it| it.id).sum()
}

@no_alloc
fn sum_slice(items: [Item]) -> i32 {
    let mut total = 0
    for it in items {
        total += it.id
    }
    total
}

fn print_names(names: Vec<String>) uses { Stdio } {
    for name in names {
        println("{name}")
    }
}

fn inspect_first_match(items: Vec<Item>) -> i32 {
    match items[0] {
        Item { id, name } => {
            if name.len() > 0usize { id } else { 0 }
        }
    }
}

fn inspect_first_if_let(opts: Vec<Option<Item>>) -> i32 {
    if let Some(it) = opts[0] {
        it.id
    } else {
        0
    }
}

fn inspect_loop_match(opts: Vec<Option<Item>>) -> i32 {
    let mut total = 0
    for opt in opts {
        if let Some(it) = opt {
            total += it.id
        }
    }
    total
}

pub fn main() -> i32 uses { Stdio } {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { id: 10, name: String.from("alpha") })
    items.push(Item { id: 32, name: String.from("beta") })

    let s1 = sum_for_borrowed(items)
    let s2 = sum_for_view(items)
    let s3 = sum_for_iter(items)
    let s4 = sum_for_iter_view(items)
    let s5 = sum_iter_map(items)
    let s6 = sum_iter_filter_map_view(items)
    let s7 = sum_slice(items.as_slice())
    println("{s1},{s2},{s3},{s4},{s5},{s6},{s7}")

    let mut names: Vec<String> = Vec.new()
    names.push(String.from("Ada"))
    names.push(String.from("Grace"))
    print_names(names)
    let nc = names.len()
    println("{nc}")

    let m1 = inspect_first_match(items)
    let mut opts: Vec<Option<Item>> = Vec.new()
    opts.push(Some(Item { id: 5, name: String.from("x") }))
    opts.push(None)
    opts.push(Some(Item { id: 7, name: String.from("y") }))
    let m2 = inspect_first_if_let(opts)
    let m3 = inspect_loop_match(opts)
    let ic = items.len()
    let oc = opts.len()
    println("{m1},{m2},{m3},{ic},{oc}")
    0
}
"#;

#[test]
fn all_list_loop_and_match_spellings_work_across_all_backends() {
    let dir = TempDir::new("loops");
    let pkg = dir.0.join("loops");
    dir.write(
        "loops/slime.toml",
        "[package]\nname = \"loops\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"loops\"\npath = \"src/main.slime\"\n",
    );
    dir.write("loops/src/main.slime", LOOP_SPELLING_SOURCE);

    let check = slime().arg("check").arg(&pkg).output().expect("slime check");
    assert!(
        check.status.success(),
        "slime check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );

    let vm = slime()
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run vm");
    assert!(
        vm.status.success(),
        "vm failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&vm.stdout),
        String::from_utf8_lossy(&vm.stderr)
    );
    let jit = slime()
        .args(["run", "--no-record", "--backend", "jit"])
        .arg(&pkg)
        .output()
        .expect("run jit");
    assert!(
        jit.status.success(),
        "jit failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&jit.stdout),
        String::from_utf8_lossy(&jit.stderr)
    );

    let out_dir = dir.0.join("dist");
    let build = slime()
        .args(["build", "--release", "--target", "native", "--out"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("build native");
    assert!(
        build.status.success(),
        "build native failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let native = Command::new(out_dir.join("loops"))
        .output()
        .expect("run native");
    assert!(native.status.success(), "native exited {:?}", native.status);

    let expected = "42,42,42,42,42,32,42\nAda\nGrace\n2\n10,5,12,2,3\n0\n";
    assert_eq!(String::from_utf8_lossy(&vm.stdout), expected);
    assert_eq!(String::from_utf8_lossy(&jit.stdout), expected);
    assert_eq!(String::from_utf8_lossy(&native.stdout), expected);
}

#[test]
fn clone_fix_never_appends_after_closing_brace() {
    let dir = TempDir::new("clone-brace");
    let pkg = dir.0.join("clone_brace");
    dir.write(
        "clone_brace/slime.toml",
        "[package]\nname = \"clone_brace\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"clone_brace\"\npath = \"src/main.slime\"\n",
    );
    dir.write(
        "clone_brace/src/main.slime",
        r#"struct Item { id: i32, name: String }
fn consume(take x: Item) -> i32 { x.id }
pub fn main() -> i32 {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { id: 1, name: String.from("a") })
    let mut total = 0
    for it in items {
        total += consume(take it)
    }
    total
}
"#,
    );
    let check = slime()
        .args(["check", "--json"])
        .arg(&pkg)
        .output()
        .expect("slime check --json");
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        !out.contains("}.clone()"),
        "diagnostic suggested broken `}}.clone()`:\n{out}"
    );
    assert!(
        !out.contains("}\n.clone()"),
        "diagnostic suggested broken `}}\\n.clone()`:\n{out}"
    );
}

#[test]
fn iter_loop_still_forbids_mutating_collection_in_body() {
    let dir = TempDir::new("iter-mut-ban");
    let pkg = dir.0.join("iter_mut_ban");
    dir.write(
        "iter_mut_ban/slime.toml",
        "[package]\nname = \"iter_mut_ban\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"iter_mut_ban\"\npath = \"src/main.slime\"\n",
    );
    dir.write(
        "iter_mut_ban/src/main.slime",
        r#"struct Item { id: i32, name: String }
pub fn main() -> i32 {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { id: 1, name: String.from("a") })
    for it in items.iter() {
        let _ = it.id
        items.push(Item { id: 2, name: String.from("b") })
    }
    0
}
"#,
    );
    let check = slime().arg("check").arg(&pkg).output().expect("slime check");
    assert!(!check.status.success(), "expected mutating inside items.iter() loop to fail");
}
