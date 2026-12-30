//! Comprehensive P04 durable foreign boundary tests:
//! - C11/C++17 header and C++17 RAII wrapper compilation & execution (both directions)
//! - 32-bit (`wasm32-unknown-unknown`) and 64-bit layout static_assert verification
//! - Versioned ABI digest & `check_abi_compatibility` rejection of incompatible declarations
//! - `slime bind` on real installed headers (`sqlite3.h`, `zlib.h`, `png.h`, `openssl/ssl.h`)
//!   with clean Slime syntax parsing, ownership proposals, union metadata, and variadic notes.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_diagnostics::FileId;
use slime_interop::{
    bind_header, check_abi_compatibility, emit_c_header, emit_cpp_header, AbiEnum, AbiEnumVariant,
    AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BindOptions, CEmitOptions, ExportModule,
    OpaqueHandle, TargetAbi, SLIME_ABI_VERSION,
};

fn temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "slime_p04_fb_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn full_boundary_module() -> ExportModule {
    let mut m = ExportModule::new("p04_boundary");
    let err_enum = m.add_enum(AbiEnum {
        name: "BoundaryErr".to_owned(),
        variants: vec![
            AbiEnumVariant { name: "BadInput".to_owned(), payload: None, tag: 0 },
            AbiEnumVariant { name: "TooSmall".to_owned(), payload: None, tag: 1 },
        ],
        doc: None,
    });
    let sample = m.add_struct(AbiStruct {
        name: "Sample".to_owned(),
        fields: vec![
            AbiField { name: "id".to_owned(), ty: AbiType::U32, doc: None },
            AbiField { name: "score".to_owned(), ty: AbiType::F64, doc: None },
            AbiField { name: "tag".to_owned(), ty: AbiType::Enum(err_enum), doc: None },
        ],
        doc: None,
    });
    let handle = m.add_handle(OpaqueHandle {
        name: "Session".to_owned(),
        destroy_symbol: "slime_p04_session_destroy".to_owned(),
        doc: Some("Opaque session handle.".to_owned()),
    });
    m.add_function(AbiFunc {
        name: "cb_call".to_owned(),
        export_symbol: "slime_p04_cb_call".to_owned(),
        params: vec![
            AbiParam {
                name: "cb".to_owned(),
                ty: AbiType::Callback {
                    params: vec![AbiType::I32],
                    ret: Box::new(AbiType::I32),
                    thread_safe: true,
                    reentrant: false,
                },
            },
            AbiParam {
                name: "done".to_owned(),
                ty: AbiType::AsyncCompletion {
                    result: Box::new(AbiType::Struct(sample)),
                },
            },
            AbiParam { name: "buf".to_owned(), ty: AbiType::CallerBuffer },
            AbiParam { name: "owned".to_owned(), ty: AbiType::OwnedBuffer },
            AbiParam { name: "err".to_owned(), ty: AbiType::AbiError },
            AbiParam { name: "text".to_owned(), ty: AbiType::Str },
            AbiParam {
                name: "vals".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false },
            },
        ],
        ret: AbiType::Handle(handle),
        no_alloc: false,
        doc: None,
    });
    m
}

#[test]
fn c11_cpp17_and_wasm32_full_abi_v1_headers_compile_and_execute() {
    let dir = CleanDir(temp_dir("headers"));
    let m = full_boundary_module();
    let rt_abi = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");

    let c64 = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    })
    .expect("emit C64");
    let cpp64 = emit_cpp_header(&m, &CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    }, "p04_boundary.h")
    .expect("emit C++17");
    let c32 = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::WASM32,
        include_runtime_header: false,
        emit_static_asserts: true,
    })
    .expect("emit C32");

    assert!(c64.contains(&format!("#define SLIME_ABI_VERSION {SLIME_ABI_VERSION}u")));
    assert!(c64.contains("SLIME_P04_BOUNDARY_ABI_DIGEST"));

    fs::write(dir.0.join("p04_boundary.h"), &c64).expect("write h64");
    fs::write(dir.0.join("p04_boundary.hpp"), &cpp64).expect("write hpp");
    fs::write(dir.0.join("p04_boundary_32.h"), &c32).expect("write h32");

    // Verify 32-bit layout static_asserts pass under clang --target=wasm32-unknown-unknown.
    let c32_src = dir.0.join("check32.c");
    let c32_obj = dir.0.join("check32.o");
    fs::write(&c32_src, "#include \"p04_boundary_32.h\"\nint ok(void) { return (int)sizeof(SlimeOwnedBuffer); }\n").expect("write check32.c");
    let out32 = Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-c"])
        .arg(format!("-I{}", dir.0.display()))
        .arg(&c32_src)
        .arg("-o")
        .arg(&c32_obj)
        .output()
        .expect("clang wasm32");
    assert!(out32.status.success(), "wasm32 failed:\n{}", String::from_utf8_lossy(&out32.stderr));

    // Compile C11 fixture including BOTH slime_abi_v1.h and generated header (no redef conflicts).
    let c_impl = dir.0.join("impl.c");
    let c_obj = dir.0.join("impl.o");
    fs::write(
        &c_impl,
        r#"
#include "slime_abi_v1.h"
#include "p04_boundary.h"
static int g_destroyed = 0;
void slime_p04_session_destroy(Session h) { (void)h; g_destroyed++; }
int p04_destroyed_count(void) { return g_destroyed; }
"#,
    )
    .expect("write impl.c");
    let c_out = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pedantic", "-c"])
        .arg(format!("-I{}", rt_abi.display()))
        .arg(format!("-I{}", dir.0.display()))
        .arg(&c_impl)
        .arg("-o")
        .arg(&c_obj)
        .output()
        .expect("clang C11");
    assert!(c_out.status.success(), "C11 impl failed:\n{}", String::from_utf8_lossy(&c_out.stderr));

    // Compile & execute C++17 driver exercising zero-copy string_view, SliceView, RAII owner, and boundary catch.
    let cpp_drv = dir.0.join("driver.cpp");
    let exe = dir.0.join("driver");
    fs::write(
        &cpp_drv,
        r#"
#include "p04_boundary.hpp"
#include <cassert>
#include <stdexcept>
extern "C" int p04_destroyed_count(void);
int main() {
    using namespace slime::p04_boundary;
    constexpr char nul_buf[4] = { 'a', '\0', 'b', 'c' };
    std::string_view sv(nul_buf, 4);
    SlimeStr ss = to_slime_str(sv);
    assert(to_string_view(ss) == sv && to_string_view(ss).data() == nul_buf);
    const uint8_t arr[3] = { 10, 20, 30 };
    SlimeSlice_U8 sl = { arr, 3 };
    auto view = view_of(sl);
    assert(view.size() == 3 && view.at(1) == 20 && !view.at(3).has_value());
    {
        SessionOwner s(Session{ 7u });
        SessionOwner s2 = std::move(s);
        assert(!s.valid() && s2.valid());
    }
    assert(p04_destroyed_count() == 1);
    int err_code = 0;
    SLIME_CPP_BOUNDARY_BEGIN
        throw std::runtime_error("boom");
    SLIME_CPP_BOUNDARY_END(&err_code);
    assert(err_code == 16);
    return 0;
}
"#,
    )
    .expect("write driver.cpp");
    let cpp_out = Command::new("clang++")
        .args(["-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror", "-pedantic"])
        .arg(format!("-I{}", dir.0.display()))
        .arg(&cpp_drv)
        .arg(&c_obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang++ C++17");
    assert!(cpp_out.status.success(), "C++17 driver failed:\n{}", String::from_utf8_lossy(&cpp_out.stderr));
    let run = Command::new(&exe).output().expect("run driver");
    assert!(run.status.success(), "driver failed");
}

#[test]
fn abi_compatibility_and_digest_reject_every_breaking_change() {
    let base = full_boundary_module();
    assert!(check_abi_compatibility(&base, &base, TargetAbi::NATIVE64).is_ok());
    let base_digest = base.abi_digest(TargetAbi::NATIVE64).expect("digest");
    assert_ne!(base_digest, base.abi_digest(TargetAbi::WASM32).expect("digest32"));

    // 1. Struct field type change
    let mut m_field = base.clone();
    m_field.structs[0].fields[0].ty = AbiType::I32;
    assert!(check_abi_compatibility(&base, &m_field, TargetAbi::NATIVE64).is_err());
    assert_ne!(base_digest, m_field.abi_digest(TargetAbi::NATIVE64).expect("field digest"));

    // 2. Enum tag change
    let mut m_tag = base.clone();
    m_tag.enums[0].variants[1].tag = 99;
    assert!(check_abi_compatibility(&base, &m_tag, TargetAbi::NATIVE64).is_err());
    assert_ne!(base_digest, m_tag.abi_digest(TargetAbi::NATIVE64).expect("tag digest"));

    // 3. Handle destructor change
    let mut m_dtor = base.clone();
    m_dtor.handles[0].destroy_symbol = "slime_other_destroy".to_owned();
    assert!(check_abi_compatibility(&base, &m_dtor, TargetAbi::NATIVE64).is_err());

    // 4. Slice mutability flip
    let mut m_mut = base.clone();
    if let AbiType::Slice { mutable, .. } = &mut m_mut.functions[0].params[6].ty {
        *mutable = true;
    }
    assert!(check_abi_compatibility(&base, &m_mut, TargetAbi::NATIVE64).is_err());

    // 5. Callback thread-safety change
    let mut m_cb = base.clone();
    if let AbiType::Callback { thread_safe, .. } = &mut m_cb.functions[0].params[0].ty {
        *thread_safe = false;
    }
    assert!(check_abi_compatibility(&base, &m_cb, TargetAbi::NATIVE64).is_err());

    // 6. Dropped @no_alloc guarantee
    let mut strict = base.clone();
    strict.functions[0].no_alloc = true;
    let mut relaxed = strict.clone();
    relaxed.functions[0].no_alloc = false;
    assert!(check_abi_compatibility(&strict, &relaxed, TargetAbi::NATIVE64).is_err());
    assert!(check_abi_compatibility(&relaxed, &strict, TargetAbi::NATIVE64).is_ok());
}

#[test]
fn bind_emits_ownership_notes_union_variants_variadic_params_and_parses_real_headers() {
    let dir = CleanDir(temp_dir("bind_extra"));
    let hdr = dir.0.join("rich.h");
    fs::write(
        &hdr,
        r#"
#include <stdint.h>
#define FLAG_A (1 << 0)
#define FLAG_B (FLAG_A * 4)
#define FLAG_C (FLAG_B > 2 ? 0b1010 : 0)
#define FLAG_D ((unsigned int)FLAG_C + 1)
typedef struct RichHandle RichHandle;
typedef union RichValue {
    uint32_t as_u32;
    double as_f64;
} RichValue;
RichHandle *rich_create(const uint8_t *name, RichHandle **out_alt);
void rich_destroy(RichHandle *h);
void rich_log(const char *fmt, ...);
"#,
    )
    .expect("write rich.h");
    let mut opts = BindOptions::new(&hdr, "rich_sys", dir.0.join("out"));
    opts.target_abi = TargetAbi::NATIVE64;
    opts.target_triple = Some("x86_64-pc-windows-msvc".to_owned());
    let res = bind_header(&opts).expect("bind rich.h");
    assert!(res.slime_source.contains("//   variant `as_u32`: u32"));
    assert!(res.slime_source.contains("// proposed ownership:"));
    assert!(res.slime_source.contains("owned_consumed"));
    assert!(res.slime_source.contains("owned_out_transfer"));
    assert!(res
        .header
        .skipped
        .iter()
        .any(|s| s.name == "rich_log" && s.reason.contains("fixed params:")));
    assert_eq!(
        res.header.constants.iter().find(|c| c.name == "FLAG_D").map(|c| c.value),
        Some(11)
    );
    let parsed = slime_syntax::parse(FileId(0), &res.slime_source);
    assert!(parsed.diagnostics.is_empty(), "diagnostics: {:?}", parsed.diagnostics);

    // Real installed headers (libpng + OpenSSL + sqlite3 + zlib) parse cleanly.
    let sdk = Command::new("xcrun").arg("--show-sdk-path").output().ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()));
    let mut headers: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    if let Some(s) = sdk {
        for name in ["sqlite3.h", "zlib.h"] {
            let p = s.join("usr/include").join(name);
            if p.exists() {
                headers.push((p, vec![]));
            }
        }
    }
    for (p, inc) in [
        ("/opt/homebrew/include/png.h", "/opt/homebrew/include"),
        ("/opt/homebrew/include/openssl/ssl.h", "/opt/homebrew/include"),
    ] {
        let pb = PathBuf::from(p);
        if pb.exists() {
            headers.push((pb, vec![PathBuf::from(inc)]));
        }
    }
    for (path, incs) in headers {
        let mut o = BindOptions::new(&path, "real_pkg", dir.0.join("real_out"));
        o.include_dirs = incs;
        let bound = bind_header(&o).expect("bind real header");
        let p = slime_syntax::parse(FileId(0), &bound.slime_source);
        assert!(
            p.diagnostics.is_empty(),
            "parse diagnostics for {}:\n{:?}",
            path.display(),
            p.diagnostics.as_slice().iter().take(5).collect::<Vec<_>>()
        );
    }

    // Regenerated runtime/slime-rt-bindings/src/lib.slime must also parse cleanly.
    let binding_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-bindings/src/lib.slime");
    let binding_src = fs::read_to_string(&binding_path).expect("read lib.slime");
    let parsed_b = slime_syntax::parse(FileId(0), &binding_src);
    assert!(
        parsed_b.diagnostics.is_empty(),
        "lib.slime parse errors: {:?}",
        parsed_b.diagnostics.as_slice().iter().take(5).collect::<Vec<_>>()
    );
}
