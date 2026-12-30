//! Safe Rust cartridge crate emitter (`Cargo.toml`, `build.rs`, `src/lib.rs`).
//!
//! All `unsafe` FFI calls are encapsulated inside the generated wrapper crate so
//! downstream Cargo workspaces can embed Slime libraries with
//! `#![forbid(unsafe_code)]`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::abi::{
    AbiError, AbiType, ExportModule, LayoutContext, TargetAbi, SLIME_ABI_VERSION,
    SLIME_ABI_VERSION_MAJOR, SLIME_ABI_VERSION_MINOR, SLIME_ABI_VERSION_PATCH,
};
use crate::c_emit::{uses_abi_v1_type, validate_c_names, validate_native_handles};
use crate::Passing;

/// Configuration options for [`emit_rust_cartridge`].
#[derive(Debug, Clone)]
pub struct RustEmitOptions {
    /// Static archive stem without `lib` prefix or `.a`/`.lib` suffix.
    pub link_lib_name: String,
    /// Target ABI layout used for compile-time size/align/offset assertions.
    pub target: TargetAbi,
    /// Emit compile-time `size_of`, `align_of`, and `offset_of!` assertions.
    pub emit_layout_asserts: bool,
}

impl Default for RustEmitOptions {
    fn default() -> Self {
        Self {
            link_lib_name: String::new(),
            target: TargetAbi::NATIVE64,
            emit_layout_asserts: true,
        }
    }
}

/// Generated files comprising a standalone safe Rust wrapper crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustCartridgeFiles {
    /// `Cargo.toml` manifest for the wrapper crate.
    pub cargo_toml: String,
    /// `build.rs` script linking the static Slime archive.
    pub build_rs: String,
    /// `src/lib.rs` exposing safe Rust types, slices, `Result`, and RAII handles.
    pub lib_rs: String,
}

/// Emits a standalone Rust wrapper crate for `module`.
pub fn emit_rust_cartridge(
    module: &ExportModule,
    options: &RustEmitOptions,
    passing: impl Fn(&str, usize) -> Passing,
    record_layout: impl Fn(&str) -> Option<(u32, u32)>,
) -> Result<RustCartridgeFiles, AbiError> {
    module.validate()?;
    validate_c_names(module)?;

    let handles = validate_native_handles(module, &record_layout)?;
    let layouts = LayoutContext {
        module,
        handles: &handles,
    };
    let abi_digest = module.abi_digest_with_handles(options.target, &handles)?;
    let lib_name = if options.link_lib_name.is_empty() {
        module.name.as_str()
    } else {
        let candidate = options.link_lib_name.as_str();
        if candidate
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || matches!(b, b'"' | b'\\' | b'/' | b' ' | b'\t'))
        {
            return Err(AbiError::InvalidIdent {
                kind: "link_lib",
                name: candidate.to_owned(),
            });
        }
        candidate
    };
    validate_no_nested_nondirect_slices(module)?;
    let crate_name = rs_crate_name(&module.name);
    let lib_env_key = format!(
        "SLIME_{}_LIB_DIR",
        crate_name.to_ascii_uppercase()
    );
    let header_name = format!("{lib_name}.h");
    let exports_toml = module
        .functions
        .iter()
        .map(|f| format!("\"{}\"", escape_toml_str(&f.export_symbol)))
        .collect::<Vec<_>>()
        .join(", ");
    let no_alloc_toml = module
        .functions
        .iter()
        .filter(|f| f.no_alloc)
        .map(|f| format!("\"{}\"", escape_toml_str(&f.export_symbol)))
        .collect::<Vec<_>>()
        .join(", ");
    let ptr_bits = options.target.ptr_bytes * 8;
    let lib_name_toml = escape_toml_str(lib_name);
    let header_name_toml = escape_toml_str(&header_name);

    let cargo_toml = format!(
        "[package]\n\
         name = \"{crate_name}\"\n\
         version = \"0.1.0\"\n\
         edition = \"2021\"\n\
         rust-version = \"1.80\"\n\
         build = \"build.rs\"\n\
         \n\
         [lib]\n\
         name = \"{crate_name}\"\n\
         path = \"src/lib.rs\"\n\
         \n\
         [package.metadata.slime]\n\
         abi_version = \"{SLIME_ABI_VERSION_MAJOR}.{SLIME_ABI_VERSION_MINOR}.{SLIME_ABI_VERSION_PATCH}\"\n\
         abi_version_packed = {SLIME_ABI_VERSION}\n\
         abi_digest = \"0x{abi_digest:016x}\"\n\
         ptr_bytes = {}\n\
         link_lib = \"{lib_name_toml}\"\n\
         header = \"{header_name_toml}\"\n\
         exports = [{exports_toml}]\n\
         no_alloc_exports = [{no_alloc_toml}]\n",
        options.target.ptr_bytes
    );

    let build_rs = format!(
        "fn main() {{\n\
         \x20   let target_bits = std::env::var(\"CARGO_CFG_TARGET_POINTER_WIDTH\").unwrap_or_default();\n\
         \x20   if !target_bits.is_empty() && target_bits != \"{ptr_bits}\" {{\n\
         \x20       panic!(\"Slime ABI pointer-width mismatch: artifact built for {ptr_bits}-bit, target is {{target_bits}}-bit\");\n\
         \x20   }}\n\
         \x20   println!(\"cargo:rerun-if-env-changed={lib_env_key}\");\n\
         \x20   let dir = std::env::var(\"{lib_env_key}\")\n\
         \x20       .ok()\n\
         \x20       .filter(|s| !s.is_empty())\n\
         \x20       .unwrap_or_else(|| std::env::var(\"CARGO_MANIFEST_DIR\").expect(\"CARGO_MANIFEST_DIR\"));\n\
         \x20   let base = std::path::Path::new(&dir);\n\
         \x20   println!(\"cargo:rustc-link-search=native={{dir}}\");\n\
         \x20   println!(\"cargo:rustc-link-lib=static={lib_name_toml}\");\n\
         \x20   println!(\"cargo:rerun-if-changed={{}}\", base.join(\"{header_name_toml}\").display());\n\
         \x20   let debug_sidecar = base.join(\"lib{lib_name_toml}.o.debug\");\n\
         \x20   if debug_sidecar.exists() {{\n\
         \x20       println!(\"cargo:rerun-if-changed={{}}\", debug_sidecar.display());\n\
         \x20       println!(\"cargo:metadata=debug_symbols={{}}\", debug_sidecar.display());\n\
         \x20   }}\n\
         \x20   if std::env::var(\"CARGO_CFG_TARGET_ENV\").as_deref() == Ok(\"msvc\") {{\n\
         \x20       println!(\"cargo:rerun-if-changed={{}}\", base.join(\"{lib_name_toml}.lib\").display());\n\
         \x20   }} else {{\n\
         \x20       println!(\"cargo:rerun-if-changed={{}}\", base.join(\"lib{lib_name_toml}.a\").display());\n\
         \x20       if std::env::var(\"CARGO_CFG_TARGET_FAMILY\").as_deref() == Ok(\"unix\") {{\n\
         \x20           println!(\"cargo:rustc-link-lib=dylib=m\");\n\
         \x20       }}\n\
         \x20   }}\n\
         \x20   println!(\"cargo:rustc-env=SLIME_ABI_VERSION={SLIME_ABI_VERSION_MAJOR}.{SLIME_ABI_VERSION_MINOR}.{SLIME_ABI_VERSION_PATCH}\");\n\
         \x20   println!(\"cargo:rustc-env=SLIME_ABI_VERSION_PACKED={SLIME_ABI_VERSION}\");\n\
         \x20   println!(\"cargo:rustc-env=SLIME_ABI_DIGEST=0x{abi_digest:016x}\");\n\
         \x20   println!(\"cargo:rustc-env=SLIME_ABI_PTR_BYTES={}\");\n\
         \x20   println!(\"cargo:include={{dir}}\");\n\
         \x20   println!(\"cargo:abi_version={SLIME_ABI_VERSION_MAJOR}.{SLIME_ABI_VERSION_MINOR}.{SLIME_ABI_VERSION_PATCH}\");\n\
         \x20   println!(\"cargo:abi_digest=0x{abi_digest:016x}\");\n\
         }}\n",
        options.target.ptr_bytes
    );

    let lib_rs = emit_lib_rs(&layouts, options, abi_digest, passing, &handles)?;
    Ok(RustCartridgeFiles {
        cargo_toml,
        build_rs,
        lib_rs,
    })
}

fn emit_lib_rs(
    layouts: &LayoutContext<'_>,
    options: &RustEmitOptions,
    abi_digest: u64,
    passing: impl Fn(&str, usize) -> Passing,
    handles: &[(usize, usize)],
) -> Result<String, AbiError> {
    let module = layouts.module;
    let native_records = !handles.is_empty();
    let needs_bridge = uses_abi_v1_type(module, |t| {
        matches!(t, AbiType::Callback { .. } | AbiType::AsyncCompletion { .. })
    });
    let mut out = String::with_capacity(8192);

    let _ = writeln!(
        out,
        "//! Generated by slime-interop for module `{}` — do not edit manually.",
        module.name
    );
    let _ = writeln!(
        out,
        "//! Exposes a safe Rust API; callers may enforce `#![forbid(unsafe_code)]`."
    );
    let _ = writeln!(out, "#![allow(non_camel_case_types, non_snake_case, dead_code, clippy::all)]");
    let _ = writeln!(out);

    // ABI v1 handshake metadata constants and borrow disclosure table.
    let _ = writeln!(out, "/// Packed major version of the Slime foreign boundary ABI.");
    let _ = writeln!(out, "pub const ABI_VERSION_MAJOR: u32 = {SLIME_ABI_VERSION_MAJOR};");
    let _ = writeln!(out, "/// Packed minor version of the Slime foreign boundary ABI.");
    let _ = writeln!(out, "pub const ABI_VERSION_MINOR: u32 = {SLIME_ABI_VERSION_MINOR};");
    let _ = writeln!(out, "/// Packed patch version of the Slime foreign boundary ABI.");
    let _ = writeln!(out, "pub const ABI_VERSION_PATCH: u32 = {SLIME_ABI_VERSION_PATCH};");
    let _ = writeln!(out, "/// Packed ABI v1 version integer matching `SLIME_ABI_VERSION_CURRENT`.");
    let _ = writeln!(out, "pub const ABI_VERSION: u32 = {SLIME_ABI_VERSION};");
    let _ = writeln!(out, "/// Deterministic FNV-1a interface digest for this artifact.");
    let _ = writeln!(out, "pub const ABI_DIGEST: u64 = 0x{abi_digest:016x};");
    let _ = writeln!(out, "/// Pointer width (in bytes) this artifact was compiled for.");
    let _ = writeln!(out, "pub const ABI_PTR_BYTES: usize = {};", options.target.ptr_bytes);
    let _ = writeln!(out);
    let _ = writeln!(out, "/// Validates caller expectations against this artifact's ABI v1 contract.");
    let _ = writeln!(
        out,
        "pub fn check_abi_compatibility(expected_version: u32, expected_digest: u64, expected_ptr_bytes: usize) -> Result<(), &'static str> {{"
    );
    let _ = writeln!(out, "    let exp_maj = (expected_version >> 22) & 0x3ff;");
    let _ = writeln!(out, "    let exp_min = (expected_version >> 12) & 0x3ff;");
    let _ = writeln!(out, "    if exp_maj != ABI_VERSION_MAJOR {{ return Err(\"ABI major version mismatch\"); }}");
    let _ = writeln!(out, "    if ABI_VERSION_MINOR < exp_min {{ return Err(\"ABI minor version older than required\"); }}");
    let _ = writeln!(out, "    if expected_ptr_bytes != ABI_PTR_BYTES {{ return Err(\"ABI pointer width mismatch\"); }}");
    let _ = writeln!(out, "    if expected_digest != ABI_DIGEST {{ return Err(\"ABI interface digest mismatch\"); }}");
    let _ = writeln!(out, "    Ok(())");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    let _ = writeln!(
        out,
        "/// Per-parameter borrow disclosure: `(function, param, \"zero_copy_borrow\" | \"converting_copy\")`."
    );
    let _ = writeln!(out, "pub const BORROW_REPORT: &[(&str, &str, &str)] = &[");
    for f in &module.functions {
        for p in &f.params {
            match &p.ty {
                AbiType::Str => {
                    let _ = writeln!(out, "    ({:?}, {:?}, \"zero_copy_borrow\"),", f.name, p.name);
                }
                AbiType::Slice { elem, .. } => {
                    let mode = if type_is_ffi_direct(module, elem) {
                        "zero_copy_borrow"
                    } else {
                        "converting_copy"
                    };
                    let _ = writeln!(out, "    ({:?}, {:?}, {:?}),", f.name, p.name, mode);
                }
                _ => {}
            }
        }
    }
    let _ = writeln!(out, "];");
    let _ = writeln!(out);

    // Core built-in math types.
    emit_math_types(&mut out, options.emit_layout_asserts);

    // Public enums (unit-only and tagged payload enums).
    for e in &module.enums {
        let has_borrow = e.variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_has_borrow(module, p))
        });
        let has_handle = e.variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_contains_handle(module, p))
        });
        let lt = if has_borrow { "<'a>" } else { "" };
        if let Some(doc) = &e.doc {
            let _ = writeln!(out, "/// {}", doc.replace('\n', " "));
        }
        if e.is_unit_only() {
            let _ = writeln!(out, "#[repr(i32)]");
            let _ = writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]");
            let _ = writeln!(out, "pub enum {} {{", e.name);
            for v in &e.variants {
                let _ = writeln!(out, "    {} = {},", rs_ident(&v.name), v.tag);
            }
            let _ = writeln!(out, "}}");
            let _ = writeln!(out, "impl {} {{", e.name);
            let _ = writeln!(out, "    pub(crate) fn from_tag(tag: i32) -> Self {{");
            let _ = writeln!(out, "        match tag {{");
            for v in &e.variants {
                let _ = writeln!(out, "            {} => Self::{},", v.tag, rs_ident(&v.name));
            }
            let _ = writeln!(
                out,
                "            _ => panic!(\"Slime ABI error: invalid {} tag {{tag}}\"),",
                e.name
            );
            let _ = writeln!(out, "        }}");
            let _ = writeln!(out, "    }}");
            let _ = writeln!(out, "}}");
        } else {
            if !has_handle {
                let _ = writeln!(out, "#[derive(Debug, PartialEq)]");
            }
            let _ = writeln!(out, "pub enum {}{lt} {{", e.name);
            for v in &e.variants {
                match &v.payload {
                    Some(p) => {
                        let _ = writeln!(out, "    {}({}),", rs_ident(&v.name), rs_type_name(module, p, has_borrow));
                    }
                    None => {
                        let _ = writeln!(out, "    {},", rs_ident(&v.name));
                    }
                }
            }
            let _ = writeln!(out, "}}");
        }
        let _ = writeln!(out);
    }

    // Public structs.
    for (idx, s) in module.structs.iter().enumerate() {
        let direct = struct_is_ffi_direct(module, idx);
        let has_borrow = s.fields.iter().any(|f| type_has_borrow(module, &f.ty));
        let has_mut_slice = s.fields.iter().any(|f| type_has_mut_slice(module, &f.ty));
        let has_handle = s.fields.iter().any(|f| type_contains_handle(module, &f.ty));
        let lt = if has_borrow { "<'a>" } else { "" };
        if let Some(doc) = &s.doc {
            let _ = writeln!(out, "/// {}", doc.replace('\n', " "));
        }
        if direct {
            let _ = writeln!(out, "#[repr(C)]");
            let _ = writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq)]");
        } else if !has_mut_slice && !has_handle {
            let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq)]");
        } else if !has_handle {
            let _ = writeln!(out, "#[derive(Debug, PartialEq)]");
        }
        let _ = writeln!(out, "pub struct {}{lt} {{", s.name);
        for f in &s.fields {
            if let Some(doc) = &f.doc {
                let _ = writeln!(out, "    /// {}", doc.replace('\n', " "));
            }
            let _ = writeln!(
                out,
                "    pub {}: {},",
                rs_ident(&f.name),
                rs_type_name(module, &f.ty, has_borrow)
            );
        }
        let _ = writeln!(out, "}}");
        if direct && options.emit_layout_asserts {
            let l = layouts.of(&AbiType::Struct(crate::abi::StructId(idx)), options.target);
            emit_layout_asserts(&mut out, &s.name, l.size, l.align, &l.fields);
        }
        let _ = writeln!(out);
    }

    // Opaque RAII handles.
    for (id, h) in module.handles.iter().enumerate() {
        let (size, align) = handles[id];
        if let Some(doc) = &h.doc {
            let _ = writeln!(out, "/// {}", doc.replace('\n', " "));
        }
        let _ = writeln!(out, "pub struct {} {{", h.name);
        let _ = writeln!(out, "    raw: core::mem::MaybeUninit<ffi::Raw{}>,", h.name);
        let _ = writeln!(out, "    alive: bool,");
        let _ = writeln!(out, "    _not_send_sync: core::marker::PhantomData<*mut ()>,");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out, "impl {} {{", h.name);
        let _ = writeln!(out, "    pub(crate) fn from_raw(raw: ffi::Raw{}) -> Self {{", h.name);
        let _ = writeln!(out, "        Self {{ raw: core::mem::MaybeUninit::new(raw), alive: true, _not_send_sync: core::marker::PhantomData }}");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    pub(crate) fn into_raw(mut self) -> ffi::Raw{} {{", h.name);
        let _ = writeln!(out, "        assert!(self.alive, \"{} handle already consumed\");", h.name);
        let _ = writeln!(out, "        self.alive = false;");
        let _ = writeln!(out, "        unsafe {{ self.raw.assume_init_read() }}");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    pub(crate) fn as_ptr(&self) -> *const ffi::Raw{} {{", h.name);
        let _ = writeln!(out, "        assert!(self.alive, \"{} handle already consumed\");", h.name);
        let _ = writeln!(out, "        self.raw.as_ptr()");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    pub(crate) fn as_mut_ptr(&mut self) -> *mut ffi::Raw{} {{", h.name);
        let _ = writeln!(out, "        assert!(self.alive, \"{} handle already consumed\");", h.name);
        let _ = writeln!(out, "        self.raw.as_mut_ptr()");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    pub(crate) fn take_raw_ptr(&mut self) -> *mut ffi::Raw{} {{", h.name);
        let _ = writeln!(out, "        assert!(self.alive, \"{} handle already consumed\");", h.name);
        let _ = writeln!(out, "        self.alive = false;");
        let _ = writeln!(out, "        self.raw.as_mut_ptr()");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out, "impl Drop for {} {{", h.name);
        let _ = writeln!(out, "    fn drop(&mut self) {{");
        let _ = writeln!(out, "        if self.alive {{");
        let _ = writeln!(out, "            self.alive = false;");
        let _ = writeln!(out, "            unsafe {{ ffi::{}(self.raw.as_mut_ptr()); }}", h.destroy_symbol);
        let _ = writeln!(out, "        }}");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}");
        if options.emit_layout_asserts {
            let _ = writeln!(
                out,
                "const _: () = assert!(core::mem::size_of::<ffi::Raw{}>() == {size});",
                h.name
            );
            let _ = writeln!(
                out,
                "const _: () = assert!(core::mem::align_of::<ffi::Raw{}>() == {align});",
                h.name
            );
        }
        let _ = writeln!(out);
    }

    // Re-export ABI v1 envelope structs referenced by public signatures.
    let needs_abi_error = uses_abi_v1_type(module, |t| {
        matches!(t, AbiType::AbiError | AbiType::AsyncCompletion { .. })
    });
    let needs_caller_buf = uses_abi_v1_type(module, |t| matches!(t, AbiType::CallerBuffer));
    let needs_owned_buf = uses_abi_v1_type(module, |t| matches!(t, AbiType::OwnedBuffer));
    let needs_async = uses_abi_v1_type(module, |t| matches!(t, AbiType::AsyncCompletion { .. }));
    let mut public_abi_v1 = Vec::new();
    if needs_abi_error {
        public_abi_v1.push("SlimeStr".to_owned());
        public_abi_v1.push("SlimeAbiError".to_owned());
    }
    if needs_caller_buf {
        public_abi_v1.push("SlimeCallerBuffer".to_owned());
    }
    if needs_owned_buf {
        public_abi_v1.push("SlimeAllocProvenance".to_owned());
        public_abi_v1.push("SlimeOwnedBuffer".to_owned());
    }
    if needs_async {
        public_abi_v1.push("SlimeCancelToken".to_owned());
    }
    for ty in module.collect_helper_types() {
        if matches!(ty, AbiType::Callback { .. } | AbiType::AsyncCompletion { .. }) {
            let name = format!("Slime{}", module.mangle_type_name(&ty));
            public_abi_v1.push(format!("{name}_Fn"));
            public_abi_v1.push(name);
        }
    }
    if !public_abi_v1.is_empty() {
        let _ = writeln!(out, "pub use ffi::{{{}}};", public_abi_v1.join(", "));
        let _ = writeln!(out);
    }

    // Non-blocking cancellation, completion Future, and bounded scheduler adapter.
    if needs_bridge {
        emit_bridge_runtime(&mut out);
    }

    // Internal FFI module mirroring the C header ABI byte-for-byte.
    let _ = writeln!(out, "mod ffi {{");
    let _ = writeln!(out, "    #[allow(unused_imports)]");
    let _ = writeln!(out, "    use super::*;");
    let _ = writeln!(out, "    #[repr(C)]");
    let _ = writeln!(out, "    #[derive(Clone, Copy)]");
    let _ = writeln!(out, "    pub struct SlimeStr {{ pub ptr: *const u8, pub len: usize }}");
    if options.emit_layout_asserts {
        let p = options.target.ptr_bytes;
        let _ = writeln!(out, "    const _: () = assert!(core::mem::size_of::<SlimeStr>() == {});", p * 2);
        let _ = writeln!(out, "    const _: () = assert!(core::mem::align_of::<SlimeStr>() == {p});");
        let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeStr, ptr) == 0);");
        let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeStr, len) == {p});");
    }
    if needs_abi_error {
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct SlimeAbiError {{");
        let _ = writeln!(out, "        pub code: i32,");
        let _ = writeln!(out, "        pub trap_code: i32,");
        let _ = writeln!(out, "        pub domain: u32,");
        let _ = writeln!(out, "        pub reserved: u32,");
        let _ = writeln!(out, "        pub required_len: u64,");
        let _ = writeln!(out, "        pub message: SlimeStr,");
        let _ = writeln!(out, "    }}");
        if options.emit_layout_asserts {
            let l = layouts.of(&AbiType::AbiError, options.target);
            emit_layout_asserts_indented(&mut out, "    ", "SlimeAbiError", l.size, l.align, &l.fields);
        }
    }
    if needs_caller_buf {
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct SlimeCallerBuffer {{");
        let _ = writeln!(out, "        pub ptr: *mut u8,");
        let _ = writeln!(out, "        pub cap: usize,");
        let _ = writeln!(out, "        pub len: usize,");
        let _ = writeln!(out, "        pub align: usize,");
        let _ = writeln!(out, "    }}");
        if options.emit_layout_asserts {
            let l = layouts.of(&AbiType::CallerBuffer, options.target);
            emit_layout_asserts_indented(&mut out, "    ", "SlimeCallerBuffer", l.size, l.align, &l.fields);
        }
    }
    if needs_owned_buf {
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct SlimeAllocProvenance {{");
        let _ = writeln!(out, "        pub owner_id: u64,");
        let _ = writeln!(out, "        pub vtable: *const core::ffi::c_void,");
        let _ = writeln!(out, "        pub ctx: *mut core::ffi::c_void,");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct SlimeMemResourceVtable {{");
        let _ = writeln!(out, "        pub alloc: Option<unsafe extern \"C\" fn(*mut core::ffi::c_void, usize, usize) -> *mut core::ffi::c_void>,");
        let _ = writeln!(out, "        pub realloc: Option<unsafe extern \"C\" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, usize, usize, usize) -> *mut core::ffi::c_void>,");
        let _ = writeln!(out, "        pub dealloc: Option<unsafe extern \"C\" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, usize, usize)>,");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct SlimeOwnedBuffer {{");
        let _ = writeln!(out, "        pub ptr: *mut u8,");
        let _ = writeln!(out, "        pub len: usize,");
        let _ = writeln!(out, "        pub cap: usize,");
        let _ = writeln!(out, "        pub align: usize,");
        let _ = writeln!(out, "        pub flags: u32,");
        let _ = writeln!(out, "        pub reserved: u32,");
        let _ = writeln!(out, "        pub provenance: SlimeAllocProvenance,");
        let _ = writeln!(out, "    }}");
        if options.emit_layout_asserts {
            let p = options.target.ptr_bytes;
            let l = layouts.of(&AbiType::OwnedBuffer, options.target);
            emit_layout_asserts_indented(&mut out, "    ", "SlimeOwnedBuffer", l.size, l.align, &[]);
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeAllocProvenance, owner_id) == 0);");
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeAllocProvenance, vtable) == 8);");
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeAllocProvenance, ctx) == {});", 8 + p);
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, ptr) == 0);");
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, len) == {p});");
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, cap) == {});", p * 2);
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, align) == {});", p * 3);
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, flags) == {});", p * 4);
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, reserved) == {});", p * 4 + 4);
            let _ = writeln!(out, "    const _: () = assert!(core::mem::offset_of!(SlimeOwnedBuffer, provenance) == {});", p * 4 + 8);
        }
    }
    if needs_async {
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct SlimeCancelToken {{ pub cancelled: u32 }}");
        if options.emit_layout_asserts {
            emit_layout_asserts_indented(&mut out, "    ", "SlimeCancelToken", 4, 4, &[]);
        }
    }
    for (id, h) in module.handles.iter().enumerate() {
        let (size, align) = handles[id];
        let _ = writeln!(out, "    #[repr(C, align({align}))]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct Raw{} {{ pub opaque: [u8; {size}] }}", h.name);
    }

    // Slice descriptors.
    let mut emitted_raw = BTreeSet::new();
    for (elem, mutable) in collect_slice_types(module) {
        let slice_ty = AbiType::Slice {
            elem: Box::new(elem.clone()),
            mutable,
        };
        let sname = format!("Slime{}", module.mangle_type_name(&slice_ty));
        let ptr_kind = if mutable { "*mut" } else { "*const" };
        let elem_ffi = rs_ffi_type_inner(module, &elem);
        let _ = writeln!(out, "    #[repr(C)]");
        let _ = writeln!(out, "    #[derive(Clone, Copy)]");
        let _ = writeln!(out, "    pub struct {sname} {{ pub ptr: {ptr_kind} {elem_ffi}, pub len: usize }}");
        if options.emit_layout_asserts {
            let l = layouts.of(&slice_ty, options.target);
            emit_layout_asserts_indented(&mut out, "    ", &sname, l.size, l.align, &l.fields);
        }
    }

    // Raw mirrors for non-direct structs, tagged enums, and composite helper types.
    for (idx, _) in module.structs.iter().enumerate() {
        if !struct_is_ffi_direct(module, idx) {
            emit_raw_struct(layouts, idx, options, &mut emitted_raw, &mut out)?;
        }
    }
    for (idx, e) in module.enums.iter().enumerate() {
        if !e.is_unit_only() {
            emit_raw_enum(layouts, idx, options, &mut emitted_raw, &mut out)?;
        }
    }
    for ty in module.collect_helper_types() {
        emit_raw_helper(layouts, &ty, options, &mut emitted_raw, &mut out)?;
    }

    // Foreign declarations.
    let _ = writeln!(out, "    extern \"C\" {{");
    let declared_syms: BTreeSet<&str> = module
        .functions
        .iter()
        .map(|f| f.export_symbol.as_str())
        .collect();
    for h in &module.handles {
        if !declared_syms.contains(h.destroy_symbol.as_str()) {
            let _ = writeln!(out, "        pub fn {}(handle: *mut Raw{});", h.destroy_symbol, h.name);
        }
    }
    for f in &module.functions {
        let mut params = Vec::new();
        let ret_ty = if native_records && matches!(f.ret, AbiType::Handle(_)) {
            let hty = rs_ffi_type(module, &f.ret);
            params.push(format!("__slime_out: *mut {hty}"));
            "()".to_owned()
        } else if matches!(f.ret, AbiType::Void) {
            "()".to_owned()
        } else {
            rs_ffi_type(module, &f.ret)
        };
        for (i, p) in f.params.iter().enumerate() {
            let fty = rs_ffi_type(module, &p.ty);
            let mode = passing(&f.name, i);
            let pname = rs_param_ident(&p.name);
            let arg = match mode {
                Passing::Value if native_records && matches!(p.ty, AbiType::Handle(_)) => {
                    format!("{pname}: *mut {fty}")
                }
                _ if p.ty.is_fat_ptr() => format!("{pname}: {fty}"),
                Passing::Value | Passing::IndirectValue => format!("{pname}: {fty}"),
                Passing::ReadRef => format!("{pname}: *const {fty}"),
                Passing::MutRef => format!("{pname}: *mut {fty}"),
            };
            params.push(arg);
        }
        let _ = writeln!(
            out,
            "        pub fn {}({}) -> {ret_ty};",
            f.export_symbol,
            params.join(", ")
        );
    }
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    // Safe conversion helpers (including validated borrowed view constructors).
    if needs_owned_buf {
        emit_owned_buffer_raii(&mut out);
    }
    emit_converters(module, &mut out);

    // Public safe wrapper functions.
    for f in &module.functions {
        if let Some(doc) = &f.doc {
            let _ = writeln!(out, "/// {}", doc.replace('\n', " "));
        }
        let ret_has_borrow = type_has_borrow(module, &f.ret);
        let any_param_borrow = f.params.iter().any(|p| type_has_borrow(module, &p.ty));
        let explicit_lt = ret_has_borrow && any_param_borrow;
        let ret_lt_static = ret_has_borrow && !any_param_borrow;
        let fn_lt = if explicit_lt { "<'a>" } else { "" };

        let mut sig_params = Vec::new();
        let mut prelude = Vec::new();
        let mut call_args = Vec::new();
        let mut postlude = Vec::new();

        let owned_ret = native_records && matches!(f.ret, AbiType::Handle(_));
        if owned_ret {
            let hname = match &f.ret {
                AbiType::Handle(id) => &module.handles[id.0].name,
                _ => unreachable!(),
            };
            prelude.push(format!(
                "let mut __slime_out = core::mem::MaybeUninit::<ffi::Raw{hname}>::uninit();"
            ));
            call_args.push("__slime_out.as_mut_ptr()".to_owned());
        }

        for (i, p) in f.params.iter().enumerate() {
            let pname = rs_param_ident(&p.name);
            let mode = passing(&f.name, i);
            let pub_ty = rs_param_type(module, &p.ty, mode, explicit_lt);
            sig_params.push(format!("{pname}: {pub_ty}"));

            match &p.ty {
                AbiType::Str => {
                    call_args.push(format!("_str_to_ffi({pname})"));
                }
                AbiType::Slice { elem, mutable } => {
                    let sname = format!("ffi::Slime{}", module.mangle_type_name(&p.ty));
                    if type_is_ffi_direct(module, elem) {
                        let ptr_expr = if *mutable {
                            format!("{pname}.as_mut_ptr()")
                        } else {
                            format!("{pname}.as_ptr()")
                        };
                        call_args.push(format!("{sname} {{ ptr: {ptr_expr}, len: {pname}.len() }}"));
                    } else {
                        let by_val = type_contains_handle(module, elem) || type_has_mut_slice(module, elem);
                        let to_expr = emit_to_ffi(module, elem, "_v", !by_val);
                        let from_expr = emit_from_ffi(module, elem, "_raw");
                        let buf = format!("__slime_buf_{i}");
                        if *mutable {
                            prelude.push(format!(
                                "let mut {buf}: Vec<{}> = {pname}.iter().map(|_v| {to_expr}).collect();",
                                rs_ffi_type_inner(module, elem)
                            ));
                            call_args.push(format!(
                                "{sname} {{ ptr: {buf}.as_mut_ptr(), len: {buf}.len() }}"
                            ));
                            postlude.push(format!(
                                "for (_dst, _raw) in {pname}.iter_mut().zip({buf}.into_iter()) {{ *_dst = {from_expr}; }}"
                            ));
                        } else {
                            prelude.push(format!(
                                "let {buf}: Vec<{}> = {pname}.iter().map(|_v| {to_expr}).collect();",
                                rs_ffi_type_inner(module, elem)
                            ));
                            call_args.push(format!(
                                "{sname} {{ ptr: {buf}.as_ptr(), len: {buf}.len() }}"
                            ));
                        }
                    }
                }
                AbiType::Handle(_) => match mode {
                    Passing::ReadRef => call_args.push(format!("{pname}.as_ptr()")),
                    Passing::MutRef => call_args.push(format!("{pname}.as_mut_ptr()")),
                    _ => {
                        prelude.push(format!("let mut {pname} = {pname};"));
                        call_args.push(format!("{pname}.take_raw_ptr()"));
                    }
                },
                ty => match mode {
                    Passing::ReadRef => {
                        if type_is_ffi_direct(module, ty) {
                            call_args.push(format!("{pname} as *const _"));
                        } else {
                            let val = emit_to_ffi(module, ty, &pname, true);
                            prelude.push(format!("let __slime_arg_{i} = {val};"));
                            call_args.push(format!("&__slime_arg_{i}"));
                        }
                    }
                    Passing::MutRef => {
                        if type_is_ffi_direct(module, ty) {
                            call_args.push(format!("{pname} as *mut _"));
                        } else {
                            let val = emit_to_ffi(module, ty, &pname, true);
                            let back = emit_from_ffi(module, ty, &format!("__slime_arg_{i}"));
                            prelude.push(format!("let mut __slime_arg_{i} = {val};"));
                            call_args.push(format!("&mut __slime_arg_{i}"));
                            postlude.push(format!("*{pname} = {back};"));
                        }
                    }
                    _ => {
                        let val = emit_to_ffi(module, ty, &pname, false);
                        call_args.push(val);
                    }
                },
            }
        }

        let ret_pub = if ret_lt_static {
            rs_type_name_lt(module, &f.ret, Some("'static"))
        } else {
            rs_type_name(module, &f.ret, explicit_lt)
        };
        let _ = writeln!(
            out,
            "pub fn {}{fn_lt}({}) -> {ret_pub} {{",
            rs_ident(&f.name),
            sig_params.join(", ")
        );
        for line in prelude {
            let _ = writeln!(out, "    {line}");
        }
        let call = format!("unsafe {{ ffi::{}({}) }}", f.export_symbol, call_args.join(", "));
        if owned_ret {
            let hname = match &f.ret {
                AbiType::Handle(id) => &module.handles[id.0].name,
                _ => unreachable!(),
            };
            let _ = writeln!(out, "    {call};");
            for line in postlude {
                let _ = writeln!(out, "    {line}");
            }
            let _ = writeln!(out, "    {hname}::from_raw(unsafe {{ __slime_out.assume_init() }})");
        } else if matches!(f.ret, AbiType::Void) {
            let _ = writeln!(out, "    {call};");
            for line in postlude {
                let _ = writeln!(out, "    {line}");
            }
        } else {
            let _ = writeln!(out, "    let __slime_ret = {call};");
            for line in postlude {
                let _ = writeln!(out, "    {line}");
            }
            let _ = writeln!(out, "    {}", emit_from_ffi(module, &f.ret, "__slime_ret"));
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }

    // Embedded `cargo test` ABI self-verification tests.
    let _ = writeln!(out, "#[cfg(test)]");
    let _ = writeln!(out, "mod slime_abi_self_tests {{");
    let _ = writeln!(out, "    use super::*;");
    let _ = writeln!(out, "    #[test]");
    let _ = writeln!(out, "    fn abi_v1_metadata_and_compat_check() {{");
    let _ = writeln!(out, "        assert_eq!(core::mem::size_of::<usize>(), ABI_PTR_BYTES);");
    let _ = writeln!(out, "        assert_eq!(check_abi_compatibility(ABI_VERSION, ABI_DIGEST, ABI_PTR_BYTES), Ok(()));");
    let _ = writeln!(out, "        assert!(check_abi_compatibility(ABI_VERSION ^ (1 << 22), ABI_DIGEST, ABI_PTR_BYTES).is_err());");
    let _ = writeln!(out, "        assert!(check_abi_compatibility(ABI_VERSION, ABI_DIGEST ^ 1, ABI_PTR_BYTES).is_err());");
    let _ = writeln!(out, "        assert!(check_abi_compatibility(ABI_VERSION, ABI_DIGEST, ABI_PTR_BYTES * 2).is_err());");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");

    Ok(out)
}

fn emit_bridge_runtime(out: &mut String) {
    out.push_str(
        r#"/// Safe non-blocking cancellation, async completion Future, and bounded scheduler adapter.
pub mod slime_bridge {
    use core::pin::Pin;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use core::task::{Context, Poll, Waker};
    use std::collections::VecDeque;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    const STATE_PENDING: u32 = 0;
    const STATE_COMPLETING: u32 = 1;
    const STATE_DONE: u32 = 2;

    /// Errors returned by non-blocking completions and [`BoundedScheduler`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum CompletionError {
        Cancelled,
        AlreadyCompleted,
        QueueFull,
        Shutdown,
        Panic(String),
        Abi { code: i32, trap_code: i32, message: String },
    }

    #[repr(C)]
    struct CancelState {
        cancelled: AtomicU32,
    }

    /// Cooperative cancellation token layout-compatible with C `SlimeCancelToken`.
    #[derive(Clone)]
    pub struct CancelToken(Arc<CancelState>);

    impl CancelToken {
        pub fn new() -> Self {
            Self(Arc::new(CancelState { cancelled: AtomicU32::new(0) }))
        }
        pub fn cancel(&self) {
            self.0.cancelled.store(1, Ordering::Release);
        }
        pub fn is_cancelled(&self) -> bool {
            self.0.cancelled.load(Ordering::Acquire) != 0
        }
        pub fn as_raw_ptr(&self) -> *const u32 {
            self.0.cancelled.as_ptr()
        }
    }

    impl Default for CancelToken {
        fn default() -> Self { Self::new() }
    }

    struct CompletionInner<T> {
        state: AtomicU32,
        slot: Mutex<(Option<Result<T, CompletionError>>, Option<Waker>)>,
        cv: Condvar,
    }

    /// Exactly-once completion handle shared between producer and async/thread consumers.
    pub struct CompletionHandle<T>(Arc<CompletionInner<T>>);

    impl<T> Clone for CompletionHandle<T> {
        fn clone(&self) -> Self { Self(Arc::clone(&self.0)) }
    }

    impl<T> CompletionHandle<T> {
        pub fn new() -> Self {
            Self(Arc::new(CompletionInner {
                state: AtomicU32::new(STATE_PENDING),
                slot: Mutex::new((None, None)),
                cv: Condvar::new(),
            }))
        }

        pub fn complete(&self, value: Result<T, CompletionError>) -> Result<(), CompletionError> {
            if self.0.state.compare_exchange(
                STATE_PENDING,
                STATE_COMPLETING,
                Ordering::AcqRel,
                Ordering::Acquire,
            ).is_err() {
                return Err(CompletionError::AlreadyCompleted);
            }
            let waker = {
                let mut g = self.0.slot.lock().unwrap_or_else(|e| e.into_inner());
                g.0 = Some(value);
                self.0.state.store(STATE_DONE, Ordering::Release);
                g.1.take()
            };
            self.0.cv.notify_all();
            if let Some(w) = waker {
                w.wake();
            }
            Ok(())
        }

        pub fn cancel(&self) -> Result<(), CompletionError> {
            self.complete(Err(CompletionError::Cancelled))
        }

        pub fn is_done(&self) -> bool {
            self.0.state.load(Ordering::Acquire) == STATE_DONE
        }

        pub fn try_take(&self) -> Option<Result<T, CompletionError>> {
            if !self.is_done() {
                return None;
            }
            self.0.slot.lock().unwrap_or_else(|e| e.into_inner()).0.take()
        }

        /// Returns a non-blocking `Future` that registers a `Waker` and never blocks the executor.
        pub fn future(&self) -> CompletionFuture<T> {
            CompletionFuture(Arc::clone(&self.0))
        }

        /// Waits with a bounded timeout on an ordinary OS thread (never call inside `Future::poll`).
        pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<T, CompletionError>> {
            let deadline = Instant::now() + timeout;
            let mut g = self.0.slot.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(res) = g.0.take() {
                    return Some(res);
                }
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                let (ng, _) = self.0.cv.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner());
                g = ng;
            }
        }
    }

    impl<T> Default for CompletionHandle<T> {
        fn default() -> Self { Self::new() }
    }

    /// Non-blocking `Future` backed by [`CompletionHandle`].
    pub struct CompletionFuture<T>(Arc<CompletionInner<T>>);

    impl<T> core::future::Future for CompletionFuture<T> {
        type Output = Result<T, CompletionError>;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut g = self.0.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(res) = g.0.take() {
                return Poll::Ready(res);
            }
            g.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    type Job = Box<dyn FnOnce() + Send + 'static>;

    struct QueueState {
        queue: VecDeque<Job>,
        shutdown: bool,
    }

    /// Bounded worker scheduler adapter with explicit backpressure, cancellation,
    /// and panic containment so neither async callers nor host threads block on callbacks.
    pub struct BoundedScheduler {
        state: Arc<(Mutex<QueueState>, Condvar)>,
        in_flight: Arc<AtomicUsize>,
        stopping: Arc<AtomicBool>,
        workers: Vec<JoinHandle<()>>,
        max_workers: usize,
        max_queue: usize,
    }

    impl BoundedScheduler {
        pub fn new(max_workers: usize, max_queue: usize) -> Result<Self, &'static str> {
            if max_workers == 0 || max_workers > 64 {
                return Err("max_workers must be in 1..=64");
            }
            if max_queue == 0 {
                return Err("max_queue must be >= 1");
            }
            let state = Arc::new((
                Mutex::new(QueueState { queue: VecDeque::with_capacity(max_queue.min(64)), shutdown: false }),
                Condvar::new(),
            ));
            let in_flight = Arc::new(AtomicUsize::new(0));
            let stopping = Arc::new(AtomicBool::new(false));
            let mut workers = Vec::with_capacity(max_workers);
            for idx in 0..max_workers {
                let st = Arc::clone(&state);
                let infl = Arc::clone(&in_flight);
                let handle = thread::Builder::new()
                    .name(format!("slime-bridge-{idx}"))
                    .spawn(move || loop {
                        let job = {
                            let (lock, cv) = &*st;
                            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                            while g.queue.is_empty() && !g.shutdown {
                                g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                            }
                            match g.queue.pop_front() {
                                Some(j) => j,
                                None => return,
                            }
                        };
                        let _ = catch_unwind(AssertUnwindSafe(job));
                        infl.fetch_sub(1, Ordering::AcqRel);
                    })
                    .map_err(|_| "failed to spawn bounded scheduler worker")?;
                workers.push(handle);
            }
            Ok(Self { state, in_flight, stopping, workers, max_workers, max_queue })
        }

        pub fn max_workers(&self) -> usize { self.max_workers }
        pub fn max_queue(&self) -> usize { self.max_queue }
        pub fn in_flight(&self) -> usize { self.in_flight.load(Ordering::Acquire) }
        pub fn queued(&self) -> usize {
            self.state.0.lock().unwrap_or_else(|e| e.into_inner()).queue.len()
        }

        /// Non-blocking submission returning `Err(QueueFull)` immediately under saturation.
        pub fn try_submit<T, F>(&self, cancel: CancelToken, work: F) -> Result<CompletionHandle<T>, CompletionError>
        where
            T: Send + 'static,
            F: FnOnce(&CancelToken) -> Result<T, CompletionError> + Send + 'static,
        {
            if self.stopping.load(Ordering::Acquire) {
                return Err(CompletionError::Shutdown);
            }
            if cancel.is_cancelled() {
                return Err(CompletionError::Cancelled);
            }
            let handle = CompletionHandle::new();
            let h2 = handle.clone();
            let job: Job = Box::new(move || {
                if cancel.is_cancelled() {
                    let _ = h2.cancel();
                    return;
                }
                let res = match catch_unwind(AssertUnwindSafe(|| work(&cancel))) {
                    Ok(r) => r,
                    Err(payload) => {
                        let msg = payload
                            .downcast_ref::<&str>()
                            .map(|s| (*s).to_owned())
                            .or_else(|| payload.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "panic in bridge worker".to_owned());
                        Err(CompletionError::Panic(msg))
                    }
                };
                let _ = h2.complete(res);
            });
            let (lock, cv) = &*self.state;
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            if g.shutdown {
                return Err(CompletionError::Shutdown);
            }
            if g.queue.len() >= self.max_queue {
                return Err(CompletionError::QueueFull);
            }
            self.in_flight.fetch_add(1, Ordering::AcqRel);
            g.queue.push_back(job);
            cv.notify_one();
            Ok(handle)
        }

        /// Stops accepting new jobs and joins all worker threads.
        pub fn shutdown(&mut self) {
            self.stopping.store(true, Ordering::Release);
            let (lock, cv) = &*self.state;
            {
                let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                g.shutdown = true;
            }
            cv.notify_all();
            for w in self.workers.drain(..) {
                let _ = w.join();
            }
        }
    }

    impl Drop for BoundedScheduler {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

pub use slime_bridge::{BoundedScheduler, CancelToken, CompletionError, CompletionFuture, CompletionHandle};

"#,
    );
}

fn emit_math_types(out: &mut String, asserts: bool) {
    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq, Default)]");
    let _ = writeln!(out, "pub struct Vec2 {{ pub x: f32, pub y: f32 }}");
    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq, Default)]");
    let _ = writeln!(out, "pub struct Vec3 {{ pub x: f32, pub y: f32, pub z: f32 }}");
    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq, Default)]");
    let _ = writeln!(out, "pub struct Vec4 {{ pub x: f32, pub y: f32, pub z: f32, pub w: f32 }}");
    let _ = writeln!(out, "#[repr(C)]");
    let _ = writeln!(out, "#[derive(Clone, Copy, Debug, PartialEq, Default)]");
    let _ = writeln!(out, "pub struct Mat4 {{ pub cols: [f32; 16] }}");
    if asserts {
        let _ = writeln!(out, "const _: () = assert!(core::mem::size_of::<Vec2>() == 8 && core::mem::align_of::<Vec2>() == 4);");
        let _ = writeln!(out, "const _: () = assert!(core::mem::size_of::<Vec3>() == 12 && core::mem::align_of::<Vec3>() == 4);");
        let _ = writeln!(out, "const _: () = assert!(core::mem::size_of::<Vec4>() == 16 && core::mem::align_of::<Vec4>() == 4);");
        let _ = writeln!(out, "const _: () = assert!(core::mem::size_of::<Mat4>() == 64 && core::mem::align_of::<Mat4>() == 4);");
    }
    let _ = writeln!(out);
}

fn emit_layout_asserts(
    out: &mut String,
    name: &str,
    size: usize,
    align: usize,
    fields: &[crate::abi::FieldLayout],
) {
    emit_layout_asserts_indented(out, "", name, size, align, fields);
}

fn emit_layout_asserts_indented(
    out: &mut String,
    indent: &str,
    name: &str,
    size: usize,
    align: usize,
    fields: &[crate::abi::FieldLayout],
) {
    let _ = writeln!(
        out,
        "{indent}const _: () = assert!(core::mem::size_of::<{name}>() == {size});"
    );
    let _ = writeln!(
        out,
        "{indent}const _: () = assert!(core::mem::align_of::<{name}>() == {align});"
    );
    for f in fields {
        let _ = writeln!(
            out,
            "{indent}const _: () = assert!(core::mem::offset_of!({name}, {}) == {});",
            rs_ident(&f.name),
            f.offset
        );
    }
}

fn emit_raw_struct(
    layouts: &LayoutContext<'_>,
    idx: usize,
    options: &RustEmitOptions,
    emitted: &mut BTreeSet<String>,
    out: &mut String,
) -> Result<(), AbiError> {
    let module = layouts.module;
    let s = &module.structs[idx];
    let rname = format!("Raw{}", s.name);
    if !emitted.insert(rname.clone()) {
        return Ok(());
    }
    let _ = writeln!(out, "    #[repr(C)]");
    let _ = writeln!(out, "    #[derive(Clone, Copy)]");
    let _ = writeln!(out, "    pub struct {rname} {{");
    for f in &s.fields {
        let _ = writeln!(out, "        pub {}: {},", rs_ident(&f.name), rs_raw_field_type(module, &f.ty));
    }
    let _ = writeln!(out, "    }}");
    if options.emit_layout_asserts {
        let l = layouts.of(&AbiType::Struct(crate::abi::StructId(idx)), options.target);
        emit_layout_asserts_indented(out, "    ", &rname, l.size, l.align, &l.fields);
    }
    Ok(())
}

fn emit_raw_enum(
    layouts: &LayoutContext<'_>,
    idx: usize,
    options: &RustEmitOptions,
    emitted: &mut BTreeSet<String>,
    out: &mut String,
) -> Result<(), AbiError> {
    let module = layouts.module;
    let e = &module.enums[idx];
    let rname = format!("Raw{}", e.name);
    if !emitted.insert(rname.clone()) {
        return Ok(());
    }
    let uname = format!("Raw{}Payload", e.name);
    let _ = writeln!(out, "    #[repr(C)]");
    let _ = writeln!(out, "    #[derive(Clone, Copy)]");
    let _ = writeln!(out, "    pub union {uname} {{");
    for v in &e.variants {
        if let Some(p) = &v.payload {
            let _ = writeln!(out, "        pub {}: {},", rs_ident(&v.name), rs_ffi_type_inner(module, p));
        }
    }
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    #[repr(C)]");
    let _ = writeln!(out, "    #[derive(Clone, Copy)]");
    let _ = writeln!(out, "    pub struct {rname} {{");
    let _ = writeln!(out, "        pub tag: i32,");
    let _ = writeln!(out, "        pub payload: core::mem::MaybeUninit<{uname}>,");
    let _ = writeln!(out, "    }}");
    if options.emit_layout_asserts {
        let l = layouts.of(&AbiType::Enum(crate::abi::EnumId(idx)), options.target);
        let _ = writeln!(out, "    const _: () = assert!(core::mem::size_of::<{rname}>() == {});", l.size);
        let _ = writeln!(out, "    const _: () = assert!(core::mem::align_of::<{rname}>() == {});", l.align);
        if let Some(poff) = l.payload_offset {
            let _ = writeln!(
                out,
                "    const _: () = assert!(core::mem::offset_of!({rname}, payload) == {poff});"
            );
        }
    }
    Ok(())
}

fn emit_raw_helper(
    layouts: &LayoutContext<'_>,
    ty: &AbiType,
    options: &RustEmitOptions,
    emitted: &mut BTreeSet<String>,
    out: &mut String,
) -> Result<(), AbiError> {
    let module = layouts.module;
    let rname = format!("Slime{}", module.mangle_type_name(ty));
    if !emitted.insert(rname.clone()) {
        return Ok(());
    }
    match ty {
        AbiType::Array(elem, len) => {
            let inner = rs_ffi_type_inner(module, elem);
            let _ = writeln!(out, "    #[repr(C)]");
            let _ = writeln!(out, "    #[derive(Clone, Copy)]");
            let _ = writeln!(out, "    pub struct {rname} {{ pub data: [{inner}; {len}] }}");
            if options.emit_layout_asserts {
                let l = layouts.of(ty, options.target);
                emit_layout_asserts_indented(out, "    ", &rname, l.size, l.align, &[]);
            }
        }
        AbiType::Tuple(elems) => {
            let _ = writeln!(out, "    #[repr(C)]");
            let _ = writeln!(out, "    #[derive(Clone, Copy)]");
            let _ = writeln!(out, "    pub struct {rname} {{");
            for (i, e) in elems.iter().enumerate() {
                let _ = writeln!(out, "        pub _{i}: {},", rs_ffi_type_inner(module, e));
            }
            let _ = writeln!(out, "    }}");
            if options.emit_layout_asserts {
                let l = layouts.of(ty, options.target);
                emit_layout_asserts_indented(out, "    ", &rname, l.size, l.align, &l.fields);
            }
        }
        AbiType::Option(inner) => {
            let it = rs_ffi_type_inner(module, inner);
            let _ = writeln!(out, "    #[repr(C)]");
            let _ = writeln!(out, "    #[derive(Clone, Copy)]");
            let _ = writeln!(out, "    pub struct {rname} {{");
            let _ = writeln!(out, "        pub is_some: u8,");
            let _ = writeln!(out, "        pub value: core::mem::MaybeUninit<{it}>,");
            let _ = writeln!(out, "    }}");
            if options.emit_layout_asserts {
                let l = layouts.of(ty, options.target);
                let _ = writeln!(out, "    const _: () = assert!(core::mem::size_of::<{rname}>() == {});", l.size);
                let _ = writeln!(out, "    const _: () = assert!(core::mem::align_of::<{rname}>() == {});", l.align);
                if let Some(off) = l.field_offset("value") {
                    let _ = writeln!(
                        out,
                        "    const _: () = assert!(core::mem::offset_of!({rname}, value) == {off});"
                    );
                }
            }
        }
        AbiType::Result { ok, err } => {
            let has_ok = !matches!(**ok, AbiType::Void);
            let has_err = !matches!(**err, AbiType::Void);
            if has_ok || has_err {
                let _ = writeln!(out, "    #[repr(C)]");
                let _ = writeln!(out, "    #[derive(Clone, Copy)]");
                let _ = writeln!(out, "    pub union {rname}Payload {{");
                if has_ok {
                    let _ = writeln!(out, "        pub ok: {},", rs_ffi_type_inner(module, ok));
                }
                if has_err {
                    let _ = writeln!(out, "        pub err: {},", rs_ffi_type_inner(module, err));
                }
                let _ = writeln!(out, "    }}");
            }
            let _ = writeln!(out, "    #[repr(C)]");
            let _ = writeln!(out, "    #[derive(Clone, Copy)]");
            let _ = writeln!(out, "    pub struct {rname} {{");
            let _ = writeln!(out, "        pub is_ok: u8,");
            if has_ok || has_err {
                let _ = writeln!(out, "        pub payload: core::mem::MaybeUninit<{rname}Payload>,");
            }
            let _ = writeln!(out, "    }}");
            if options.emit_layout_asserts {
                let l = layouts.of(ty, options.target);
                let _ = writeln!(out, "    const _: () = assert!(core::mem::size_of::<{rname}>() == {});", l.size);
                let _ = writeln!(out, "    const _: () = assert!(core::mem::align_of::<{rname}>() == {});", l.align);
                if let Some(off) = l.payload_offset {
                    let _ = writeln!(
                        out,
                        "    const _: () = assert!(core::mem::offset_of!({rname}, payload) == {off});"
                    );
                }
            }
        }
        AbiType::Callback { params, ret, .. } => {
            let fn_name = format!("{rname}_Fn");
            let mut fn_params = vec!["user_data: *mut core::ffi::c_void".to_owned()];
            for (i, p) in params.iter().enumerate() {
                fn_params.push(format!("arg{i}: {}", rs_ffi_type_inner(module, p)));
            }
            let ret_ty = if matches!(**ret, AbiType::Void) {
                "()".to_owned()
            } else {
                rs_ffi_type_inner(module, ret)
            };
            let _ = writeln!(
                out,
                "    pub type {fn_name} = Option<extern \"C\" fn({}) -> {ret_ty}>;",
                fn_params.join(", ")
            );
            let _ = writeln!(out, "    #[repr(C)]");
            let _ = writeln!(out, "    #[derive(Clone, Copy)]");
            let _ = writeln!(out, "    pub struct {rname} {{");
            let _ = writeln!(out, "        pub fn_ptr: {fn_name},");
            let _ = writeln!(out, "        pub user_data: *mut core::ffi::c_void,");
            let _ = writeln!(out, "        pub drop_ctx: Option<extern \"C\" fn(*mut core::ffi::c_void)>,");
            let _ = writeln!(out, "        pub flags: u32,");
            let _ = writeln!(out, "        pub reserved: u32,");
            let _ = writeln!(out, "    }}");
            if options.emit_layout_asserts {
                let l = layouts.of(ty, options.target);
                emit_layout_asserts_indented(out, "    ", &rname, l.size, l.align, &[]);
            }
        }
        AbiType::AsyncCompletion { .. } => {
            let fn_name = format!("{rname}_Fn");
            let _ = writeln!(
                out,
                "    pub type {fn_name} = Option<extern \"C\" fn(user_data: *mut core::ffi::c_void, err: *const SlimeAbiError, result_ptr: *const u8, result_len: usize)>;"
            );
            let _ = writeln!(out, "    #[repr(C)]");
            let _ = writeln!(out, "    #[derive(Clone, Copy)]");
            let _ = writeln!(out, "    pub struct {rname} {{");
            let _ = writeln!(out, "        pub on_complete: {fn_name},");
            let _ = writeln!(out, "        pub user_data: *mut core::ffi::c_void,");
            let _ = writeln!(out, "        pub drop_ctx: Option<extern \"C\" fn(*mut core::ffi::c_void)>,");
            let _ = writeln!(out, "        pub cancel: *mut SlimeCancelToken,");
            let _ = writeln!(out, "        pub state: u32,");
            let _ = writeln!(out, "        pub reserved: u32,");
            let _ = writeln!(out, "    }}");
            if options.emit_layout_asserts {
                let l = layouts.of(ty, options.target);
                emit_layout_asserts_indented(out, "    ", &rname, l.size, l.align, &[]);
            }
        }
        _ => {}
    }
    Ok(())
}

fn emit_converters(module: &ExportModule, out: &mut String) {
    // Borrowed string & validated slice view adapters.
    let _ = writeln!(
        out,
        "fn _str_to_ffi(s: &str) -> ffi::SlimeStr {{ ffi::SlimeStr {{ ptr: s.as_ptr(), len: s.len() }} }}"
    );
    let _ = writeln!(out, "fn _str_from_ffi<'a>(s: ffi::SlimeStr) -> &'a str {{");
    let _ = writeln!(out, "    if s.len == 0 {{ return \"\"; }}");
    let _ = writeln!(out, "    assert!(!s.ptr.is_null(), \"Slime ABI error: null string with non-zero length\");");
    let _ = writeln!(out, "    assert!(s.len <= isize::MAX as usize, \"Slime ABI error: string length overflow\");");
    let _ = writeln!(out, "    let bytes = unsafe {{ core::slice::from_raw_parts(s.ptr, s.len) }};");
    let _ = writeln!(out, "    core::str::from_utf8(bytes).expect(\"Slime ABI error: invalid UTF-8\")");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn _slice_from_ffi<'a, T>(ptr: *const T, len: usize) -> &'a [T] {{");
    let _ = writeln!(out, "    if len == 0 {{ return &[]; }}");
    let _ = writeln!(out, "    assert!(!ptr.is_null(), \"Slime ABI error: null slice with non-zero length\");");
    let _ = writeln!(out, "    assert!((ptr as usize) % core::mem::align_of::<T>() == 0, \"Slime ABI error: misaligned slice\");");
    let _ = writeln!(out, "    assert!(len.checked_mul(core::mem::size_of::<T>()).is_some_and(|b| b <= isize::MAX as usize), \"Slime ABI error: slice byte overflow\");");
    let _ = writeln!(out, "    unsafe {{ core::slice::from_raw_parts(ptr, len) }}");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "fn _mut_slice_from_ffi<'a, T>(ptr: *mut T, len: usize) -> &'a mut [T] {{");
    let _ = writeln!(out, "    if len == 0 {{ return &mut []; }}");
    let _ = writeln!(out, "    assert!(!ptr.is_null(), \"Slime ABI error: null mut slice with non-zero length\");");
    let _ = writeln!(out, "    assert!((ptr as usize) % core::mem::align_of::<T>() == 0, \"Slime ABI error: misaligned mut slice\");");
    let _ = writeln!(out, "    assert!(len.checked_mul(core::mem::size_of::<T>()).is_some_and(|b| b <= isize::MAX as usize), \"Slime ABI error: mut slice byte overflow\");");
    let _ = writeln!(out, "    unsafe {{ core::slice::from_raw_parts_mut(ptr, len) }}");
    let _ = writeln!(out, "}}");

    for (idx, s) in module.structs.iter().enumerate() {
        if struct_is_ffi_direct(module, idx) {
            continue;
        }
        let name = &s.name;
        let has_borrow = s.fields.iter().any(|f| type_has_borrow(module, &f.ty));
        let by_val = s.fields.iter().any(|f| type_contains_handle(module, &f.ty) || type_has_mut_slice(module, &f.ty));
        let lt = if has_borrow { "<'a>" } else { "" };
        if by_val {
            let _ = writeln!(out, "fn _to_ffi_{name}{lt}(v: {name}{lt}) -> ffi::Raw{name} {{");
            let _ = writeln!(out, "    ffi::Raw{name} {{");
            for f in &s.fields {
                let fname = rs_ident(&f.name);
                let expr = emit_to_ffi_inline(module, &f.ty, &format!("v.{fname}"), true);
                let _ = writeln!(out, "        {fname}: {expr},");
            }
            let _ = writeln!(out, "    }}");
            let _ = writeln!(out, "}}");
        } else {
            let _ = writeln!(out, "fn _to_ffi_{name}{lt}(v: &{name}{lt}) -> ffi::Raw{name} {{");
            let _ = writeln!(out, "    ffi::Raw{name} {{");
            for f in &s.fields {
                let fname = rs_ident(&f.name);
                let expr = emit_to_ffi_inline(module, &f.ty, &format!("v.{fname}"), false);
                let _ = writeln!(out, "        {fname}: {expr},");
            }
            let _ = writeln!(out, "    }}");
            let _ = writeln!(out, "}}");
        }
        let _ = writeln!(out, "fn _from_ffi_{name}{lt}(r: ffi::Raw{name}) -> {name}{lt} {{");
        let _ = writeln!(out, "    {name} {{");
        for f in &s.fields {
            let fname = rs_ident(&f.name);
            let expr = emit_from_ffi_inline(module, &f.ty, &format!("r.{fname}"));
            let _ = writeln!(out, "        {fname}: {expr},");
        }
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}");
    }

    for e in &module.enums {
        if e.is_unit_only() {
            continue;
        }
        let name = &e.name;
        let has_borrow = e.variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_has_borrow(module, p))
        });
        let by_val = e.variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_contains_handle(module, p) || type_has_mut_slice(module, p))
        });
        let lt = if has_borrow { "<'a>" } else { "" };
        if by_val {
            let _ = writeln!(out, "fn _to_ffi_{name}{lt}(v: {name}{lt}) -> ffi::Raw{name} {{");
            let _ = writeln!(out, "    match v {{");
            for v in &e.variants {
                let vname = rs_ident(&v.name);
                if let Some(p) = &v.payload {
                    let expr = emit_to_ffi(module, p, "_x", false);
                    let _ = writeln!(
                        out,
                        "        {name}::{vname}(_x) => ffi::Raw{name} {{ tag: {}, payload: core::mem::MaybeUninit::new(ffi::Raw{name}Payload {{ {vname}: {expr} }}) }},",
                        v.tag
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "        {name}::{vname} => ffi::Raw{name} {{ tag: {}, payload: core::mem::MaybeUninit::uninit() }},",
                        v.tag
                    );
                }
            }
            let _ = writeln!(out, "    }}");
            let _ = writeln!(out, "}}");
        } else {
            let _ = writeln!(out, "fn _to_ffi_{name}{lt}(v: &{name}{lt}) -> ffi::Raw{name} {{");
            let _ = writeln!(out, "    match v {{");
            for v in &e.variants {
                let vname = rs_ident(&v.name);
                if let Some(p) = &v.payload {
                    let expr = emit_to_ffi(module, p, "_x", true);
                    let _ = writeln!(
                        out,
                        "        {name}::{vname}(_x) => ffi::Raw{name} {{ tag: {}, payload: core::mem::MaybeUninit::new(ffi::Raw{name}Payload {{ {vname}: {expr} }}) }},",
                        v.tag
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "        {name}::{vname} => ffi::Raw{name} {{ tag: {}, payload: core::mem::MaybeUninit::uninit() }},",
                        v.tag
                    );
                }
            }
            let _ = writeln!(out, "    }}");
            let _ = writeln!(out, "}}");
        }
        let _ = writeln!(out, "fn _from_ffi_{name}{lt}(r: ffi::Raw{name}) -> {name}{lt} {{");
        let _ = writeln!(out, "    match r.tag {{");
        for v in &e.variants {
            let vname = rs_ident(&v.name);
            if let Some(p) = &v.payload {
                let expr = emit_from_ffi(module, p, &format!("unsafe {{ r.payload.assume_init().{vname} }}"));
                let _ = writeln!(out, "        {} => {name}::{vname}({expr}),", v.tag);
            } else {
                let _ = writeln!(out, "        {} => {name}::{vname},", v.tag);
            }
        }
        let _ = writeln!(
            out,
            "        tag => panic!(\"Slime ABI error: invalid {name} tag {{tag}}\"),"
        );
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}");
    }

    for ty in module.collect_helper_types() {
        let m = module.mangle_type_name(&ty);
        let has_borrow = type_has_borrow(module, &ty);
        let by_val = type_contains_handle(module, &ty) || type_has_mut_slice(module, &ty);
        let lt = if has_borrow { "<'a>" } else { "" };
        let pub_ty = rs_type_name(module, &ty, has_borrow);
        match &ty {
            AbiType::Array(elem, _) => {
                if by_val {
                    let to_e = emit_to_ffi(module, elem, "_x", false);
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: {pub_ty}) -> ffi::Slime{m} {{");
                    let _ = writeln!(
                        out,
                        "    ffi::Slime{m} {{ data: v.map(|_x| {to_e}) }}"
                    );
                    let _ = writeln!(out, "}}");
                } else {
                    let to_e = emit_to_ffi(module, elem, "v[_i]", false);
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: &{pub_ty}) -> ffi::Slime{m} {{");
                    let _ = writeln!(
                        out,
                        "    ffi::Slime{m} {{ data: core::array::from_fn(|_i| {to_e}) }}"
                    );
                    let _ = writeln!(out, "}}");
                }
                let from_e = emit_from_ffi(module, elem, "r.data[_i]");
                let _ = writeln!(out, "fn _from_ffi_{m}{lt}(r: ffi::Slime{m}) -> {pub_ty} {{");
                let _ = writeln!(out, "    core::array::from_fn(|_i| {from_e})");
                let _ = writeln!(out, "}}");
            }
            AbiType::Tuple(elems) => {
                if by_val {
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: {pub_ty}) -> ffi::Slime{m} {{");
                    let fields: Vec<String> = elems
                        .iter()
                        .enumerate()
                        .map(|(i, e)| format!("_{i}: {}", emit_to_ffi(module, e, &format!("v.{i}"), false)))
                        .collect();
                    let _ = writeln!(out, "    ffi::Slime{m} {{ {} }}", fields.join(", "));
                    let _ = writeln!(out, "}}");
                } else {
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: &{pub_ty}) -> ffi::Slime{m} {{");
                    let fields: Vec<String> = elems
                        .iter()
                        .enumerate()
                        .map(|(i, e)| format!("_{i}: {}", emit_to_ffi(module, e, &format!("v.{i}"), false)))
                        .collect();
                    let _ = writeln!(out, "    ffi::Slime{m} {{ {} }}", fields.join(", "));
                    let _ = writeln!(out, "}}");
                }
                let _ = writeln!(out, "fn _from_ffi_{m}{lt}(r: ffi::Slime{m}) -> {pub_ty} {{");
                let items: Vec<String> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| emit_from_ffi(module, e, &format!("r._{i}")))
                    .collect();
                let _ = writeln!(out, "    ({})", items.join(", "));
                let _ = writeln!(out, "}}");
            }
            AbiType::Option(inner) => {
                if by_val {
                    let to_e = emit_to_ffi(module, inner, "_x", false);
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: {pub_ty}) -> ffi::Slime{m} {{");
                    let _ = writeln!(out, "    match v {{");
                    let _ = writeln!(out, "        Some(_x) => ffi::Slime{m} {{ is_some: 1, value: core::mem::MaybeUninit::new({to_e}) }},");
                    let _ = writeln!(out, "        None => ffi::Slime{m} {{ is_some: 0, value: core::mem::MaybeUninit::uninit() }},");
                    let _ = writeln!(out, "    }}");
                    let _ = writeln!(out, "}}");
                } else {
                    let to_e = emit_to_ffi(module, inner, "_x", true);
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: &{pub_ty}) -> ffi::Slime{m} {{");
                    let _ = writeln!(out, "    match v {{");
                    let _ = writeln!(out, "        Some(_x) => ffi::Slime{m} {{ is_some: 1, value: core::mem::MaybeUninit::new({to_e}) }},");
                    let _ = writeln!(out, "        None => ffi::Slime{m} {{ is_some: 0, value: core::mem::MaybeUninit::uninit() }},");
                    let _ = writeln!(out, "    }}");
                    let _ = writeln!(out, "}}");
                }
                let from_e = emit_from_ffi(module, inner, "unsafe { r.value.assume_init() }");
                let _ = writeln!(out, "fn _from_ffi_{m}{lt}(r: ffi::Slime{m}) -> {pub_ty} {{");
                let _ = writeln!(out, "    match r.is_some {{");
                let _ = writeln!(out, "        0 => None,");
                let _ = writeln!(out, "        1 => Some({from_e}),");
                let _ = writeln!(out, "        t => panic!(\"Slime ABI error: invalid Option tag {{t}}\"),");
                let _ = writeln!(out, "    }}");
                let _ = writeln!(out, "}}");
            }
            AbiType::Result { ok, err } => {
                let has_ok = !matches!(**ok, AbiType::Void);
                let has_err = !matches!(**err, AbiType::Void);
                if by_val {
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: {pub_ty}) -> ffi::Slime{m} {{");
                    let _ = writeln!(out, "    match v {{");
                    if has_ok {
                        let e = emit_to_ffi(module, ok, "_x", false);
                        let _ = writeln!(
                            out,
                            "        Ok(_x) => ffi::Slime{m} {{ is_ok: 1, payload: core::mem::MaybeUninit::new(ffi::Slime{m}Payload {{ ok: {e} }}) }},"
                        );
                    } else {
                        let payload = if has_err { ", payload: core::mem::MaybeUninit::uninit()" } else { "" };
                        let _ = writeln!(out, "        Ok(()) => ffi::Slime{m} {{ is_ok: 1{payload} }},");
                    }
                    if has_err {
                        let e = emit_to_ffi(module, err, "_e", false);
                        let _ = writeln!(
                            out,
                            "        Err(_e) => ffi::Slime{m} {{ is_ok: 0, payload: core::mem::MaybeUninit::new(ffi::Slime{m}Payload {{ err: {e} }}) }},"
                        );
                    } else {
                        let payload = if has_ok { ", payload: core::mem::MaybeUninit::uninit()" } else { "" };
                        let _ = writeln!(out, "        Err(()) => ffi::Slime{m} {{ is_ok: 0{payload} }},");
                    }
                    let _ = writeln!(out, "    }}");
                    let _ = writeln!(out, "}}");
                } else {
                    let _ = writeln!(out, "fn _to_ffi_{m}{lt}(v: &{pub_ty}) -> ffi::Slime{m} {{");
                    let _ = writeln!(out, "    match v {{");
                    if has_ok {
                        let e = emit_to_ffi(module, ok, "_x", true);
                        let _ = writeln!(
                            out,
                            "        Ok(_x) => ffi::Slime{m} {{ is_ok: 1, payload: core::mem::MaybeUninit::new(ffi::Slime{m}Payload {{ ok: {e} }}) }},"
                        );
                    } else {
                        let payload = if has_err { ", payload: core::mem::MaybeUninit::uninit()" } else { "" };
                        let _ = writeln!(out, "        Ok(()) => ffi::Slime{m} {{ is_ok: 1{payload} }},");
                    }
                    if has_err {
                        let e = emit_to_ffi(module, err, "_e", true);
                        let _ = writeln!(
                            out,
                            "        Err(_e) => ffi::Slime{m} {{ is_ok: 0, payload: core::mem::MaybeUninit::new(ffi::Slime{m}Payload {{ err: {e} }}) }},"
                        );
                    } else {
                        let payload = if has_ok { ", payload: core::mem::MaybeUninit::uninit()" } else { "" };
                        let _ = writeln!(out, "        Err(()) => ffi::Slime{m} {{ is_ok: 0{payload} }},");
                    }
                    let _ = writeln!(out, "    }}");
                    let _ = writeln!(out, "}}");
                }
                let _ = writeln!(out, "fn _from_ffi_{m}{lt}(r: ffi::Slime{m}) -> {pub_ty} {{");
                let _ = writeln!(out, "    match r.is_ok {{");
                if has_ok {
                    let e = emit_from_ffi(module, ok, "unsafe { r.payload.assume_init().ok }");
                    let _ = writeln!(out, "        1 => Ok({e}),");
                } else {
                    let _ = writeln!(out, "        1 => Ok(()),");
                }
                if has_err {
                    let e = emit_from_ffi(module, err, "unsafe { r.payload.assume_init().err }");
                    let _ = writeln!(out, "        0 => Err({e}),");
                } else {
                    let _ = writeln!(out, "        0 => Err(()),");
                }
                let _ = writeln!(out, "        t => panic!(\"Slime ABI error: invalid Result tag {{t}}\"),");
                let _ = writeln!(out, "    }}");
                let _ = writeln!(out, "}}");
            }
            _ => {}
        }
    }
    let _ = writeln!(out);
}

fn struct_is_ffi_direct(module: &ExportModule, idx: usize) -> bool {
    module.structs[idx]
        .fields
        .iter()
        .all(|f| type_is_ffi_direct(module, &f.ty))
}

fn type_is_ffi_direct(module: &ExportModule, ty: &AbiType) -> bool {
    match ty {
        AbiType::Void
        | AbiType::I8
        | AbiType::U8
        | AbiType::I16
        | AbiType::U16
        | AbiType::I32
        | AbiType::U32
        | AbiType::I64
        | AbiType::U64
        | AbiType::Isize
        | AbiType::Usize
        | AbiType::F32
        | AbiType::F64
        | AbiType::Vec2
        | AbiType::Vec3
        | AbiType::Vec4
        | AbiType::Mat4 => true,
        AbiType::Struct(id) => struct_is_ffi_direct(module, id.0),
        AbiType::Array(inner, _) => type_is_ffi_direct(module, inner),
        AbiType::Bool
        | AbiType::Enum(_)
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Str
        | AbiType::Slice { .. }
        | AbiType::Handle(_)
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. }
        | AbiType::CallerBuffer
        | AbiType::OwnedBuffer
        | AbiType::AbiError => false,
    }
}

fn type_has_borrow(module: &ExportModule, ty: &AbiType) -> bool {
    match ty {
        AbiType::Str | AbiType::Slice { .. } => true,
        AbiType::Struct(id) => module.structs[id.0]
            .fields
            .iter()
            .any(|f| type_has_borrow(module, &f.ty)),
        AbiType::Enum(id) => module.enums[id.0].variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_has_borrow(module, p))
        }),
        AbiType::Array(inner, _) | AbiType::Option(inner) => type_has_borrow(module, inner),
        AbiType::Tuple(elems) => elems.iter().any(|e| type_has_borrow(module, e)),
        AbiType::Result { ok, err } => {
            type_has_borrow(module, ok) || type_has_borrow(module, err)
        }
        _ => false,
    }
}

fn type_has_mut_slice(module: &ExportModule, ty: &AbiType) -> bool {
    match ty {
        AbiType::Slice { mutable: true, .. } => true,
        AbiType::Struct(id) => module.structs[id.0]
            .fields
            .iter()
            .any(|f| type_has_mut_slice(module, &f.ty)),
        AbiType::Enum(id) => module.enums[id.0].variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_has_mut_slice(module, p))
        }),
        AbiType::Array(inner, _) | AbiType::Option(inner) => type_has_mut_slice(module, inner),
        AbiType::Tuple(elems) => elems.iter().any(|e| type_has_mut_slice(module, e)),
        AbiType::Result { ok, err } => {
            type_has_mut_slice(module, ok) || type_has_mut_slice(module, err)
        }
        _ => false,
    }
}

fn type_contains_handle(module: &ExportModule, ty: &AbiType) -> bool {
    match ty {
        AbiType::Handle(_) => true,
        AbiType::Struct(id) => module.structs[id.0]
            .fields
            .iter()
            .any(|f| type_contains_handle(module, &f.ty)),
        AbiType::Enum(id) => module.enums[id.0].variants.iter().any(|v| {
            v.payload
                .as_ref()
                .is_some_and(|p| type_contains_handle(module, p))
        }),
        AbiType::Array(inner, _) | AbiType::Option(inner) => type_contains_handle(module, inner),
        AbiType::Tuple(elems) => elems.iter().any(|e| type_contains_handle(module, e)),
        AbiType::Result { ok, err } => {
            type_contains_handle(module, ok) || type_contains_handle(module, err)
        }
        _ => false,
    }
}

fn emit_to_ffi(module: &ExportModule, ty: &AbiType, expr: &str, by_ref: bool) -> String {
    let ref_expr = if by_ref {
        expr.to_owned()
    } else {
        format!("&{expr}")
    };
    let val_expr = if by_ref {
        format!("*({expr})")
    } else {
        expr.to_owned()
    };
    match ty {
        AbiType::Bool => format!("u8::from(*({ref_expr}))"),
        AbiType::Str => {
            if by_ref {
                format!("_str_to_ffi(*({expr}))")
            } else {
                format!("_str_to_ffi({expr})")
            }
        }
        AbiType::Slice { elem, mutable } => {
            let sname = format!("ffi::Slime{}", module.mangle_type_name(ty));
            debug_assert!(
                type_is_ffi_direct(module, elem),
                "non-direct nested slice should be rejected before emission"
            );
            if *mutable {
                format!("{{ let mut _ms = {expr}; {sname} {{ ptr: _ms.as_mut_ptr(), len: _ms.len() }} }}")
            } else {
                format!("{sname} {{ ptr: ({val_expr}).as_ptr(), len: ({val_expr}).len() }}")
            }
        }
        AbiType::Handle(_) => format!("({expr}).into_raw()"),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => format!("*({ref_expr}) as i32"),
        AbiType::Enum(id) => {
            if type_contains_handle(module, ty) || type_has_mut_slice(module, ty) {
                format!("_to_ffi_{}({expr})", module.enums[id.0].name)
            } else {
                format!("_to_ffi_{}({ref_expr})", module.enums[id.0].name)
            }
        }
        AbiType::Struct(id) if !struct_is_ffi_direct(module, id.0) => {
            if type_contains_handle(module, ty) || type_has_mut_slice(module, ty) {
                format!("_to_ffi_{}({expr})", module.structs[id.0].name)
            } else {
                format!("_to_ffi_{}({ref_expr})", module.structs[id.0].name)
            }
        }
        AbiType::Array(_, _) | AbiType::Tuple(_) | AbiType::Option(_) | AbiType::Result { .. } => {
            if type_contains_handle(module, ty) || type_has_mut_slice(module, ty) {
                format!("_to_ffi_{}({expr})", module.mangle_type_name(ty))
            } else {
                format!("_to_ffi_{}({ref_expr})", module.mangle_type_name(ty))
            }
        }
        _ => val_expr,
    }
}

fn emit_to_ffi_inline(module: &ExportModule, ty: &AbiType, field: &str, moved: bool) -> String {
    match ty {
        AbiType::Array(elem, _) => {
            if moved && (type_contains_handle(module, elem) || type_has_mut_slice(module, elem)) {
                let e = emit_to_ffi(module, elem, "_x", false);
                format!("{field}.map(|_x| {e})")
            } else {
                let e = emit_to_ffi(module, elem, &format!("{field}[_i]"), false);
                format!("core::array::from_fn(|_i| {e})")
            }
        }
        _ if moved && (type_contains_handle(module, ty) || type_has_mut_slice(module, ty)) => {
            emit_to_ffi(module, ty, field, false)
        }
        _ => emit_to_ffi(module, ty, field, false),
    }
}

fn emit_from_ffi(module: &ExportModule, ty: &AbiType, expr: &str) -> String {
    match ty {
        AbiType::Bool => format!(
            "match {expr} {{ 0 => false, 1 => true, _b => panic!(\"Slime ABI error: invalid bool {{_b}}\") }}"
        ),
        AbiType::Str => format!("_str_from_ffi({expr})"),
        AbiType::Slice { elem, mutable } => {
            if type_is_ffi_direct(module, elem) {
                if *mutable {
                    format!("{{ let _s = {expr}; _mut_slice_from_ffi(_s.ptr, _s.len) }}")
                } else {
                    format!("{{ let _s = {expr}; _slice_from_ffi(_s.ptr, _s.len) }}")
                }
            } else if *mutable {
                "&mut []".to_owned()
            } else {
                "&[]".to_owned()
            }
        }
        AbiType::Handle(id) => format!("{}::from_raw({expr})", module.handles[id.0].name),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => {
            format!("{}::from_tag({expr})", module.enums[id.0].name)
        }
        AbiType::Enum(id) => format!("_from_ffi_{}({expr})", module.enums[id.0].name),
        AbiType::Struct(id) if !struct_is_ffi_direct(module, id.0) => {
            format!("_from_ffi_{}({expr})", module.structs[id.0].name)
        }
        AbiType::Array(_, _) | AbiType::Tuple(_) | AbiType::Option(_) | AbiType::Result { .. } => {
            format!("_from_ffi_{}({expr})", module.mangle_type_name(ty))
        }
        _ => expr.to_owned(),
    }
}

fn emit_from_ffi_inline(module: &ExportModule, ty: &AbiType, field: &str) -> String {
    match ty {
        AbiType::Array(elem, _) => {
            let e = emit_from_ffi(module, elem, &format!("{field}[_i]"));
            format!("core::array::from_fn(|_i| {e})")
        }
        _ => emit_from_ffi(module, ty, field),
    }
}

fn rs_type_name(module: &ExportModule, ty: &AbiType, named_lt: bool) -> String {
    rs_type_name_lt(module, ty, named_lt.then_some("'a"))
}

fn rs_type_name_lt(module: &ExportModule, ty: &AbiType, lt: Option<&str>) -> String {
    let lt_ref = match lt {
        Some(l) => format!("{l} "),
        None => String::new(),
    };
    let lt_arg = match lt {
        Some(l) => format!("<{l}>"),
        None => String::new(),
    };
    match ty {
        AbiType::Void => "()".to_owned(),
        AbiType::Bool => "bool".to_owned(),
        AbiType::I8 => "i8".to_owned(),
        AbiType::U8 => "u8".to_owned(),
        AbiType::I16 => "i16".to_owned(),
        AbiType::U16 => "u16".to_owned(),
        AbiType::I32 => "i32".to_owned(),
        AbiType::U32 => "u32".to_owned(),
        AbiType::I64 => "i64".to_owned(),
        AbiType::U64 => "u64".to_owned(),
        AbiType::Isize => "isize".to_owned(),
        AbiType::Usize => "usize".to_owned(),
        AbiType::F32 => "f32".to_owned(),
        AbiType::F64 => "f64".to_owned(),
        AbiType::Vec2 => "Vec2".to_owned(),
        AbiType::Vec3 => "Vec3".to_owned(),
        AbiType::Vec4 => "Vec4".to_owned(),
        AbiType::Mat4 => "Mat4".to_owned(),
        AbiType::Str => format!("&{lt_ref}str"),
        AbiType::Slice { elem, mutable } => {
            if *mutable {
                format!("&{lt_ref}mut [{}]", rs_type_name_lt(module, elem, lt))
            } else {
                format!("&{lt_ref}[{}]", rs_type_name_lt(module, elem, lt))
            }
        }
        AbiType::Struct(id) => {
            let s = &module.structs[id.0];
            if s.fields.iter().any(|f| type_has_borrow(module, &f.ty)) {
                format!("{}{lt_arg}", s.name)
            } else {
                s.name.clone()
            }
        }
        AbiType::Enum(id) => {
            let e = &module.enums[id.0];
            if e.variants
                .iter()
                .any(|v| v.payload.as_ref().is_some_and(|p| type_has_borrow(module, p)))
            {
                format!("{}{lt_arg}", e.name)
            } else {
                e.name.clone()
            }
        }
        AbiType::Handle(id) => module.handles[id.0].name.clone(),
        AbiType::Array(elem, len) => format!("[{}; {len}]", rs_type_name_lt(module, elem, lt)),
        AbiType::Tuple(elems) => {
            let parts: Vec<String> = elems
                .iter()
                .map(|e| rs_type_name_lt(module, e, lt))
                .collect();
            format!("({})", parts.join(", "))
        }
        AbiType::Option(inner) => format!("Option<{}>", rs_type_name_lt(module, inner, lt)),
        AbiType::Result { ok, err } => {
            format!(
                "Result<{}, {}>",
                rs_type_name_lt(module, ok, lt),
                rs_type_name_lt(module, err, lt)
            )
        }
        AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. }
        | AbiType::CallerBuffer
        | AbiType::OwnedBuffer
        | AbiType::AbiError => rs_ffi_type(module, ty),
    }
}

fn rs_param_type(module: &ExportModule, ty: &AbiType, mode: Passing, named_lt: bool) -> String {
    if matches!(ty, AbiType::Str | AbiType::Slice { .. }) {
        return rs_type_name(module, ty, named_lt);
    }
    let base = rs_type_name(module, ty, named_lt);
    match mode {
        Passing::ReadRef => format!("&{base}"),
        Passing::MutRef => format!("&mut {base}"),
        Passing::Value | Passing::IndirectValue => base,
    }
}

fn rs_ffi_type(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Str | AbiType::Slice { .. } => {
            format!("ffi::Slime{}", module.mangle_type_name(ty))
        }
        AbiType::Handle(id) => format!("Raw{}", module.handles[id.0].name),
        _ => rs_ffi_type_inner(module, ty),
    }
}

fn rs_ffi_type_inner(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "()".to_owned(),
        AbiType::Bool => "u8".to_owned(),
        AbiType::I8 => "i8".to_owned(),
        AbiType::U8 => "u8".to_owned(),
        AbiType::I16 => "i16".to_owned(),
        AbiType::U16 => "u16".to_owned(),
        AbiType::I32 => "i32".to_owned(),
        AbiType::U32 => "u32".to_owned(),
        AbiType::I64 => "i64".to_owned(),
        AbiType::U64 => "u64".to_owned(),
        AbiType::Isize => "isize".to_owned(),
        AbiType::Usize => "usize".to_owned(),
        AbiType::F32 => "f32".to_owned(),
        AbiType::F64 => "f64".to_owned(),
        AbiType::Vec2 => "Vec2".to_owned(),
        AbiType::Vec3 => "Vec3".to_owned(),
        AbiType::Vec4 => "Vec4".to_owned(),
        AbiType::Mat4 => "Mat4".to_owned(),
        AbiType::Struct(id) => {
            if struct_is_ffi_direct(module, id.0) {
                module.structs[id.0].name.clone()
            } else {
                format!("Raw{}", module.structs[id.0].name)
            }
        }
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "i32".to_owned(),
        AbiType::Enum(id) => format!("Raw{}", module.enums[id.0].name),
        AbiType::Handle(id) => format!("Raw{}", module.handles[id.0].name),
        AbiType::Str | AbiType::Slice { .. } => {
            format!("Slime{}", module.mangle_type_name(ty))
        }
        AbiType::Array(_, _)
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => {
            format!("Slime{}", module.mangle_type_name(ty))
        }
        AbiType::CallerBuffer => "SlimeCallerBuffer".to_owned(),
        AbiType::OwnedBuffer => "SlimeOwnedBuffer".to_owned(),
        AbiType::AbiError => "SlimeAbiError".to_owned(),
    }
}

fn rs_raw_field_type(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Array(elem, len) => format!("[{}; {len}]", rs_ffi_type_inner(module, elem)),
        _ => rs_ffi_type_inner(module, ty),
    }
}

fn collect_slice_types(module: &ExportModule) -> Vec<(AbiType, bool)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    fn visit(ty: &AbiType, seen: &mut BTreeSet<String>, out: &mut Vec<(AbiType, bool)>) {
        match ty {
            AbiType::Slice { elem, mutable } => {
                let key = format!("{mutable}:{elem:?}");
                if seen.insert(key) {
                    out.push(((**elem).clone(), *mutable));
                }
                visit(elem, seen, out);
            }
            AbiType::Array(inner, _) | AbiType::Option(inner) => visit(inner, seen, out),
            AbiType::Tuple(items) => items.iter().for_each(|e| visit(e, seen, out)),
            AbiType::Result { ok, err } => {
                visit(ok, seen, out);
                visit(err, seen, out);
            }
            AbiType::Callback { params, ret, .. } => {
                params.iter().for_each(|p| visit(p, seen, out));
                visit(ret, seen, out);
            }
            AbiType::AsyncCompletion { result } => visit(result, seen, out),
            _ => {}
        }
    }
    for s in &module.structs {
        s.fields.iter().for_each(|f| visit(&f.ty, &mut seen, &mut out));
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                visit(p, &mut seen, &mut out);
            }
        }
    }
    for f in &module.functions {
        f.params.iter().for_each(|p| visit(&p.ty, &mut seen, &mut out));
        visit(&f.ret, &mut seen, &mut out);
    }
    out
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn validate_no_nested_nondirect_slices(module: &ExportModule) -> Result<(), AbiError> {
    fn check(module: &ExportModule, ty: &AbiType, ctx: &str) -> Result<(), AbiError> {
        match ty {
            AbiType::Slice { elem, .. } if !type_is_ffi_direct(module, elem) => {
                Err(AbiError::InvalidSliceElement {
                    detail: format!(
                        "non-direct slice element `{elem:?}` nested inside {ctx} cannot be borrowed zero-copy without data loss"
                    ),
                })
            }
            AbiType::Struct(id) => {
                for f in &module.structs[id.0].fields {
                    check(module, &f.ty, ctx)?;
                }
                Ok(())
            }
            AbiType::Enum(id) => {
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        check(module, p, ctx)?;
                    }
                }
                Ok(())
            }
            AbiType::Array(inner, _) | AbiType::Option(inner) => check(module, inner, ctx),
            AbiType::Tuple(elems) => {
                for e in elems {
                    check(module, e, ctx)?;
                }
                Ok(())
            }
            AbiType::Result { ok, err } => {
                check(module, ok, ctx)?;
                check(module, err, ctx)
            }
            _ => Ok(()),
        }
    }
    for s in &module.structs {
        for f in &s.fields {
            check(module, &f.ty, &format!("struct `{}.{}`", s.name, f.name))?;
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                check(module, p, &format!("enum `{}::{}`", e.name, v.name))?;
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            // Top-level slice params marshal via Vec; only nested slices inside aggregates fail.
            if !matches!(p.ty, AbiType::Slice { .. }) {
                check(module, &p.ty, &format!("param `{}.{}`", f.name, p.name))?;
            }
        }
        check(module, &f.ret, &format!("return of `{}`", f.name))?;
    }
    Ok(())
}

fn emit_owned_buffer_raii(out: &mut String) {
    out.push_str(
        r#"/// Safe RAII wrapper over `SlimeOwnedBuffer` that calls the provenance allocator's
/// `dealloc` hook at most once on drop.
pub struct OwnedBuffer {
    raw: ffi::SlimeOwnedBuffer,
    alive: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

const OWNED_BUF_FLAG_FREED: u32 = 1 << 0;
const OWNED_BUF_FLAG_ZERO_SIZE: u32 = 1 << 1;

impl OwnedBuffer {
    /// Wraps a raw `SlimeOwnedBuffer` returned across the C ABI.
    ///
    /// # Safety
    /// The caller must guarantee unique ownership of `raw` and that, when `ptr` is non-null
    /// and `SLIME_OWNED_BUF_FLAG_ZERO_SIZE` is unset, `provenance.vtable` points to a valid
    /// live `SlimeMemResourceVtable` whose `dealloc` hook matches `(provenance.ctx, ptr, cap, align)`.
    pub unsafe fn from_raw(raw: ffi::SlimeOwnedBuffer) -> Self {
        Self { raw, alive: true, _not_send_sync: core::marker::PhantomData }
    }
    pub fn len(&self) -> usize { self.raw.len }
    pub fn is_empty(&self) -> bool { self.raw.len == 0 }
    pub fn as_slice(&self) -> &[u8] {
        if !self.alive || self.raw.len == 0 { return &[]; }
        _slice_from_ffi(self.raw.ptr, self.raw.len)
    }
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        if !self.alive || self.raw.len == 0 { return &mut []; }
        _mut_slice_from_ffi(self.raw.ptr, self.raw.len)
    }
    pub fn try_free(mut self) -> Result<(), &'static str> {
        self.release_inner()
    }
    fn release_inner(&mut self) -> Result<(), &'static str> {
        if !self.alive || (self.raw.flags & OWNED_BUF_FLAG_FREED) != 0 {
            return Err("OwnedBuffer already freed");
        }
        self.alive = false;
        self.raw.flags |= OWNED_BUF_FLAG_FREED;
        if (self.raw.flags & OWNED_BUF_FLAG_ZERO_SIZE) != 0 || self.raw.ptr.is_null() {
            return Ok(());
        }
        if self.raw.provenance.vtable.is_null() {
            return Err("OwnedBuffer missing allocator provenance vtable");
        }
        let vt = unsafe { &*(self.raw.provenance.vtable as *const ffi::SlimeMemResourceVtable) };
        let Some(dealloc) = vt.dealloc else {
            return Err("OwnedBuffer provenance vtable missing dealloc");
        };
        unsafe { dealloc(self.raw.provenance.ctx, self.raw.ptr as *mut core::ffi::c_void, self.raw.cap, self.raw.align); }
        self.raw.ptr = core::ptr::null_mut();
        self.raw.len = 0;
        self.raw.cap = 0;
        Ok(())
    }
}

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

"#,
    );
}

fn rs_crate_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 6);
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "slime_module".to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    if is_rust_keyword(&out) {
        out.push_str("_crate");
    }
    out
}

fn rs_param_ident(name: &str) -> String {
    if name.starts_with("__slime_") {
        format!("p_{name}")
    } else {
        rs_ident(name)
    }
}

fn is_rust_keyword(name: &str) -> bool {
    matches!(
        name,
        "abstract" | "as" | "async" | "await" | "become" | "box" | "break" | "const"
            | "continue" | "crate" | "do" | "dyn" | "else" | "enum" | "extern" | "false"
            | "final" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "macro"
            | "match" | "mod" | "move" | "mut" | "override" | "priv" | "pub" | "ref"
            | "return" | "Self" | "self" | "static" | "struct" | "super" | "trait" | "true"
            | "try" | "type" | "typeof" | "unsafe" | "unsized" | "use" | "virtual" | "where"
            | "while" | "yield"
    )
}

fn rs_ident(name: &str) -> String {
    // Rust prohibits raw identifiers (`r#...`) for path/receiver keywords.
    if matches!(name, "self" | "Self" | "super" | "crate") {
        return format!("{name}_");
    }
    if is_rust_keyword(name) {
        format!("r#{name}")
    } else {
        name.to_owned()
    }
}
