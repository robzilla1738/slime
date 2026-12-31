//! Tests for general-purpose `mono_ext.rs` monomorphization rules:
//! - `Eq + Hash` keyed generic `Map<K, V, ..defaults>` and `Set<K, ..defaults>`
//! - Safe scalar-bounded generic free functions (`trait.implementations` proven)
//! - Safe `IntoIterator`-bounded generic free functions (instantiated at `Vec<i64>`)
//! - Safe provided `&self -> &[u8]` methods on `unsafe trait`s (trait stays skipped)

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::{bind_rust_crate_from_json, RustBindOptions, R_BIND_GENERIC_FN, R_BIND_UNSAFE_ITEM};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_s45_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir tmp");
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn nightly_rustdoc() -> Option<String> {
    let list = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["toolchain", "list"])
        .output()
        .ok()?;
    if !list.status.success()
        || !String::from_utf8_lossy(&list.stdout).lines().any(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|t| t == "nightly" || t.starts_with("nightly-"))
        })
    {
        return None;
    }
    let out = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["which", "--toolchain", "nightly", "rustdoc"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !PathBuf::from(&p).is_file() {
        return None;
    }
    let ok_rustdoc = Command::new("rustdoc")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let ok_cargo = Command::new("cargo")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    (ok_rustdoc && ok_cargo).then_some(p)
}

#[test]
fn mono_ext_map_set_scalar_into_iter_and_safe_bytes_under_asan() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("all");
    let crate_dir = tmp.0.join("ext_demo");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"ext_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        crate_dir.join("src/lib.rs"),
        r#"
use std::borrow::Borrow;
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash};

pub struct DemoMap<K, V, S = RandomState> {
    inner: HashMap<K, V, S>,
}

impl<K, V> DemoMap<K, V, RandomState> {
    pub fn new() -> Self {
        Self { inner: HashMap::new() }
    }
}

impl<K: Eq + Hash, V, S: BuildHasher> DemoMap<K, V, S> {
    pub fn len(&self) -> usize { self.inner.len() }
    pub fn is_empty(&self) -> bool { self.inner.is_empty() }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> { self.inner.insert(k, v) }
    pub fn contains_key<Q: ?Sized + Hash + Eq>(&self, k: &Q) -> bool where K: Borrow<Q> {
        self.inner.contains_key(k)
    }
    pub fn remove<Q: ?Sized + Hash + Eq>(&mut self, k: &Q) -> Option<V> where K: Borrow<Q> {
        self.inner.remove(k)
    }
    pub fn clear(&mut self) { self.inner.clear(); }
}

pub struct DemoSet<K, S = RandomState> {
    inner: HashSet<K, S>,
}

impl<K> DemoSet<K, RandomState> {
    pub fn new() -> Self {
        Self { inner: HashSet::new() }
    }
}

impl<K: Eq + Hash, S: BuildHasher> DemoSet<K, S> {
    pub fn len(&self) -> usize { self.inner.len() }
    pub fn insert(&mut self, k: K) -> bool { self.inner.insert(k) }
    pub fn contains<Q: ?Sized + Hash + Eq>(&self, k: &Q) -> bool where K: Borrow<Q> {
        self.inner.contains(k)
    }
}

pub unsafe trait ScalarBits: Copy {}
unsafe impl ScalarBits for u32 {}
unsafe impl ScalarBits for i32 {}
unsafe impl ScalarBits for u64 {}
unsafe impl ScalarBits for i64 {}

pub trait OnlyCustom {}
pub struct CustomVal;
impl OnlyCustom for CustomVal {}

pub fn identity_bits<T: ScalarBits>(v: T) -> T { v }
pub fn pair_first_size<A: ScalarBits, B: ScalarBits>(a: A, _b: B) -> usize {
    core::mem::size_of_val(&a)
}
pub fn unbounded_skip<T>(x: T) -> T { x }
pub fn custom_only_skip<T: OnlyCustom>(x: T) -> T { x }

pub fn seq_equal<I, J>(a: I, b: J) -> bool
where
    I: IntoIterator,
    J: IntoIterator,
    I::Item: PartialEq<J::Item>,
{
    a.into_iter().eq(b.into_iter())
}

pub trait SafeImm {}
impl SafeImm for u32 {}
impl SafeImm for u64 {}

pub unsafe trait AsLeBytes {
    fn to_le_vec(&self) -> Vec<u8>;
    fn as_raw_slice(&self) -> &[u8] where Self: SafeImm {
        &[]
    }
    fn non_empty_bytes(&self) -> &[u8] where Self: SafeImm {
        &[0xDE, 0xAD, 0xBE, 0xEF]
    }
    unsafe fn dangerous_bytes(&self) -> &[u8] where Self: SafeImm {
        &[]
    }
}
unsafe impl AsLeBytes for u32 {
    fn to_le_vec(&self) -> Vec<u8> { self.to_le_bytes().to_vec() }
}
unsafe impl AsLeBytes for u64 {
    fn to_le_vec(&self) -> Vec<u8> { self.to_le_bytes().to_vec() }
}
"#,
    )
    .expect("write lib.rs");

    let doc_tdir = tmp.0.join("doc_target");
    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=ext_demo"])
        .arg(crate_dir.join("src/lib.rs"))
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(doc_tdir.join("doc"))
        .status()
        .expect("run rustdoc");
    assert!(st.success(), "rustdoc failed");
    let json = fs::read_to_string(doc_tdir.join("doc/ext_demo.json")).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind ext_demo");

    // Negative controls: unbounded, non-scalar trait, and unsafe trait stay honestly skipped.
    assert!(bound.report.skipped.iter().any(|s| s.name.contains("unbounded_skip") && s.code == R_BIND_GENERIC_FN));
    assert!(bound.report.skipped.iter().any(|s| s.name.contains("custom_only_skip") && s.code == R_BIND_GENERIC_FN));
    assert!(bound.report.skipped.iter().any(|s| s.name == "AsLeBytes" && s.code == R_BIND_UNSAFE_ITEM));
    assert!(!bound.shim_lib_rs.contains("dangerous_bytes"));

    // Positive checks: shim compiles cleanly as staticlib + cdylib and passes ASan+LSan+UBSan.
    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let cargo_toml = bound.shim_cargo_toml.replace(
        "ext_demo = \"=0.1.0\"",
        &format!("ext_demo = {{ path = \"{}\" }}", crate_dir.display().to_string().replace('\\', "/")),
    );
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), &bound.shim_lib_rs).expect("write shim lib.rs");

    let build_dir = tmp.0.join("shim_target");
    let bst = Command::new("cargo")
        .args(["+nightly", "build", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&build_dir)
        .output()
        .expect("build shim");
    assert!(
        bst.status.success(),
        "shim build failed:\nstdout={}\nstderr={}\n---shim---\n{}",
        String::from_utf8_lossy(&bst.stdout),
        String::from_utf8_lossy(&bst.stderr),
        bound.shim_lib_rs
    );

    let c_src = tmp.0.join("drv.c");
    fs::write(
        &c_src,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
extern void* slime_ext_demo_demomap_string_i64_new(int32_t* st);
extern int32_t slime_ext_demo_demomap_string_i64_insert(void* m, const uint8_t* kp, size_t kl, int64_t v, uint8_t* out, size_t cap, size_t* out_len);
extern int32_t slime_ext_demo_demomap_string_i64_contains_key(void* m, const uint8_t* kp, size_t kl, uint8_t* out);
extern int32_t slime_ext_demo_demomap_string_i64_len(void* m, size_t* out);
extern void slime_ext_demo_demomap_string_i64_drop(void* m);
extern int32_t slime_ext_demo_identity_bits_u32(uint32_t v, uint32_t* out);
extern int32_t slime_ext_demo_pair_first_size_u64_i64(uint64_t a, int64_t b, size_t* out);
extern int32_t slime_ext_demo_seq_equal_vec_i64(const int64_t* a, size_t al, const int64_t* b, size_t bl, uint8_t* out);
extern uint8_t* slime_ext_demo_aslebytes_u32_as_raw_slice(uint32_t v, size_t* out_len, int32_t* out_st);
extern uint8_t* slime_ext_demo_aslebytes_u32_non_empty_bytes(uint32_t v, size_t* out_len, int32_t* out_st);
extern void slime_ext_demo_bytes_free(uint8_t* p, size_t len);
int main(void) {
    int32_t st = -1;
    void* m = slime_ext_demo_demomap_string_i64_new(&st);
    assert(st == 0 && m);
    uint8_t obuf[16]; size_t olen = 0, len = 0; uint8_t has = 0;
    assert(slime_ext_demo_demomap_string_i64_insert(m, (const uint8_t*)"k1", 2, 42, obuf, sizeof(obuf), &olen) == 0);
    assert(slime_ext_demo_demomap_string_i64_contains_key(m, (const uint8_t*)"k1", 2, &has) == 0 && has == 1);
    assert(slime_ext_demo_demomap_string_i64_len(m, &len) == 0 && len == 1);
    slime_ext_demo_demomap_string_i64_drop(m);

    uint32_t u = 0;
    assert(slime_ext_demo_identity_bits_u32(12345u, &u) == 0 && u == 12345u);
    size_t sz = 0;
    assert(slime_ext_demo_pair_first_size_u64_i64(1, 2, &sz) == 0 && sz == 8);

    int64_t a[3] = {1, 2, 3}, b[3] = {1, 2, 3}, c[2] = {1, 2};
    uint8_t eq = 9;
    assert(slime_ext_demo_seq_equal_vec_i64(a, 3, b, 3, &eq) == 0 && eq == 1);
    assert(slime_ext_demo_seq_equal_vec_i64(a, 3, c, 2, &eq) == 0 && eq == 0);

    size_t blen = 99;
    uint8_t* bp = slime_ext_demo_aslebytes_u32_as_raw_slice(7u, &blen, &st);
    assert(st == 0 && bp == NULL && blen == 0);
    slime_ext_demo_bytes_free(bp, blen);

    size_t nlen = 0;
    uint8_t* np = slime_ext_demo_aslebytes_u32_non_empty_bytes(7u, &nlen, &st);
    assert(st == 0 && np != NULL && nlen == 4);
    assert(np[0] == 0xDE && np[1] == 0xAD && np[2] == 0xBE && np[3] == 0xEF);
    slime_ext_demo_bytes_free(np, nlen);
    printf("MONO_EXT_ALL_OK\n");
    return 0;
}
"#,
    )
    .expect("write drv.c");
    let exe = tmp.0.join("drv");
    let lib = build_dir.join("debug/libext_demo_slime_shim.a");
    let cst = Command::new("clang")
        .args(["-std=c11", "-O1", "-g", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
        .arg(&c_src)
        .arg(&lib)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&exe)
        .status()
        .expect("clang");
    assert!(
        cst.success(),
        "clang failed\n---shim---\n{}\n---skipped---\n{:?}",
        bound.shim_lib_rs,
        bound.report.skipped
    );
    let asan_opts = if cfg!(target_os = "macos") {
        "halt_on_error=1"
    } else {
        "detect_leaks=1:halt_on_error=1"
    };
    let out = Command::new(&exe)
        .env("ASAN_OPTIONS", asan_opts)
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run drv");
    assert!(
        out.status.success(),
        "drv failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("MONO_EXT_ALL_OK"));
}

#[test]
fn mono_ext_rejects_r1_unsound_cases_and_compiles() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("r1_neg");
    let crate_dir = tmp.0.join("neg_demo");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"neg_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        crate_dir.join("src/lib.rs"),
        r#"
use std::borrow::Borrow;
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash};

pub struct OtherHasher;
pub struct SpecMap<K, V, S = RandomState> {
    inner: HashMap<K, V, S>,
}
impl<K: Eq + Hash, V> SpecMap<K, V, RandomState> {
    pub fn ok_len(&self) -> usize { self.inner.len() }
}
impl<K: Eq + Hash, V> SpecMap<K, V, OtherHasher> {
    pub fn other_hasher_only(&self) -> usize { 0 }
}

pub struct CopyMap<K, V>(HashMap<K, V>);
impl<K: Copy + Eq + Hash, V> CopyMap<K, V> {
    pub fn new_copy() -> Self { Self(HashMap::new()) }
    pub fn copy_len(&self) -> usize { self.0.len() }
}

pub struct QMap<K, V>(HashMap<K, V>);
impl<K: Eq + Hash, V> QMap<K, V> {
    pub fn new_q() -> Self { Self(HashMap::new()) }
    pub fn take_sized_eq<Q: Eq + Hash>(&self, _k: &Q) -> bool { false }
    pub fn take_unrelated<Q: ?Sized + Eq + Hash>(&self, _k: &Q) -> bool { false }
    pub fn take_by_val<Q: Eq + Hash>(&self, _k: Q) -> bool where K: Borrow<Q> { false }
    pub fn contains_ok<Q: ?Sized + Hash + Eq>(&self, k: &Q) -> bool where K: Borrow<Q> {
        self.0.contains_key(k)
    }
}

pub struct DeadMap<K, V>(HashMap<K, V>);
impl<K: Eq + Hash, V> DeadMap<K, V> {
    pub fn only_unwrappable(&self, _p: *const u8) -> usize { 0 }
}

pub fn count_i64<I: IntoIterator<Item = i64>>(it: I) -> usize { it.into_iter().count() }
pub fn count_strings<I: IntoIterator<Item = String>>(it: I) -> usize { it.into_iter().count() }
pub fn count_bytes<I: IntoIterator<Item = u8>>(it: I) -> usize { it.into_iter().count() }

pub trait ScalarOnly: Copy {}
impl ScalarOnly for u32 {}
pub async fn async_gen<T: ScalarOnly>(x: T) -> T { x }

pub unsafe trait UnsafeGenBytes<const N: usize> {
    fn as_const_bytes(&self) -> &[u8] { &[] }
}
unsafe impl UnsafeGenBytes<4> for u32 {}

pub unsafe trait HiddenOnlyBytes {
    fn hidden_bytes(&self) -> &[u8] { &[1, 2] }
}
#[doc(hidden)]
unsafe impl HiddenOnlyBytes for u32 {}

pub fn keep_compile<S: BuildHasher>(_s: &S) {}
"#,
    )
    .expect("write lib.rs");

    let doc_tdir = tmp.0.join("doc_target");
    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=neg_demo"])
        .arg(crate_dir.join("src/lib.rs"))
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(doc_tdir.join("doc"))
        .status()
        .expect("run rustdoc");
    assert!(st.success(), "rustdoc failed");
    let json = fs::read_to_string(doc_tdir.join("doc/neg_demo.json")).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind neg_demo");

    let s = &bound.shim_lib_rs;
    assert!(!s.contains("other_hasher_only"), "specialized default impl leaked:\n{s}");
    assert!(s.contains("specmap_string_i64_ok_len"), "default RandomState impl missing:\n{s}");
    assert!(!s.contains("copymap_string_i64"), "Copy bound admitted on String key:\n{s}");
    assert!(s.contains("copymap_i64_i64_copy_len"), "Copy bound should still admit i64 key:\n{s}");
    assert!(!s.contains("take_sized_eq"), "sized Q leaked onto str:\n{s}");
    assert!(!s.contains("take_unrelated"), "unrelated Q without Borrow/Equivalent leaked:\n{s}");
    assert!(!s.contains("take_by_val"), "by-value Q leaked:\n{s}");
    assert!(s.contains("qmap_string_i64_contains_ok"), "valid Borrow<Q> lookup missing:\n{s}");
    assert!(!s.contains("deadmap_"), "dead drop-only Map handle leaked:\n{s}");
    assert!(s.contains("count_i64_vec_i64"), "Item = i64 IntoIterator missing:\n{s}");
    assert!(!s.contains("count_strings"), "Item = String IntoIterator leaked:\n{s}");
    assert!(!s.contains("count_bytes"), "Item = u8 IntoIterator leaked:\n{s}");
    assert!(!s.contains("async_gen_u32"), "async generic fn emitted sync shim:\n{s}");
    assert!(!s.contains("as_const_bytes"), "const-generic unsafe trait leaked:\n{s}");
    assert!(!s.contains("hidden_bytes"), "doc(hidden) impl leaked:\n{s}");

    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let cargo_toml = bound.shim_cargo_toml.replace(
        "neg_demo = \"=0.1.0\"",
        &format!("neg_demo = {{ path = \"{}\" }}", crate_dir.display().to_string().replace('\\', "/")),
    );
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), s).expect("write shim lib.rs");

    let build_dir = tmp.0.join("shim_target");
    let bst = Command::new("cargo")
        .args(["+nightly", "build", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&build_dir)
        .output()
        .expect("build shim");
    assert!(
        bst.status.success(),
        "neg_demo shim build failed:\nstdout={}\nstderr={}\n---shim---\n{}",
        String::from_utf8_lossy(&bst.stdout),
        String::from_utf8_lossy(&bst.stderr),
        s
    );
}

#[test]
fn default_type_bounds_reject_unproven_local_and_external_defaults() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("ext_def_bounds");
    let ext_dir = tmp.0.join("ext_hasher");
    let main_dir = tmp.0.join("def_demo");
    fs::create_dir_all(ext_dir.join("src")).expect("mkdir ext");
    fs::create_dir_all(main_dir.join("src")).expect("mkdir main");
    fs::write(
        ext_dir.join("Cargo.toml"),
        "[package]\nname = \"ext_hasher\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write ext Cargo.toml");
    fs::write(
        ext_dir.join("src/lib.rs"),
        r#"
use std::collections::hash_map::DefaultHasher;
use std::hash::BuildHasher;

pub struct ExtNotHasher;
#[derive(Clone, Default)]
pub struct ExtGoodHasher;
impl BuildHasher for ExtGoodHasher {
    type Hasher = DefaultHasher;
    fn build_hasher(&self) -> DefaultHasher { DefaultHasher::new() }
}
pub struct ExtWrapper<T = ExtNotHasher>(pub std::marker::PhantomData<T>);
impl BuildHasher for ExtWrapper<ExtGoodHasher> {
    type Hasher = DefaultHasher;
    fn build_hasher(&self) -> DefaultHasher { DefaultHasher::new() }
}
"#,
    )
    .expect("write ext lib.rs");
    fs::write(
        main_dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"def_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\next_hasher = {{ path = \"{}\" }}\n",
            ext_dir.display()
        ),
    )
    .expect("write main Cargo.toml");
    fs::write(
        main_dir.join("src/lib.rs"),
        r#"
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash};
use std::marker::PhantomData;

pub struct LocalNotHasher;
pub struct LocalGoodHasher;
impl BuildHasher for LocalGoodHasher {
    type Hasher = DefaultHasher;
    fn build_hasher(&self) -> DefaultHasher { DefaultHasher::new() }
}
pub type BadAlias = ext_hasher::ExtNotHasher;

pub struct LocalBad<K, V, S = LocalNotHasher>(PhantomData<(K, V, S)>);
impl<K: Eq + Hash, V, S: BuildHasher> LocalBad<K, V, S> {
    pub fn bad_len(&self) -> usize { 0 }
}

pub struct LocalGood<K, V, S = LocalGoodHasher>(HashMap<K, V, S>);
impl<K: Eq + Hash, V, S: BuildHasher> LocalGood<K, V, S> {
    pub fn ok_len(&self) -> usize { self.0.len() }
    pub fn needs_default(&self) -> usize where S: Default { 0 }
}

pub struct ExtBad<K, V, S = ext_hasher::ExtNotHasher>(PhantomData<(K, V, S)>);
impl<K: Eq + Hash, V, S: BuildHasher> ExtBad<K, V, S> {
    pub fn ext_bad_len(&self) -> usize { 0 }
}

pub struct AliasBad<K, V, S = BadAlias>(PhantomData<(K, V, S)>);
impl<K: Eq + Hash, V, S: BuildHasher> AliasBad<K, V, S> {
    pub fn alias_bad_len(&self) -> usize { 0 }
}

pub struct ExtGood<K, V, S = ext_hasher::ExtGoodHasher>(HashMap<K, V, S>);
impl<K: Eq + Hash, V, S: BuildHasher> ExtGood<K, V, S> {
    pub fn ext_ok_len(&self) -> usize { self.0.len() }
}

pub struct LocalWrapper<T = LocalNotHasher>(pub PhantomData<T>);
impl BuildHasher for LocalWrapper<LocalGoodHasher> {
    type Hasher = DefaultHasher;
    fn build_hasher(&self) -> DefaultHasher { DefaultHasher::new() }
}
pub struct LocalWrapBad<K, V, S = LocalWrapper>(PhantomData<(K, V, S)>);
impl<K: Eq + Hash, V, S: BuildHasher> LocalWrapBad<K, V, S> {
    pub fn local_wrap_len(&self) -> usize { 0 }
}

pub struct ExtWrapBad<K, V, S = ext_hasher::ExtWrapper>(PhantomData<(K, V, S)>);
impl<K: Eq + Hash, V, S: BuildHasher> ExtWrapBad<K, V, S> {
    pub fn ext_wrap_len(&self) -> usize { 0 }
}

pub struct GenericDst<T: ?Sized = [u8]>(PhantomData<()>, T);
pub struct GenDstBad<K, V, S: ?Sized = GenericDst>(PhantomData<(K, V)>, S);
impl<K: Eq + Hash, V, S: Sized> GenDstBad<K, V, S> {
    pub fn gendst_sized_len(&self) -> usize { 0 }
}
"#,
    )
    .expect("write main lib.rs");

    let tdir = tmp.0.join("doc_target");
    let st_ext = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=ext_hasher"])
        .arg(ext_dir.join("src/lib.rs"))
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(tdir.join("doc"))
        .status()
        .expect("rustdoc ext");
    assert!(st_ext.success(), "ext rustdoc failed");
    let st_main = Command::new("cargo")
        .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
        .arg(main_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&tdir)
        .args(["-p", "def_demo", "--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
        .status()
        .expect("rustdoc main");
    assert!(st_main.success(), "main rustdoc failed");

    let ext_json = fs::read_to_string(tdir.join("doc/ext_hasher.json")).expect("read ext json");
    let main_json = fs::read_to_string(tdir.join("doc/def_demo.json")).expect("read main json");

    // Without dep JSON: external defaults (even valid ExtGoodHasher) must fail closed.
    let no_deps = bind_rust_crate_from_json(&main_json, &RustBindOptions::default()).expect("bind no deps");
    let sn = &no_deps.shim_lib_rs;
    assert!(sn.contains("localgood_string_i64_ok_len"), "local proven default missing:\n{sn}");
    assert!(!sn.contains("needs_default"), "method-level unproven S: Default leaked:\n{sn}");
    assert!(!sn.contains("localbad_"), "unproven local default leaked:\n{sn}");
    assert!(!sn.contains("extbad_"), "unproven ext default leaked:\n{sn}");
    assert!(!sn.contains("aliasbad_"), "alias to unproven ext default leaked:\n{sn}");
    assert!(!sn.contains("extgood_"), "unloaded ext default must fail closed:\n{sn}");
    assert!(!sn.contains("local_wrap_len"), "generic local wrapper default leaked:\n{sn}");
    assert!(!sn.contains("ext_wrap_len"), "generic ext wrapper default leaked:\n{sn}");
    assert!(!sn.contains("gendst_sized_len"), "generic ?Sized default leaked:\n{sn}");

    // With ext_hasher JSON: ExtGoodHasher is proven and admitted; ExtNotHasher stays rejected.
    let opts = RustBindOptions {
        dep_jsons: std::collections::BTreeMap::from([("ext_hasher".to_owned(), ext_json)]),
        ..Default::default()
    };
    let with_deps = bind_rust_crate_from_json(&main_json, &opts).expect("bind with deps");
    let sw = &with_deps.shim_lib_rs;
    assert!(sw.contains("localgood_string_i64_ok_len"), "local proven default missing:\n{sw}");
    assert!(sw.contains("extgood_string_i64_ext_ok_len"), "proven ext default missing:\n{sw}");
    assert!(!sw.contains("needs_default"), "method-level unproven S: Default leaked:\n{sw}");
    assert!(!sw.contains("localbad_"), "unproven local default leaked:\n{sw}");
    assert!(!sw.contains("extbad_"), "unproven ext default leaked:\n{sw}");
    assert!(!sw.contains("aliasbad_"), "alias to unproven ext default leaked:\n{sw}");
    assert!(!sw.contains("local_wrap_len"), "generic local wrapper default leaked:\n{sw}");
    assert!(!sw.contains("ext_wrap_len"), "generic ext wrapper default leaked:\n{sw}");
    assert!(!sw.contains("gendst_sized_len"), "generic ?Sized default leaked:\n{sw}");

    let shim_dir = tmp.0.join("shim");
    fs::create_dir_all(shim_dir.join("src")).expect("mkdir shim");
    let cargo_toml = with_deps.shim_cargo_toml.replace(
        "def_demo = \"=0.1.0\"",
        &format!("def_demo = {{ path = \"{}\" }}", main_dir.display()),
    );
    fs::write(shim_dir.join("Cargo.toml"), cargo_toml).expect("write shim Cargo.toml");
    fs::write(shim_dir.join("src/lib.rs"), sw).expect("write shim lib.rs");
    let bst = Command::new("cargo")
        .args(["+nightly", "build", "--offline", "--manifest-path"])
        .arg(shim_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(tmp.0.join("shim_target"))
        .output()
        .expect("build shim");
    assert!(
        bst.status.success(),
        "def_demo shim build failed:\nstdout={}\nstderr={}\n---shim---\n{}",
        String::from_utf8_lossy(&bst.stdout),
        String::from_utf8_lossy(&bst.stderr),
        sw
    );
}
