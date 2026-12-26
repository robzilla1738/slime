//! Integration tests for T13 Phase A (`bind.rs` and `audit.rs`).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_diagnostics::FileId;
use slime_interop::{
    bind_header, bind_header_to_package, build_audit_report, format_audit_human,
    format_audit_json, parse_clang_ast_json, AuditFidelity, AuditPackage, AuditParam, AuditSymbol,
    BindOptions, PointerKind, TargetAbi,
};

fn macos_sdk_include(name: &str) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("xcrun").arg("--show-sdk-path").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let sdk = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let p = PathBuf::from(sdk).join("usr/include").join(name);
    p.exists().then_some(p)
}

fn assert_parses_cleanly(label: &str, src: &str) {
    let parsed = slime_syntax::parse(FileId(0), src);
    assert!(
        parsed.diagnostics.is_empty(),
        "{label} failed to parse ({} diagnostics):\n{}\n--- first 80 lines ---\n{}",
        parsed.diagnostics.len(),
        parsed
            .diagnostics
            .as_slice()
            .iter()
            .take(10)
            .map(|d| format!("{:?}: {} @{:?}", d.code, d.message, d.labels.first().map(|l| l.span)))
            .collect::<Vec<_>>()
            .join("\n"),
        src.lines().take(80).collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn binds_macos_sqlite3_header_with_linear_handles_and_clean_parse() {
    let Some(header) = macos_sdk_include("sqlite3.h") else {
        eprintln!("skipping sqlite3.h test: SDK header unavailable");
        return;
    };
    let mut opts = BindOptions::new(&header, "sqlite3_sys", env::temp_dir().join("sqlite3_sys"));
    opts.link_lib = Some("sqlite3".to_owned());
    let res = bind_header(&opts).expect("bind sqlite3.h");

    assert_parses_cleanly("sqlite3_sys", &res.slime_source);
    assert!(res.manifest_toml.contains("trusted = true"));
    assert!(res.manifest_toml.contains("links = [\"sqlite3\"]"));

    // @linear wrappers for sqlite3 and sqlite3_stmt
    let sqlite3_pair = res
        .header
        .linear_handles
        .iter()
        .find(|h| h.handle_type == "sqlite3")
        .expect("missing @linear wrapper for sqlite3");
    assert_eq!(sqlite3_pair.destructor, "sqlite3_close");
    assert!(sqlite3_pair.constructors.iter().any(|c| c == "sqlite3_open"));
    assert!(sqlite3_pair
        .constructors
        .iter()
        .any(|c| c == "sqlite3_open_v2"));

    let stmt_pair = res
        .header
        .linear_handles
        .iter()
        .find(|h| h.handle_type == "sqlite3_stmt")
        .expect("missing @linear wrapper for sqlite3_stmt");
    assert_eq!(stmt_pair.destructor, "sqlite3_finalize");
    assert!(stmt_pair
        .constructors
        .iter()
        .any(|c| c.starts_with("sqlite3_prepare")));

    // Macro constants incl. dependent bitwise expression.
    let ok = res
        .header
        .constants
        .iter()
        .find(|c| c.name == "SQLITE_OK")
        .expect("SQLITE_OK missing");
    assert_eq!(ok.value, 0);
    let abort_rb = res
        .header
        .constants
        .iter()
        .find(|c| c.name == "SQLITE_ABORT_ROLLBACK")
        .expect("SQLITE_ABORT_ROLLBACK missing");
    assert_eq!(abort_rb.value, 4 | (2 << 8));

    // Variadic function skipped cleanly.
    assert!(res
        .header
        .skipped
        .iter()
        .any(|s| s.name == "sqlite3_mprintf" && s.reason.contains("variadic")));

    // Audit fidelity classification.
    let pkg = &res.audit.trusted_packages[0];
    let libver = pkg
        .symbols
        .iter()
        .find(|s| s.name == "sqlite3_libversion")
        .expect("sqlite3_libversion missing");
    assert_eq!(libver.fidelity, AuditFidelity::ValueLogged);
    let open = pkg
        .symbols
        .iter()
        .find(|s| s.name == "sqlite3_open")
        .expect("sqlite3_open missing");
    assert_eq!(open.fidelity, AuditFidelity::BoundaryTainted);
    assert!(open.has_mut_ptr);
    assert_eq!(res.audit.overall_fidelity, AuditFidelity::BoundaryTainted);

    let json = format_audit_json(&res.audit);
    assert!(json.contains("\"overall_fidelity\": \"boundary_tainted\""));
    assert!(json.contains("\"sqlite3_open\""));
    assert!(format_audit_human(&res.audit).contains("Sqlite3Handle"));
}

#[test]
fn binds_macos_zlib_header_with_struct_layout_and_linear_handles() {
    let Some(header) = macos_sdk_include("zlib.h") else {
        eprintln!("skipping zlib.h test: SDK header unavailable");
        return;
    };
    let mut opts = BindOptions::new(&header, "zlib_sys", env::temp_dir().join("zlib_sys"));
    opts.link_lib = Some("z".to_owned());
    let res = bind_header(&opts).expect("bind zlib.h");

    assert_parses_cleanly("zlib_sys", &res.slime_source);

    let zstream = res
        .header
        .structs
        .iter()
        .find(|s| s.name == "z_stream_s")
        .expect("z_stream_s missing");
    assert!(!zstream.is_opaque);
    assert!(zstream.layout.as_ref().is_some_and(|l| l.size >= 64 && l.complete));

    // Lifecycle pairs: deflate/inflate init/end and gzopen/gzclose.
    assert!(res
        .header
        .linear_handles
        .iter()
        .any(|h| h.handle_type == "gzFile_s" && h.destructor == "gzclose"));
    assert!(res
        .header
        .linear_handles
        .iter()
        .any(|h| h.handle_type == "z_stream_s"
            && (h.destructor == "deflateEnd" || h.destructor == "inflateEnd")));

    // Constants
    assert!(res.header.constants.iter().any(|c| c.name == "Z_OK" && c.value == 0));
    assert!(res
        .header
        .constants
        .iter()
        .any(|c| c.name == "Z_STREAM_END" && c.value == 1));
}

#[test]
fn binds_sdl3_shaped_fixture_and_writes_trusted_package() {
    let dir = env::temp_dir().join(format!("slime_bind_sdl3_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create fixture dir");
    let header_path = dir.join("SDL3_mini.h");
    fs::write(
        &header_path,
        r#"
#pragma once
#include <stdint.h>

#define SDL_INIT_VIDEO 0x00000020u
#define SDL_INIT_EVENTS 0x00004000u
#define SDL_INIT_ALL (SDL_INIT_VIDEO | SDL_INIT_EVENTS)

typedef struct SDL_Window SDL_Window;
typedef struct SDL_Renderer SDL_Renderer;

typedef struct SDL_Rect {
    int x;
    int y;
    int w;
    int h;
} SDL_Rect;

typedef struct SDL_Padded {
    uint8_t tag;
    uint32_t id;
    uint8_t payload[16];
    int type;
} SDL_Padded;

typedef union SDL_Event {
    uint32_t type;
    uint8_t padding[56];
} SDL_Event;

typedef enum SDL_EventType {
    SDL_EVENT_ERR = -1,
    SDL_EVENT_QUIT = 0x100,
    SDL_EVENT_KEY_DOWN = 0x300
} SDL_EventType;

typedef void (*SDL_LogOutputFunction)(void *userdata, int category, const char *message);

SDL_Window *SDL_CreateWindow(const char *title, int w, int h, uint64_t flags);
void SDL_DestroyWindow(SDL_Window *window);
SDL_Renderer *SDL_CreateRenderer(SDL_Window *window, const char *name);
void SDL_DestroyRenderer(SDL_Renderer *renderer);
uint64_t SDL_GetTicks(void);
int SDL_GetWindowSize(SDL_Window *window, int *w, int *h);
void SDL_SetLogOutputFunction(SDL_LogOutputFunction callback, void *userdata);
void SDL_Log(const char *fmt, ...);
const char *SDL_GetError(void);
"#,
    )
    .expect("write SDL3 fixture header");

    let pkg_dir = dir.join("sdl3_pkg");
    let mut opts = BindOptions::new(&header_path, "sdl3_sys", &pkg_dir);
    opts.link_lib = Some("SDL3".to_owned());
    let res = bind_header_to_package(&opts).expect("bind SDL3 fixture");

    assert!(pkg_dir.join("slime.toml").exists());
    assert!(pkg_dir.join("src/lib.slime").exists());
    assert_parses_cleanly("sdl3_sys", &res.slime_source);

    // Exact C11 layouts.
    let rect = res
        .header
        .structs
        .iter()
        .find(|s| s.name == "SDL_Rect")
        .expect("SDL_Rect missing");
    assert_eq!(rect.layout.as_ref().expect("layout").size, 16);
    assert_eq!(rect.layout.as_ref().expect("layout").align, 4);

    let padded = res
        .header
        .structs
        .iter()
        .find(|s| s.name == "SDL_Padded")
        .expect("SDL_Padded missing");
    assert_eq!(padded.fields[0].offset, 0);
    assert_eq!(padded.fields[1].offset, 4);
    assert_eq!(padded.fields[1].padding_before, 3);
    assert_eq!(padded.fields[2].offset, 8);
    assert_eq!(padded.fields[3].offset, 24);
    assert_eq!(padded.layout.as_ref().expect("layout").size, 28);
    // Keyword field `type` sanitized cleanly.
    assert!(res.slime_source.contains("c_type: i32"));

    let ev_union = res
        .header
        .structs
        .iter()
        .find(|s| s.name == "SDL_Event")
        .expect("SDL_Event union missing");
    assert!(ev_union.is_union);
    assert_eq!(ev_union.layout.as_ref().expect("layout").size, 56);

    // Enum values incl. negative & hex.
    let ev_enum = res
        .header
        .enums
        .iter()
        .find(|e| e.name == "SDL_EventType")
        .expect("SDL_EventType missing");
    assert!(ev_enum.variants.contains(&("SDL_EVENT_ERR".to_owned(), -1)));
    assert!(ev_enum
        .variants
        .contains(&("SDL_EVENT_QUIT".to_owned(), 0x100)));

    // Macro expression.
    assert!(res
        .header
        .constants
        .iter()
        .any(|c| c.name == "SDL_INIT_ALL" && c.value == 0x4020));

    // @linear wrappers.
    assert!(res
        .header
        .linear_handles
        .iter()
        .any(|h| h.wrapper_name == "SDLWindowHandle"
            && h.constructors == vec!["SDL_CreateWindow".to_owned()]
            && h.destructor == "SDL_DestroyWindow"));
    assert!(res
        .header
        .linear_handles
        .iter()
        .any(|h| h.wrapper_name == "SDLRendererHandle"
            && h.constructors == vec!["SDL_CreateRenderer".to_owned()]
            && h.destructor == "SDL_DestroyRenderer"));

    // Pointer mapping & variadic skipping.
    assert!(res.slime_source.contains("title: Ptr<u8>"));
    assert!(res.slime_source.contains("w: MutPtr<i32>"));
    assert!(res
        .header
        .skipped
        .iter()
        .any(|s| s.name == "SDL_Log" && s.reason.contains("variadic")));

    // Fidelity tags.
    let ticks = res
        .header
        .functions
        .iter()
        .find(|f| f.name == "SDL_GetTicks")
        .expect("SDL_GetTicks");
    assert_eq!(ticks.fidelity, AuditFidelity::ValueLogged);
    let get_err = res
        .header
        .functions
        .iter()
        .find(|f| f.name == "SDL_GetError")
        .expect("SDL_GetError");
    assert_eq!(get_err.fidelity, AuditFidelity::ValueLogged);
    let get_sz = res
        .header
        .functions
        .iter()
        .find(|f| f.name == "SDL_GetWindowSize")
        .expect("SDL_GetWindowSize");
    assert_eq!(get_sz.fidelity, AuditFidelity::BoundaryTainted);
    let set_cb = res
        .header
        .functions
        .iter()
        .find(|f| f.name == "SDL_SetLogOutputFunction")
        .expect("SDL_SetLogOutputFunction");
    assert!(set_cb.has_callback);
    assert_eq!(set_cb.fidelity, AuditFidelity::BoundaryTainted);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_filters_untrusted_and_tracks_fidelity_aggregation() {
    let pure_pkg = AuditPackage {
        name: "beta_pure".to_owned(),
        trusted: true,
        source_header: None,
        capabilities: vec!["BetaCap".to_owned()],
        symbols: vec![AuditSymbol {
            name: "beta_hash".to_owned(),
            params: vec![AuditParam {
                name: "data".to_owned(),
                ty: "Ptr<u8>".to_owned(),
                pointer_kind: Some(PointerKind::ConstPtr),
            }],
            ret_ty: "u64".to_owned(),
            ret_pointer_kind: None,
            raw_ptr_count: 1,
            has_mut_ptr: false,
            has_callback: false,
            capability: Some("BetaCap".to_owned()),
            fidelity: AuditFidelity::ValueLogged,
            reason: "read-only pointer".to_owned(),
        }],
        linear_handles: Vec::new(),
        skipped_symbols: Vec::new(),
    };
    let untrusted_empty = AuditPackage {
        name: "safe_lib".to_owned(),
        trusted: false,
        source_header: None,
        capabilities: Vec::new(),
        symbols: Vec::new(),
        linear_handles: Vec::new(),
        skipped_symbols: Vec::new(),
    };
    let r1 = build_audit_report(vec![pure_pkg.clone(), untrusted_empty]);
    assert_eq!(r1.trusted_packages.len(), 1);
    assert_eq!(r1.overall_fidelity, AuditFidelity::ValueLogged);
    assert_eq!(r1.value_logged_count, 1);
    assert_eq!(r1.boundary_tainted_count, 0);

    let tainted_pkg = AuditPackage {
        name: "alpha_mut".to_owned(),
        trusted: true,
        source_header: Some("alpha.h".to_owned()),
        capabilities: vec!["AlphaCap".to_owned()],
        symbols: vec![AuditSymbol {
            name: "alpha_fill".to_owned(),
            params: vec![AuditParam {
                name: "out".to_owned(),
                ty: "MutPtr<u8>".to_owned(),
                pointer_kind: Some(PointerKind::MutPtr),
            }],
            ret_ty: "()".to_owned(),
            ret_pointer_kind: None,
            raw_ptr_count: 1,
            has_mut_ptr: true,
            has_callback: false,
            capability: Some("AlphaCap".to_owned()),
            fidelity: AuditFidelity::BoundaryTainted,
            reason: "mut ptr".to_owned(),
        }],
        linear_handles: vec!["AlphaHandle".to_owned()],
        skipped_symbols: vec!["alpha_printf".to_owned()],
    };
    let r2 = build_audit_report(vec![pure_pkg, tainted_pkg]);
    assert_eq!(r2.trusted_packages[0].name, "alpha_mut");
    assert_eq!(r2.trusted_packages[1].name, "beta_pure");
    assert_eq!(r2.overall_fidelity, AuditFidelity::BoundaryTainted);
    let json = format_audit_json(&r2);
    assert!(json.contains("\"schema_version\": 1"));
    assert!(json.contains("\"value_logged_count\": 1"));
    assert!(json.contains("\"boundary_tainted_count\": 1"));
}

#[test]
fn parse_clang_ast_json_rejects_malformed_input() {
    assert!(parse_clang_ast_json("{not json", "a.h", "a", TargetAbi::NATIVE64, false).is_err());
    assert!(parse_clang_ast_json("{}", "a.h", "a", TargetAbi::NATIVE64, false).is_err());
    let deep = format!("{}{}", "[".repeat(300), "]".repeat(300));
    assert!(parse_clang_ast_json(&deep, "a.h", "a", TargetAbi::NATIVE64, false).is_err());
}
