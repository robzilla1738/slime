//! Gzips embedded C/H/Objective-C runtime sources and wasm math sources into
//! `OUT_DIR` with a deterministic header (`mtime = 0`) so `slime-llvm` (and
//! `slime-cli`, reusing the shared blobs) decompress them on demand without
//! carrying raw uncompressed copies in `.rodata`.
use std::fs;
use std::io::Write as _;
use std::path::Path;

use flate2::{Compression, GzBuilder};

fn main() {
    // Shared with slime-cli runtime RPC helpers (11 files). Emitted as
    // `pub static` so cross-crate references share a single `.rodata` copy.
    const SHARED_EMBEDS: &[(&str, &str)] = &[
        ("SLIME_WIN32_H_GZ", "../../runtime/win32-compat/slime_win32.h"),
        ("SLIME_IO_H_GZ", "../../runtime/slime-rt-io/slime_io.h"),
        ("SLIME_IO_V1_H_GZ", "../../runtime/slime-rt-io/slime_io_v1.h"),
        ("SLIME_NET_V1_C_GZ", "../../runtime/slime-rt-io/slime_net_v1.c"),
        ("SLIME_CAP_NET_C_GZ", "../../runtime/slime-rt-io/slime_cap_net.c"),
        ("SLIME_STORE_H_GZ", "../../runtime/slime-rt-store/slime_store.h"),
        ("SLIME_STORE_C_GZ", "../../runtime/slime-rt-store/slime_store.c"),
        ("SLIME_CAP_DB_C_GZ", "../../runtime/slime-rt-store/slime_cap_db.c"),
        ("SLIME_TLS_H_GZ", "../../runtime/slime-rt-tls/slime_tls.h"),
        ("SLIME_TLS_C_GZ", "../../runtime/slime-rt-tls/slime_tls.c"),
        ("SLIME_CAP_TLS_C_GZ", "../../runtime/slime-rt-tls/slime_cap_tls.c"),
    ];
    // slime-llvm-only driver runtime (31 files), freestanding wasm math (15 files), and IR templates (3 files).
    const PRIVATE_EMBEDS: &[(&str, &str)] = &[
        ("SLIME_RT_H_GZ", "../../runtime/slime-rt-c/slime_rt.h"),
        ("SLIME_RT_C_GZ", "../../runtime/slime-rt-c/slime_rt.c"),
        ("SLIME_PRIMITIVES_H_GZ", "../../runtime/slime-rt-c/slime_primitives.h"),
        ("SLIME_TRUSTED_WRAPPERS_H_GZ", "../../runtime/slime-rt-c/slime_trusted_wrappers.h"),
        ("SLIME_CAP_CLOCK_C_GZ", "../../runtime/slime-rt-io/slime_cap_clock.c"),
        ("SLIME_LIFECYCLE_H_GZ", "../../runtime/slime-rt-io/lifecycle/slime_lifecycle.h"),
        ("SLIME_LIFECYCLE_C_GZ", "../../runtime/slime-rt-io/lifecycle/slime_lifecycle.c"),
        ("SLIME_CHILD_SCOPE_H_GZ", "../../runtime/slime-rt-io/lifecycle/slime_child_scope.h"),
        ("SLIME_CHILD_SCOPE_C_GZ", "../../runtime/slime-rt-io/lifecycle/slime_child_scope.c"),
        ("SLIME_CAP_PROCESS_C_GZ", "../../runtime/slime-rt-io/slime_cap_process.c"),
        ("SLIME_IO_C_GZ", "../../runtime/slime-rt-io/slime_io.c"),
        ("SLIME_IO_V1_C_GZ", "../../runtime/slime-rt-io/slime_io_v1.c"),
        ("SLIME_CAP_FS_C_GZ", "../../runtime/slime-rt-io/slime_cap_fs.c"),
        ("SLIME_HTTP_V1_H_GZ", "../../runtime/slime-rt-io/slime_http_v1.h"),
        ("SLIME_HANDLE_TABLE_H_GZ", "../../runtime/slime-rt-io/slime_handle_table.h"),
        ("SLIME_CAP_HTTP_C_GZ", "../../runtime/slime-rt-io/slime_cap_http.c"),
        ("SLIME_CAP_WS_C_GZ", "../../runtime/slime-rt-io/slime_cap_ws.c"),
        ("SLIME_DESKTOP_V1_H_GZ", "../../runtime/slime-rt-desktop/slime_desktop_v1.h"),
        ("SLIME_DESKTOP_V1_C_GZ", "../../runtime/slime-rt-desktop/slime_desktop_v1.c"),
        ("SLIME_CAP_DESKTOP_C_GZ", "../../runtime/slime-rt-desktop/slime_cap_desktop.c"),
        ("SLIME_A11Y_V1_H_GZ", "../../runtime/slime-rt-desktop/slime_a11y_v1.h"),
        ("SLIME_A11Y_V1_C_GZ", "../../runtime/slime-rt-desktop/slime_a11y_v1.c"),
        ("SLIME_MENU_MACOS_H_GZ", "../../runtime/slime-rt-desktop/slime_menu_macos.h"),
        ("SLIME_MENU_MACOS_M_GZ", "../../runtime/slime-rt-desktop/slime_menu_macos.m"),
        ("SLIME_RECORD_H_GZ", "../../runtime/slime-rt-record/slime_record.h"),
        ("SLIME_RECORD_C_GZ", "../../runtime/slime-rt-record/slime_record.c"),
        ("SLIME_RUNTIME_RECORD_C_GZ", "../../runtime/slime-rt-record/slime_runtime_record.c"),
        ("SLIME_CHECKPOINT_H_GZ", "../../runtime/slime-rt-checkpoint/slime_checkpoint.h"),
        ("SLIME_CHECKPOINT_C_GZ", "../../runtime/slime-rt-checkpoint/slime_checkpoint.c"),
        ("SLIME_TASKS_H_GZ", "../../runtime/slime-rt-tasks/slime_tasks.h"),
        ("SLIME_TASKS_C_GZ", "../../runtime/slime-rt-tasks/slime_tasks.c"),
        ("WASM_MATH_SLIME_MATH_H_GZ", "src/wasm_math/cr/slime_math.h"),
        ("WASM_MATH_SLIME_MATH_FMOD_C_GZ", "src/wasm_math/cr/slime_math_fmod.c"),
        ("WASM_MATH_SLIME_MATH_HALF_C_GZ", "src/wasm_math/cr/slime_math_half.c"),
        ("WASM_MATH_SLIME_MATH_BF_H_GZ", "src/wasm_math/cr/slime_math_bf.h"),
        ("WASM_MATH_SLIME_MATH_TABLES_H_GZ", "src/wasm_math/cr/slime_math_tables.h"),
        ("WASM_MATH_SLIME_MATH_BF_C_GZ", "src/wasm_math/cr/slime_math_bf.c"),
        ("WASM_MATH_SLIME_MATH_F32_C_GZ", "src/wasm_math/cr/slime_math_f32.c"),
        ("WASM_MATH_SLIME_MATH_FMA_C_GZ", "src/wasm_math/cr/slime_math_fma.c"),
        ("WASM_MATH_SLIME_MATH_F64_C_GZ", "src/wasm_math/cr/slime_math_f64.c"),
        ("WASM_MATH_MATH_H_GZ", "src/wasm_math/math.h"),
        ("WASM_MATH_FEATURES_H_GZ", "src/wasm_math/features.h"),
        ("WASM_MATH_LIBM_H_GZ", "src/wasm_math/libm.h"),
        ("WASM_MATH_ROUNDF_C_GZ", "src/wasm_math/roundf.c"),
        ("WASM_MATH_ROUND_C_GZ", "src/wasm_math/round.c"),
        ("WASM_MATH_COPYRIGHT_GZ", "src/wasm_math/COPYRIGHT"),
        ("RETIRE_SLOTS_IR_GZ", "src/retire_slots.ir"),
        ("RETAIN_PATTERN_IR_GZ", "src/retain_pattern.ir"),
        ("WASM_HEAP_IR_GZ", "src/wasm_heap.ir"),
    ];

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let manifest_path = Path::new(&manifest_dir);
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let out_path = Path::new(&out_dir);
    let mut index = String::from("// @generated by crates/slime-llvm/build.rs\n");

    for (decl, entries) in [("pub static", SHARED_EMBEDS), ("pub const", PRIVATE_EMBEDS)] {
        for &(const_name, rel) in entries {
            let src_path = manifest_path.join(rel);
            println!("cargo::rerun-if-changed={}", src_path.display());
            let raw = fs::read(&src_path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let mut enc = GzBuilder::new().mtime(0).write(Vec::new(), Compression::best());
            enc.write_all(&raw).unwrap_or_else(|e| panic!("gzip {rel}: {e}"));
            let gz = enc.finish().unwrap_or_else(|e| panic!("finish gzip {rel}: {e}"));
            let file_name = format!("{const_name}.gz");
            fs::write(out_path.join(&file_name), gz).expect("write gzipped embed");
            index.push_str(&format!(
                "{decl} {const_name}: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{file_name}\"));\n"
            ));
        }
    }
    fs::write(out_path.join("llvm_embeds.rs"), index).expect("write llvm_embeds.rs");
}
