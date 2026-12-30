//! Blind adversarial cross-package trait identity, coherence, and 3-API parity tests for L04.

use slime_pkg::{compile_package, CompilePkgOptions};
use slime_vm::{Value, Vm};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-l04-rev-pkg-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(&path, content).expect("write");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn unrelated_same_named_traits_remain_distinct_across_packages() {
    let dir = TempDir::new("distinct-traits");
    dir.write(
        "pkg_a/slime.toml",
        "[package]\nname = \"pkg_a\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "pkg_a/src/lib.slime",
        r#"pub trait Tag {
    fn tag(self) -> i32
}
@copy
pub struct ValA { pub v: i32 }
impl Tag for ValA {
    fn tag(self) -> i32 { self.v }
}
"#,
    );
    dir.write(
        "pkg_b/slime.toml",
        "[package]\nname = \"pkg_b\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "pkg_b/src/lib.slime",
        r#"pub trait Tag {
    fn tag(self) -> i32
}
pub fn need_b<T: Tag>(x: T) -> i32 { x.tag() }
"#,
    );
    dir.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n\n[dependencies]\npkg_a = { path = \"../pkg_a\" }\npkg_b = { path = \"../pkg_b\" }\n",
    );
    dir.write(
        "app/src/main.slime",
        r#"use pkg_a.{ValA}
use pkg_b.{need_b}
pub fn main() -> i32 {
    need_b(ValA { v: 7 })
}
"#,
    );
    let res = compile_package(&dir.0.join("app"), &CompilePkgOptions::default());
    assert!(
        res.is_err(),
        "ValA implementing pkg_a.Tag must NOT satisfy pkg_b.Tag"
    );
}

#[test]
fn two_unrelated_libs_implement_shared_iterator_and_storage_with_matching_apis() {
    let dir = TempDir::new("two-libs");
    dir.write(
        "core_if/slime.toml",
        "[package]\nname = \"core_if\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "core_if/src/lib.slime",
        r#"pub trait CounterIter {
    fn next_val(mut self) -> Option<i32>
}
pub trait KVStore {
    fn put(mut self, v: i32)
    fn get_total(self) -> i32
}
"#,
    );
    dir.write(
        "lib_alpha/slime.toml",
        "[package]\nname = \"lib_alpha\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n\n[dependencies]\ncore_if = { path = \"../core_if\" }\n",
    );
    dir.write(
        "lib_alpha/src/lib.slime",
        r#"use core_if.{CounterIter, KVStore}
pub struct AlphaIter { pub cur: i32, pub end: i32 }
impl CounterIter for AlphaIter {
    fn next_val(mut self) -> Option<i32> {
        if self.cur < self.end {
            let v = self.cur
            self.cur += 1
            Some(v)
        } else {
            None
        }
    }
}
pub struct AlphaStore { pub acc: i32 }
impl KVStore for AlphaStore {
    fn put(mut self, v: i32) { self.acc += v }
    fn get_total(self) -> i32 { self.acc }
}
"#,
    );
    dir.write(
        "lib_beta/slime.toml",
        "[package]\nname = \"lib_beta\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n\n[dependencies]\ncore_if = { path = \"../core_if\" }\n",
    );
    dir.write(
        "lib_beta/src/lib.slime",
        r#"use core_if.{CounterIter, KVStore}
pub struct BetaIter { pub cur: i32, pub end: i32 }
impl CounterIter for BetaIter {
    fn next_val(mut self) -> Option<i32> {
        if self.cur < self.end {
            let v = self.cur * 10
            self.cur += 1
            Some(v)
        } else {
            None
        }
    }
}
pub struct BetaStore { pub acc: i32 }
impl KVStore for BetaStore {
    fn put(mut self, v: i32) { self.acc += v + 1 }
    fn get_total(self) -> i32 { self.acc }
}
"#,
    );
    dir.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n\n[dependencies]\ncore_if = { path = \"../core_if\" }\nlib_alpha = { path = \"../lib_alpha\" }\nlib_beta = { path = \"../lib_beta\" }\n",
    );
    dir.write(
        "app/src/main.slime",
        r#"use core_if.{CounterIter, KVStore}
use lib_alpha.{AlphaIter, AlphaStore}
use lib_beta.{BetaIter, BetaStore}

fn drain_generic<I: CounterIter>(mut it: I) -> i32 {
    let mut sum = 0
    loop {
        match it.next_val() {
            Some(v) => sum += v,
            None => break,
        }
    }
    sum
}

@specialize
fn drain_spec<I: CounterIter>(mut it: I) -> i32 {
    let mut sum = 0
    loop {
        match it.next_val() {
            Some(v) => sum += v,
            None => break,
        }
    }
    sum
}

fn store_generic<S: KVStore>(mut s: S, a: i32, b: i32) -> i32 {
    s.put(a)
    s.put(b)
    s.get_total()
}

fn store_erased(mut s: Box<dyn KVStore>, a: i32, b: i32) -> i32 {
    s.put(a)
    s.put(b)
    s.get_total()
}

pub fn run_generic() -> i32 {
    let mut ai = AlphaIter { cur: 1, end: 4 }
    let mut bi = BetaIter { cur: 1, end: 4 }
    let mut as_ = AlphaStore { acc: 0 }
    let mut bs = BetaStore { acc: 0 }
    let i1 = drain_generic(mut ai)
    let i2 = drain_generic(mut bi)
    let s1 = store_generic(mut as_, 3, 4)
    let s2 = store_generic(mut bs, 3, 4)
    i1 + i2 + s1 + s2
}

pub fn run_spec() -> i32 {
    let mut ai = AlphaIter { cur: 1, end: 4 }
    let mut bi = BetaIter { cur: 1, end: 4 }
    let mut as_ = AlphaStore { acc: 0 }
    let mut bs = BetaStore { acc: 0 }
    let i1 = drain_spec(mut ai)
    let i2 = drain_spec(mut bi)
    let s1 = store_generic(mut as_, 3, 4)
    let s2 = store_generic(mut bs, 3, 4)
    i1 + i2 + s1 + s2
}

pub fn run_erased() -> i32 {
    let mut a: Box<dyn CounterIter> = Box.new(AlphaIter { cur: 1, end: 4 })
    let mut b: Box<dyn CounterIter> = Box.new(BetaIter { cur: 1, end: 4 })
    let mut i1 = 0
    loop {
        match a.next_val() {
            Some(v) => i1 += v,
            None => break,
        }
    }
    let mut i2 = 0
    loop {
        match b.next_val() {
            Some(v) => i2 += v,
            None => break,
        }
    }
    let mut s1b: Box<dyn KVStore> = Box.new(AlphaStore { acc: 0 })
    let mut s2b: Box<dyn KVStore> = Box.new(BetaStore { acc: 0 })
    let s1 = store_erased(mut s1b, 3, 4)
    let s2 = store_erased(mut s2b, 3, 4)
    i1 + i2 + s1 + s2
}

pub fn main() -> i32 {
    let g = run_generic()
    let sp = run_spec()
    let er = run_erased()
    if g == sp && sp == er { g } else { -1 }
}
"#,
    );
    // Expected: i1 = 1+2+3 = 6; i2 = 10+20+30 = 60; s1 = 7; s2 = 4+5 = 9; total = 82.
    let compiled = compile_package(&dir.0.join("app"), &CompilePkgOptions::default())
        .expect("compile two-libs package");
    assert_eq!(Vm::new(&compiled.mir).call_by_name("main", vec![]), Ok(Value::I32(82)));
}
