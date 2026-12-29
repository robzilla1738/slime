#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::fixtures::web_physics_lib_module;
use slime_interop::{
    emit_c_header, emit_mjs_wrapper, emit_ts_declarations, evaluate_budgets, format_size_json,
    format_size_table, parse_elf_size, parse_pe_size, parse_wasm_size, AbiEnum, AbiEnumVariant, AbiError,
    AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl, CEmitOptions, ExportModule,
    SizeKind, SizeReport, TargetAbi, TsEmitOptions,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_interop_{prefix}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// File URL accepted by Node's ESM loader on both Unix and Windows.
fn file_url(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('\\', "/");
    if !s.starts_with('/') {
        s.insert(0, '/');
    }
    let mut out = String::from("file://");
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[test]
fn abi_layout_and_validation_rules() {
    let m = web_physics_lib_module();
    m.validate().unwrap();

    // Body2D = { pos: Vec2 (8), vel: Vec2 (8), inv_mass: f32 (4), radius: f32 (4) } = 24 B, align 4.
    let body_l = m.layout_of(&AbiType::Struct(slime_interop::StructId(0)), TargetAbi::WASM32).unwrap();
    assert_eq!(body_l.size, 24);
    assert_eq!(body_l.align, 4);
    assert_eq!(body_l.field_offset("pos"), Some(0));
    assert_eq!(body_l.field_offset("vel"), Some(8));
    assert_eq!(body_l.field_offset("inv_mass"), Some(16));
    assert_eq!(body_l.field_offset("radius"), Some(20));

    // Result<Body2D, PhysicsError> = u8 tag (0) + pad(3) + union(24) = 28 B, align 4.
    let res_l = m
        .layout_of(
            &AbiType::Result {
                ok: Box::new(AbiType::Struct(slime_interop::StructId(0))),
                err: Box::new(AbiType::Enum(slime_interop::EnumId(0))),
            },
            TargetAbi::WASM32,
        )
        .unwrap();
    assert_eq!(res_l.size, 28);
    assert_eq!(res_l.align, 4);
    assert_eq!(res_l.payload_offset, Some(4));

    // Reject cyclic by-value struct.
    let mut cyclic = ExportModule::new("cyclic");
    let sid = cyclic.add_struct(AbiStruct {
        name: "Node".to_string(),
        fields: vec![AbiField {
            name: "next".to_string(),
            ty: AbiType::Option(Box::new(AbiType::Struct(slime_interop::StructId(0)))),
            doc: None,
        }],
        doc: None,
    });
    assert_eq!(sid.0, 0);
    assert!(matches!(cyclic.validate(), Err(AbiError::CyclicType { .. })));

    // Reject slice of slices, duplicate export symbol, invalid budget, duplicate enum tag.
    let mut bad = ExportModule::new("bad");
    bad.add_function(AbiFunc {
        name: "f".to_string(),
        export_symbol: "sym".to_string(),
        params: vec![AbiParam {
            name: "x".to_string(),
            ty: AbiType::Slice {
                elem: Box::new(AbiType::Str),
                mutable: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    assert!(matches!(bad.validate(), Err(AbiError::InvalidSliceElement { .. })));

    let mut bad_tag = ExportModule::new("bad_tag");
    bad_tag.add_enum(AbiEnum {
        name: "E".to_string(),
        variants: vec![
            AbiEnumVariant { name: "A".to_string(), payload: None, tag: 1 },
            AbiEnumVariant { name: "B".to_string(), payload: None, tag: 1 },
        ],
        doc: None,
    });
    assert!(matches!(bad_tag.validate(), Err(AbiError::DuplicateEnumTag { .. })));

    let mut bad_budget = ExportModule::new("bad_budget");
    bad_budget.budget.max_gzip_kb = Some(f64::NAN);
    assert!(matches!(bad_budget.validate(), Err(AbiError::InvalidBudget("max_gzip_kb"))));
}

#[test]
fn c_header_rejects_names_reserved_in_c_or_cpp() {
    let mut module = web_physics_lib_module();
    let original = module.functions[0].export_symbol.clone();
    module.functions[0].export_symbol = "double".into();
    assert!(matches!(
        emit_c_header(&module, &CEmitOptions::default()),
        Err(AbiError::InvalidIdent { kind: "C/C++ reserved export symbol", name }) if name == "double"
    ));
    module.functions[0].export_symbol = "slime_double".into();
    assert!(emit_c_header(&module, &CEmitOptions::default()).is_ok());
    for name in ["a__b", "_hidden", "NULL", "SIZE_MAX", "INT32_MAX"] {
        module.functions[0].export_symbol = name.into();
        assert!(matches!(
            emit_c_header(&module, &CEmitOptions::default()),
            Err(AbiError::InvalidIdent { .. })
        ), "accepted C/C++ reserved symbol {name}");
    }
    module.functions[0].export_symbol = original;
    let field = module.structs[0].fields[0].name.clone();
    module.structs[0].fields[0].name = "class".into();
    assert!(matches!(
        emit_c_header(&module, &CEmitOptions::default()),
        Err(AbiError::InvalidIdent { kind: "C/C++ reserved field", name }) if name == "class"
    ));
    module.structs[0].fields[0].name = field;
    assert!(emit_c_header(&module, &CEmitOptions::default()).is_ok());
    let mut enums = ExportModule::new("enums");
    enums.add_enum(AbiEnum {
        name: "State".into(),
        variants: vec![AbiEnumVariant { name: "class".into(), payload: None, tag: 0 }],
        doc: None,
    });
    let unit_header = emit_c_header(&enums, &CEmitOptions::default()).unwrap();
    let tmp = TempDir::new("c_unit_keyword");
    let header = tmp.path().join("enums.h");
    fs::write(&header, unit_header).unwrap();
    for (compiler, lang) in [("clang", "c-header"), ("clang++", "c++-header")] {
        let output = Command::new(compiler)
            .args(["-Werror", "-pedantic", "-x", lang, "-fsyntax-only"])
            .arg(&header)
            .output()
            .unwrap();
        assert!(output.status.success(), "{compiler}: {}", String::from_utf8_lossy(&output.stderr));
    }
    let mut collision = ExportModule::new("collision");
    collision.add_enum(AbiEnum {
        name: "State".into(),
        variants: vec![
            AbiEnumVariant { name: "Idle".into(), payload: None, tag: 0 },
            AbiEnumVariant { name: "Busy".into(), payload: Some(AbiType::U32), tag: 1 },
        ],
        doc: None,
    });
    collision.add_struct(AbiStruct {
        name: "StateTag".into(),
        fields: vec![AbiField { name: "value".into(), ty: AbiType::U32, doc: None }],
        doc: None,
    });
    let collision_header = emit_c_header(&collision, &CEmitOptions::default()).unwrap();
    let header = tmp.path().join("collision.h");
    fs::write(&header, collision_header).unwrap();
    for (compiler, lang) in [("clang", "c-header"), ("clang++", "c++-header")] {
        let output = Command::new(compiler)
            .args(["-Werror", "-pedantic", "-x", lang, "-fsyntax-only"])
            .arg(&header)
            .output()
            .unwrap();
        assert!(output.status.success(), "{compiler}: {}", String::from_utf8_lossy(&output.stderr));
    }
}

#[test]
fn c11_and_cpp17_generated_header_compiles_and_runs_strictly() {
    let tmp = TempDir::new("c_abi");
    let m = web_physics_lib_module();
    let rt_dir = repo_root().join("runtime/slime-rt-c");

    // Emit standalone header AND slime_rt.h-linked header.
    let standalone_h = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    })
    .unwrap();
    let linked_h = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: true,
        emit_static_asserts: true,
    })
    .unwrap();

    let h_standalone_path = tmp.path().join("web_physics_standalone.h");
    let h_linked_path = tmp.path().join("web_physics_lib.h");
    fs::write(&h_standalone_path, &standalone_h).unwrap();
    fs::write(&h_linked_path, &linked_h).unwrap();

    let impl_c = r#"
#include "web_physics_lib.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

static uint32_t g_live_worlds = 0;

PhysicsWorld slime_physics_world_create(void) {
    g_live_worlds += 1;
    PhysicsWorld w = { g_live_worlds };
    return w;
}

void slime_physics_world_destroy(PhysicsWorld handle) {
    (void)handle;
    if (g_live_worlds == 0) slime_trap(SLIME_TRAP_GENERATION);
    g_live_worlds -= 1;
}

uint32_t slime_physics_world_step_count(PhysicsWorld world) {
    return world.id * 10u;
}

SlimeResult_Body2D_PhysicsError validate_body(SlimeVec2 pos, SlimeVec2 vel, float mass, float radius) {
    SlimeResult_Body2D_PhysicsError out;
    if (mass < 0.0f) {
        out.is_ok = 0;
        out.payload.err = PhysicsError_InvalidMass;
        return out;
    }
    if (radius <= 0.0f) {
        out.is_ok = 0;
        out.payload.err = PhysicsError_InvalidRadius;
        return out;
    }
    out.is_ok = 1;
    out.payload.ok.pos = pos;
    out.payload.ok.vel = vel;
    out.payload.ok.inv_mass = (mass == 0.0f) ? 0.0f : (1.0f / mass);
    out.payload.ok.radius = radius;
    return out;
}

Body2D integrate_body(Body2D body, SlimeVec2 force, float dt) {
    if (body.inv_mass == 0.0f) return body;
    body.vel.x += force.x * body.inv_mass * dt;
    body.vel.y += force.y * body.inv_mass * dt;
    body.pos.x += body.vel.x * dt;
    body.pos.y += body.vel.y * dt;
    return body;
}

void slime_physics_integrate_batch(SlimeMutSlice_Body2D bodies, SlimeVec2 gravity, float dt) {
    for (size_t i = 0; i < bodies.len; ++i) {
        if (bodies.ptr[i].inv_mass > 0.0f) {
            bodies.ptr[i].vel.x += gravity.x * dt;
            bodies.ptr[i].vel.y += gravity.y * dt;
            bodies.ptr[i].pos.x += bodies.ptr[i].vel.x * dt;
            bodies.ptr[i].pos.y += bodies.ptr[i].vel.y * dt;
        }
    }
}

Aabb2D aabb_from_body(Body2D body) {
    Aabb2D r;
    r.min.x = body.pos.x - body.radius;
    r.min.y = body.pos.y - body.radius;
    r.max.x = body.pos.x + body.radius;
    r.max.y = body.pos.y + body.radius;
    return r;
}

uint8_t aabb_intersects(Aabb2D a, Aabb2D b) {
    return (a.min.x <= b.max.x && a.max.x >= b.min.x &&
            a.min.y <= b.max.y && a.max.y >= b.min.y) ? 1 : 0;
}

SlimeOption_CollisionHit circle_overlap(Body2D a, Body2D b) {
    SlimeOption_CollisionHit out = {0};
    float dx = b.pos.x - a.pos.x;
    float dy = b.pos.y - a.pos.y;
    float d2 = dx * dx + dy * dy;
    float rs = a.radius + b.radius;
    if (d2 >= rs * rs) return out;
    out.is_some = 1;
    if (d2 <= 1e-6f) {
        out.value.normal.x = 1.0f;
        out.value.normal.y = 0.0f;
        out.value.depth = rs;
    } else {
        float d = sqrtf(d2);
        out.value.normal.x = dx / d;
        out.value.normal.y = dy / d;
        out.value.depth = rs - d;
    }
    return out;
}

SlimeTuple_Body2D_Body2D resolve_impulse(Body2D a, Body2D b, CollisionHit hit, float restitution) {
    SlimeTuple_Body2D_Body2D out = { a, b };
    float inv_sum = a.inv_mass + b.inv_mass;
    if (inv_sum == 0.0f) return out;
    float rvx = b.vel.x - a.vel.x;
    float rvy = b.vel.y - a.vel.y;
    float vel_n = rvx * hit.normal.x + rvy * hit.normal.y;
    if (vel_n < 0.0f) {
        float e = restitution < 0.0f ? 0.0f : (restitution > 1.0f ? 1.0f : restitution);
        float j = -(1.0f + e) * vel_n / inv_sum;
        out._0.vel.x -= hit.normal.x * j * a.inv_mass;
        out._0.vel.y -= hit.normal.y * j * a.inv_mass;
        out._1.vel.x += hit.normal.x * j * b.inv_mass;
        out._1.vel.y += hit.normal.y * j * b.inv_mass;
    }
    float c = hit.depth / inv_sum;
    out._0.pos.x -= hit.normal.x * c * a.inv_mass;
    out._0.pos.y -= hit.normal.y * c * a.inv_mass;
    out._1.pos.x += hit.normal.x * c * b.inv_mass;
    out._1.pos.y += hit.normal.y * c * b.inv_mass;
    return out;
}

SlimeResult_F32_PhysicsError safe_step_time(float dt) {
    SlimeResult_F32_PhysicsError out;
    if (dt <= 0.0f || dt > 0.25f) {
        out.is_ok = 0;
        out.payload.err = PhysicsError_InvalidTimeStep;
        return out;
    }
    out.is_ok = 1;
    out.payload.ok = dt;
    return out;
}

int main(void) {
    SlimeResult_Body2D_PhysicsError ra = validate_body((SlimeVec2){0.0f, 0.0f}, (SlimeVec2){10.0f, 0.0f}, 1.0f, 1.0f);
    SlimeResult_Body2D_PhysicsError rb = validate_body((SlimeVec2){1.5f, 0.0f}, (SlimeVec2){-10.0f, 0.0f}, 1.0f, 1.0f);
    SlimeResult_Body2D_PhysicsError bad = validate_body((SlimeVec2){0.0f, 0.0f}, (SlimeVec2){0.0f, 0.0f}, -1.0f, 1.0f);
    slime_assert(ra.is_ok && rb.is_ok && !bad.is_ok && bad.payload.err == PhysicsError_InvalidMass, "validate_body failed", __FILE__, __LINE__);
    slime_assert(aabb_intersects(aabb_from_body(ra.payload.ok), aabb_from_body(rb.payload.ok)), "aabb failed", __FILE__, __LINE__);
    SlimeOption_CollisionHit hit = circle_overlap(ra.payload.ok, rb.payload.ok);
    slime_assert(hit.is_some && fabsf(hit.value.depth - 0.5f) < 0.01f, "overlap failed", __FILE__, __LINE__);
    SlimeTuple_Body2D_Body2D resolved = resolve_impulse(ra.payload.ok, rb.payload.ok, hit.value, 1.0f);
    slime_assert(resolved._0.vel.x < 0.0f && resolved._1.vel.x > 0.0f, "impulse failed", __FILE__, __LINE__);
    Body2D batch[2] = { ra.payload.ok, rb.payload.ok };
    slime_physics_integrate_batch((SlimeMutSlice_Body2D){ batch, 2 }, (SlimeVec2){0.0f, -10.0f}, 0.1f);
    slime_assert(batch[0].vel.y < -0.9f, "batch failed", __FILE__, __LINE__);
    PhysicsWorld w = slime_physics_world_create();
    slime_assert(slime_physics_world_step_count(w) == 10u, "handle failed", __FILE__, __LINE__);
    slime_physics_world_destroy(w);
    return 0;
}
"#;
    let c_path = tmp.path().join("driver.c");
    let exe_path = tmp.path().join(if cfg!(windows) { "driver_c.exe" } else { "driver_c" });
    fs::write(&c_path, impl_c).unwrap();

    let mut build_c = Command::new("clang");
    build_c.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pedantic"]);
    if cfg!(windows) {
        build_c.args(["-D_CRT_SECURE_NO_WARNINGS", "-fms-runtime-lib=dll"]);
    }
    build_c
        .arg(format!("-I{}", tmp.path().display()))
        .arg(format!("-I{}", rt_dir.display()))
        .arg(&c_path)
        .arg(rt_dir.join("slime_rt.c"));
    if !cfg!(windows) {
        build_c.arg("-lm");
    }
    let status = build_c.arg("-o").arg(&exe_path).status().unwrap();
    assert!(status.success(), "clang C11 compilation failed");
    assert!(Command::new(&exe_path).status().unwrap().success());

    // Also compile standalone header as strict C11 and C++17 (with tagged enum + Str).
    let mut complex = ExportModule::new("complex_abi");
    let te = complex.add_enum(AbiEnum {
        name: "Shape".to_string(),
        variants: vec![
            AbiEnumVariant { name: "Point".to_string(), payload: None, tag: 0 },
            AbiEnumVariant { name: "Circle".to_string(), payload: Some(AbiType::F32), tag: 1 },
            AbiEnumVariant { name: "Box".to_string(), payload: Some(AbiType::Vec2), tag: 2 },
        ],
        doc: None,
    });
    complex.add_function(AbiFunc {
        name: "label_shape".to_string(),
        export_symbol: "slime_label_shape".to_string(),
        params: vec![
            AbiParam { name: "s".to_string(), ty: AbiType::Enum(te) },
            AbiParam { name: "tag".to_string(), ty: AbiType::Str },
        ],
        ret: AbiType::Result {
            ok: Box::new(AbiType::Void),
            err: Box::new(AbiType::I32),
        },
        no_alloc: false,
        doc: None,
    });
    let complex_h = emit_c_header(&complex, &CEmitOptions::default()).unwrap();
    let complex_h_path = tmp.path().join("complex_abi.h");
    fs::write(&complex_h_path, &complex_h).unwrap();

    let cpp_check = tmp.path().join("check.cpp");
    fs::write(
        &cpp_check,
        "#include \"web_physics_standalone.h\"\n#include \"complex_abi.h\"\nint main() { return SLIME_TRAP_OK; }\n",
    )
    .unwrap();
    let cpp_status = Command::new("clang++")
        .args(["-std=c++17", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
        .arg(format!("-I{}", tmp.path().display()))
        .arg(&cpp_check)
        .status()
        .unwrap();
    assert!(cpp_status.success(), "clang++ C++17 header check failed");

    let bytes = fs::read(&exe_path).unwrap();
    let (report, expected) = if cfg!(target_os = "macos") {
        let report = slime_interop::parse_macho_size("driver_c", &bytes).unwrap();
        assert!(report.sections.iter().any(|s| s.name == "__TEXT,__text"));
        (report, SizeKind::MachO)
    } else if cfg!(windows) {
        let report = parse_pe_size("driver_c.exe", &bytes).unwrap();
        assert!(report.sections.iter().any(|s| s.name == ".text"));
        (report, SizeKind::Coff)
    } else {
        let elf = parse_elf_size(&bytes).unwrap();
        assert_eq!(elf.class_bits, 64);
        assert!(elf.sections.iter().any(|s| s.name == ".text"));
        (SizeReport::from_elf("driver_c", &elf), SizeKind::Elf)
    };
    assert_eq!(report.kind, expected);
    assert!(report.code_bytes > 0);
    assert_eq!(report.raw_bytes, bytes.len() as u64);
    let budget = BudgetDecl {
        max_binary_kb: Some(1024.0),
        max_gzip_kb: None,
        max_code_kb: Some(64.0),
    };
    assert!(
        evaluate_budgets(&report, &budget).passed,
        "budget failed: kind={:?} raw_bytes={} code_bytes={} sections={:?}",
        report.kind,
        report.raw_bytes,
        report.code_bytes,
        report.sections
    );
    let table = format_size_table(&report, &budget);
    assert!(table.contains("[PASS] binary_kb"));
    let json = format_size_json(&report, &budget);
    assert!(json.contains(&format!("\"kind\":\"{}\"", expected.as_str())));
    assert!(json.contains("\"budget_passed\":true"));
}

#[test]
fn ts_and_mjs_wrapper_runs_end_to_end_against_real_wasm_in_node() {
    let tmp = TempDir::new("wasm_e2e");
    let m = web_physics_lib_module();
    let host_mjs = repo_root().join("runtime/slime-rt-web/slime_host.mjs");

    let opts = TsEmitOptions {
        host_import_path: file_url(&host_mjs),
        camel_case_functions: true,
        target: TargetAbi::WASM32,
    };
    let dts = emit_ts_declarations(&m, &opts).unwrap();
    let mjs = emit_mjs_wrapper(&m, &opts).unwrap();

    assert!(dts.contains("export interface Body2D"));
    assert!(dts.contains("export declare function loadWebPhysicsLib"));
    assert!(dts.contains("integrateBatch(bodies: Body2D[], gravity: Vec2, dt: number): void;"));
    assert!(dts.contains("export declare class PhysicsWorld"));

    let wrapper_path = tmp.path().join("web_physics_lib.mjs");
    fs::write(&wrapper_path, &mjs).unwrap();

    // Compile a real freestanding wasm32 C implementation matching the exact indirect-param/sret ABI.
    let wasm_c = r#"
#include <stdint.h>
#include <stddef.h>

typedef struct { float x, y; } Vec2;
typedef struct { Vec2 pos, vel; float inv_mass, radius; } Body2D;
typedef struct { Vec2 min, max; } Aabb2D;
typedef struct { Vec2 normal; float depth; } CollisionHit;
typedef struct { uint8_t is_some; CollisionHit value; } OptHit;
typedef struct { uint8_t is_ok; union { Body2D ok; int32_t err; } p; } ResBody;
typedef struct { uint8_t is_ok; union { float ok; int32_t err; } p; } ResF32;
typedef struct { Body2D a, b; } TupleBB;

static uint32_t g_next_id = 1;
static uint32_t g_destroyed = 0;

uint32_t slime_physics_world_create(void) { return g_next_id++; }
void slime_physics_world_destroy(uint32_t id) { g_destroyed += id; }
uint32_t slime_physics_world_step_count(uint32_t id) { return id * 10u + g_destroyed; }

void validate_body(ResBody *out, const Vec2 *pos, const Vec2 *vel, float mass, float radius) {
    if (mass < 0.0f) { out->is_ok = 0; out->p.err = 0; return; }
    if (radius <= 0.0f) { out->is_ok = 0; out->p.err = 1; return; }
    out->is_ok = 1;
    out->p.ok.pos = *pos;
    out->p.ok.vel = *vel;
    out->p.ok.inv_mass = mass == 0.0f ? 0.0f : 1.0f / mass;
    out->p.ok.radius = radius;
}

void integrate_body(Body2D *out, const Body2D *b, const Vec2 *force, float dt) {
    Body2D r = *b;
    if (r.inv_mass != 0.0f) {
        r.vel.x += force->x * r.inv_mass * dt;
        r.vel.y += force->y * r.inv_mass * dt;
        r.pos.x += r.vel.x * dt;
        r.pos.y += r.vel.y * dt;
    }
    *out = r;
}

void slime_physics_integrate_batch(Body2D *ptr, uint32_t len, const Vec2 *gravity, float dt) {
    for (uint32_t i = 0; i < len; ++i) {
        if (ptr[i].inv_mass > 0.0f) {
            ptr[i].vel.x += gravity->x * dt;
            ptr[i].vel.y += gravity->y * dt;
            ptr[i].pos.x += ptr[i].vel.x * dt;
            ptr[i].pos.y += ptr[i].vel.y * dt;
        }
    }
}

void aabb_from_body(Aabb2D *out, const Body2D *b) {
    out->min.x = b->pos.x - b->radius;
    out->min.y = b->pos.y - b->radius;
    out->max.x = b->pos.x + b->radius;
    out->max.y = b->pos.y + b->radius;
}

uint32_t aabb_intersects(const Aabb2D *a, const Aabb2D *b) {
    return (a->min.x <= b->max.x && a->max.x >= b->min.x &&
            a->min.y <= b->max.y && a->max.y >= b->min.y) ? 1u : 0u;
}

void circle_overlap(OptHit *out, const Body2D *a, const Body2D *b) {
    float dx = b->pos.x - a->pos.x;
    float dy = b->pos.y - a->pos.y;
    float d2 = dx * dx + dy * dy;
    float rs = a->radius + b->radius;
    if (d2 >= rs * rs) { out->is_some = 0; return; }
    out->is_some = 1;
    if (d2 <= 1e-6f) {
        out->value.normal.x = 1.0f; out->value.normal.y = 0.0f; out->value.depth = rs;
    } else {
        float d = __builtin_sqrtf(d2);
        out->value.normal.x = dx / d;
        out->value.normal.y = dy / d;
        out->value.depth = rs - d;
    }
}

void resolve_impulse(TupleBB *out, const Body2D *a, const Body2D *b, const CollisionHit *hit, float e) {
    Body2D oa = *a, ob = *b;
    float inv_sum = a->inv_mass + b->inv_mass;
    if (inv_sum != 0.0f) {
        float rvx = b->vel.x - a->vel.x;
        float rvy = b->vel.y - a->vel.y;
        float vn = rvx * hit->normal.x + rvy * hit->normal.y;
        if (vn < 0.0f) {
            float j = -(1.0f + e) * vn / inv_sum;
            oa.vel.x -= hit->normal.x * j * a->inv_mass;
            oa.vel.y -= hit->normal.y * j * a->inv_mass;
            ob.vel.x += hit->normal.x * j * b->inv_mass;
            ob.vel.y += hit->normal.y * j * b->inv_mass;
        }
        float c = hit->depth / inv_sum;
        oa.pos.x -= hit->normal.x * c * a->inv_mass;
        oa.pos.y -= hit->normal.y * c * a->inv_mass;
        ob.pos.x += hit->normal.x * c * b->inv_mass;
        ob.pos.y += hit->normal.y * c * b->inv_mass;
    }
    out->a = oa;
    out->b = ob;
}

void safe_step_time(ResF32 *out, float dt) {
    if (dt <= 0.0f || dt > 0.25f) { out->is_ok = 0; out->p.err = 2; return; }
    out->is_ok = 1;
    out->p.ok = dt;
}
"#;
    let c_path = tmp.path().join("physics.c");
    let wasm_path = tmp.path().join("physics.wasm");
    fs::write(&c_path, wasm_c).unwrap();

    let status = Command::new("clang")
        .args([
            "--target=wasm32-unknown-unknown",
            "-O3",
            "-nostdlib",
            "-Wl,--no-entry",
            "-Wl,--export-all",
            "-Wl,--export=__heap_base",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .status()
        .unwrap();
    assert!(status.success(), "clang wasm32 compilation failed");

    // Verify pure-Rust WASM section parser + gzip sizing matches node:zlib!
    let wasm_bytes = fs::read(&wasm_path).unwrap();
    let parsed = parse_wasm_size(&wasm_bytes).unwrap();
    assert!(parsed.raw_bytes > 0 && parsed.raw_bytes < 15 * 1024);
    assert!(parsed.gzip_bytes > 0 && parsed.gzip_bytes < parsed.raw_bytes);
    assert!(parsed.functions.iter().any(|f| f.name.as_deref() == Some("resolve_impulse")));
    let wasm_report = SizeReport::from_wasm("physics.wasm", &parsed);
    assert!(evaluate_budgets(&wasm_report, &m.budget).passed);
    let tight = BudgetDecl {
        max_binary_kb: Some(0.1),
        max_gzip_kb: None,
        max_code_kb: None,
    };
    assert!(!evaluate_budgets(&wasm_report, &tight).passed);

    // Execute generated ES module wrapper in Node.js against the real .wasm binary.
    let node_test = format!(
        r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import {{ gzipSync }} from "node:zlib";
import {{ loadWebPhysicsLib, PhysicsError, SLIME_TRAP }} from {};

const wasmBytes = fs.readFileSync({});
const mod = await loadWebPhysicsLib(wasmBytes);
assert.equal(SLIME_TRAP.ALIGNMENT, 10);

// Validate Result Ok & Err decoding.
const ra = mod.validateBody({{ x: 0, y: 0 }}, {{ x: 10, y: 0 }}, 1, 1);
const rb = mod.validateBody({{ x: 1.5, y: 0 }}, {{ x: -10, y: 0 }}, 1, 1);
const bad = mod.validateBody({{ x: 0, y: 0 }}, {{ x: 0, y: 0 }}, -2, 1);
assert.equal(ra.ok, true);
assert.equal(rb.ok, true);
assert.deepEqual(bad, {{ ok: false, error: PhysicsError.InvalidMass }});
assert.deepEqual(mod.safeStepTime(0.5), {{ ok: false, error: PhysicsError.InvalidTimeStep }});
assert.equal(mod.safeStepTime(0.016).ok, true);

// Validate structs, bool, Option Some/None, and Tuple return.
assert.equal(mod.aabbIntersects(mod.aabbFromBody(ra.value), mod.aabbFromBody(rb.value)), true);
const hit = mod.circleOverlap(ra.value, rb.value);
assert.ok(hit !== null && Math.abs(hit.depth - 0.5) < 0.001);
const far = mod.validateBody({{ x: 100, y: 0 }}, {{ x: 0, y: 0 }}, 1, 1);
assert.equal(mod.circleOverlap(ra.value, far.value), null);
const [oa, ob] = mod.resolveImpulse(ra.value, rb.value, hit, 1.0);
assert.ok(oa.vel.x < 0 && ob.vel.x > 0);
assert.ok(Math.abs((oa.vel.x + ob.vel.x) - (ra.value.vel.x + rb.value.vel.x)) < 0.001);

// Validate mutable struct slice writeback.
const bodies = [ra.value, rb.value];
mod.integrateBatch(bodies, {{ x: 0, y: -10 }}, 0.1);
assert.ok(Math.abs(bodies[0].vel.y - (-1.0)) < 0.001);
assert.ok(Math.abs(bodies[1].pos.x - 0.5) < 0.001);

// Validate opaque handle lifecycle, idempotent dispose, and use-after-dispose trap.
const w = mod.worldCreate();
assert.equal(mod.worldStepCount(w), 10);
w.dispose();
assert.equal(w.disposed, true);
w.dispose(); // idempotent
assert.throws(() => mod.worldStepCount(w), /used after dispose/);
const w2 = mod.worldCreate();
assert.equal(mod.worldStepCount(w2), 21);
w2.dispose();

// Cross-check Rust gzip (miniz_oxide level 9) closely tracks node:zlib level 9.
const nodeGz = gzipSync(wasmBytes, {{ level: 9 }}).byteLength;
assert.ok(Math.abs(nodeGz - {}) <= 64, `gzip mismatch: node=${{nodeGz}} rust={}`);
console.log("ok", wasmBytes.byteLength, nodeGz);
"#,
        serde_quote(&file_url(&wrapper_path)),
        serde_quote(&wasm_path.to_string_lossy()),
        parsed.gzip_bytes,
        parsed.gzip_bytes
    );

    let test_mjs = tmp.path().join("run_test.mjs");
    fs::write(&test_mjs, &node_test).unwrap();

    let out = Command::new("node").arg(&test_mjs).output().unwrap();
    assert!(
        out.status.success(),
        "node E2E failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn target_abi_widths_and_str_typed_array_trap_interop() {
    let mut m = ExportModule::new("dsp_utils");
    m.add_function(AbiFunc {
        name: "gain_and_sum".to_string(),
        export_symbol: "gain_and_sum".to_string(),
        params: vec![
            AbiParam {
                name: "samples".to_string(),
                ty: AbiType::Slice {
                    elem: Box::new(AbiType::F32),
                    mutable: true,
                },
            },
            AbiParam { name: "gain".to_string(), ty: AbiType::F32 },
            AbiParam { name: "label".to_string(), ty: AbiType::Str },
        ],
        ret: AbiType::F32,
        no_alloc: true,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "checked_div".to_string(),
        export_symbol: "checked_div".to_string(),
        params: vec![
            AbiParam { name: "a".to_string(), ty: AbiType::I32 },
            AbiParam { name: "b".to_string(), ty: AbiType::I32 },
        ],
        ret: AbiType::I32,
        no_alloc: true,
        doc: None,
    });
    m.validate().unwrap();

    // Verify 32-bit vs 64-bit fat-pointer layout parity.
    let str_w = m.layout_of(&AbiType::Str, TargetAbi::WASM32).unwrap();
    let str_n = m.layout_of(&AbiType::Str, TargetAbi::NATIVE64).unwrap();
    assert_eq!((str_w.size, str_w.align), (8, 4));
    assert_eq!((str_n.size, str_n.align), (16, 8));

    let tmp = TempDir::new("dsp_e2e");
    let host_mjs = repo_root().join("runtime/slime-rt-web/slime_host.mjs");
    let opts = TsEmitOptions {
        host_import_path: file_url(&host_mjs),
        camel_case_functions: true,
        target: TargetAbi::WASM32,
    };
    let dts = emit_ts_declarations(&m, &opts).unwrap();
    assert!(dts.contains("gainAndSum(samples: Float32Array | number[], gain: number, label: string): number;"));
    let mjs = emit_mjs_wrapper(&m, &opts).unwrap();
    let wrapper_path = tmp.path().join("dsp_utils.mjs");
    fs::write(&wrapper_path, &mjs).unwrap();

    let c_src = r#"
#include <stdint.h>
__attribute__((import_module("slime"), import_name("trap")))
extern void slime_host_trap(int32_t code);

float gain_and_sum(float *samples, uint32_t len, float gain, const uint8_t *label, uint32_t label_len) {
    float acc = 0.0f;
    for (uint32_t i = 0; i < len; ++i) {
        samples[i] *= gain;
        acc += samples[i];
    }
    if (label_len > 0 && label[0] == '!') acc = -acc;
    return acc;
}

int32_t checked_div(int32_t a, int32_t b) {
    if (b == 0) { slime_host_trap(2); return 0; }
    return a / b;
}
"#;
    let c_path = tmp.path().join("dsp.c");
    let wasm_path = tmp.path().join("dsp.wasm");
    fs::write(&c_path, c_src).unwrap();
    let status = Command::new("clang")
        .args([
            "--target=wasm32-unknown-unknown",
            "-O3",
            "-nostdlib",
            "-Wl,--no-entry",
            "-Wl,--export-all",
            "-Wl,--export=__heap_base",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .status()
        .unwrap();
    assert!(status.success());

    let node_test = format!(
        r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import {{ loadDspUtils, SLIME_TRAP, SlimeTrapError }} from {};
const mod = await loadDspUtils(fs.readFileSync({}));

const buf = new Float32Array([1, 2, 3, 4]);
assert.equal(mod.gainAndSum(buf, 2.0, "ok"), 20);
assert.deepEqual(Array.from(buf), [2, 4, 6, 8]);

const plain = [1, 2, 3];
assert.equal(mod.gainAndSum(plain, 2.0, "!"), -12);
assert.deepEqual(plain, [2, 4, 6]);

assert.equal(mod.gainAndSum(new Float32Array([]), 5.0, ""), 0);

assert.equal(mod.checkedDiv(42, 6), 7);
assert.throws(
  () => mod.checkedDiv(10, 0),
  (err) => err instanceof SlimeTrapError && err.code === SLIME_TRAP.DIV_ZERO
);

// Regression test (#38): Str must use slabAlloc/slabFree (never mix bump alloc with slabFree).
const beforeBump = mod.memory.bumpCursor;
const beforeHighWater = mod.memory.highWater;
const sentinel = mod.memory.alloc(8, 1);
const sentinelBytes = new Uint8Array([0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0xBA, 0xBE]);
mod.memory.writeBytes(sentinel, sentinelBytes);
const afterSentinelBump = mod.memory.bumpCursor;
assert.equal(mod.gainAndSum(new Float32Array([1]), 3.0, "a"), 3);
assert.equal(mod.gainAndSum(new Float32Array([2]), 4.0, "b"), 8);
const scratch = mod.memory.slabAlloc(8, 8);
mod.memory.writeBytes(scratch, new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]));
assert.deepEqual(Array.from(mod.memory.readBytes(sentinel, 8)), Array.from(sentinelBytes));
assert.ok(beforeHighWater >= beforeBump);
// Ensure scratch allocation is strictly distinct from the bump-allocated sentinel.
assert.ok(scratch + 8 <= sentinel || scratch >= sentinel + 8);
assert.equal(afterSentinelBump, sentinel + 8);
"#,
        serde_quote(&file_url(&wrapper_path)),
        serde_quote(&wasm_path.to_string_lossy())
    );
    let test_mjs = tmp.path().join("run_dsp.mjs");
    fs::write(&test_mjs, &node_test).unwrap();
    let out = Command::new("node").arg(&test_mjs).output().unwrap();
    assert!(
        out.status.success(),
        "node dsp E2E failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Verify two generated standalone headers sharing Str, MutSlice_F32, Option_I32, Result_Void_I32 compile together.
    let mut m_a = ExportModule::new("lib_alpha");
    m_a.add_function(AbiFunc {
        name: "alpha_fn".to_string(),
        export_symbol: "alpha_fn".to_string(),
        params: vec![
            AbiParam { name: "s".to_string(), ty: AbiType::Str },
            AbiParam {
                name: "xs".to_string(),
                ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true },
            },
            AbiParam { name: "opt".to_string(), ty: AbiType::Option(Box::new(AbiType::I32)) },
        ],
        ret: AbiType::Result { ok: Box::new(AbiType::Void), err: Box::new(AbiType::I32) },
        no_alloc: true,
        doc: None,
    });
    let mut m_b = ExportModule::new("lib_beta");
    m_b.add_function(AbiFunc {
        name: "beta_fn".to_string(),
        export_symbol: "beta_fn".to_string(),
        params: vec![
            AbiParam { name: "s".to_string(), ty: AbiType::Str },
            AbiParam {
                name: "xs".to_string(),
                ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true },
            },
            AbiParam { name: "opt".to_string(), ty: AbiType::Option(Box::new(AbiType::I32)) },
        ],
        ret: AbiType::Result { ok: Box::new(AbiType::Void), err: Box::new(AbiType::I32) },
        no_alloc: true,
        doc: None,
    });
    fs::write(tmp.path().join("lib_alpha.h"), emit_c_header(&m_a, &CEmitOptions::default()).unwrap()).unwrap();
    fs::write(tmp.path().join("lib_beta.h"), emit_c_header(&m_b, &CEmitOptions::default()).unwrap()).unwrap();
    let multi_c = tmp.path().join("multi.c");
    fs::write(&multi_c, "#include \"lib_alpha.h\"\n#include \"lib_beta.h\"\nint main(void) { return SLIME_TRAP_OK; }\n").unwrap();
    assert!(Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-fsyntax-only"])
        .arg(format!("-I{}", tmp.path().display()))
        .arg(&multi_c)
        .status()
        .unwrap()
        .success());
    let multi_cpp = tmp.path().join("multi.cpp");
    fs::write(&multi_cpp, "#include \"lib_alpha.h\"\n#include \"lib_beta.h\"\nint main() { return SLIME_TRAP_OK; }\n").unwrap();
    assert!(Command::new("clang++")
        .args(["-std=c++17", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
        .arg(format!("-I{}", tmp.path().display()))
        .arg(&multi_cpp)
        .status()
        .unwrap()
        .success());
}

#[test]
fn size_parsers_reject_malformed_inputs_without_panicking() {
    assert!(parse_wasm_size(b"").is_err());
    assert!(parse_wasm_size(b"\0asm\x02\x00\x00\x00").is_err());
    assert!(parse_wasm_size(b"\0asm\x01\x00\x00\x00\x0a\x7f").is_err());
    assert!(parse_wasm_size(b"\0asm\x01\x00\x00\x00\x02\x01\x01").is_err());

    assert!(parse_elf_size(b"").is_err());
    let mut bad_elf = vec![0u8; 64];
    bad_elf[0..4].copy_from_slice(b"\x7fELF");
    bad_elf[4] = 9; // invalid class
    bad_elf[5] = 1;
    assert!(parse_elf_size(&bad_elf).is_err());

    // Special chars escaped properly in JSON output.
    let report = SizeReport {
        artifact: "a\"b\\c\n.wasm".to_string(),
        kind: SizeKind::Wasm,
        raw_bytes: 100,
        gzip_bytes: Some(80),
        code_bytes: 50,
        sections: vec![],
        functions: vec![],
    };
    let json = format_size_json(&report, &BudgetDecl::default());
    assert!(json.contains("\"artifact\":\"a\\\"b\\\\c\\n.wasm\""));
    let check = Command::new("python3")
        .args(["-c", "import json, sys; json.loads(sys.stdin.read())"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = check;
    use std::io::Write;
    child.stdin.as_mut().unwrap().write_all(json.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}

fn serde_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[test]
fn nested_slice_abi_native64_vs_wasm32_c11_cpp17() {
    use slime_interop::StructId;

    let mut m = ExportModule::new("slice_nested");
    let item = m.add_struct(AbiStruct {
        name: "Item".to_string(),
        fields: vec![
            AbiField { name: "id".to_string(), ty: AbiType::U32, doc: None },
            AbiField { name: "val".to_string(), ty: AbiType::F32, doc: None },
        ],
        doc: None,
    });
    let batch = m.add_struct(AbiStruct {
        name: "Batch".to_string(),
        fields: vec![
            AbiField { name: "tag".to_string(), ty: AbiType::U8, doc: None },
            AbiField {
                name: "items".to_string(),
                ty: AbiType::Slice { elem: Box::new(AbiType::Struct(item)), mutable: false },
                doc: None,
            },
            AbiField {
                name: "weights".to_string(),
                ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true },
                doc: None,
            },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "process_batch".to_string(),
        export_symbol: "process_batch".to_string(),
        params: vec![AbiParam { name: "b".to_string(), ty: AbiType::Struct(batch) }],
        ret: AbiType::F32,
        no_alloc: true,
        doc: None,
    });
    m.validate().unwrap();

    // Native64: tag (0, 1B), pad (7B), items (8, 16B), weights (24, 16B) => 40 B, align 8.
    let bn = m.layout_of(&AbiType::Struct(StructId(batch.0)), TargetAbi::NATIVE64).unwrap();
    assert_eq!((bn.size, bn.align), (40, 8));
    assert_eq!(bn.field_offset("items"), Some(8));
    assert_eq!(bn.field_offset("weights"), Some(24));

    // WASM32: tag (0, 1B), pad (3B), items (4, 8B), weights (12, 8B) => 20 B, align 4.
    let bw = m.layout_of(&AbiType::Struct(StructId(batch.0)), TargetAbi::WASM32).unwrap();
    assert_eq!((bw.size, bw.align), (20, 4));
    assert_eq!(bw.field_offset("items"), Some(4));
    assert_eq!(bw.field_offset("weights"), Some(12));

    let tmp = TempDir::new("nested_slice");
    let h64 = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    }).unwrap();
    let h32 = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::WASM32,
        include_runtime_header: false,
        emit_static_asserts: true,
    }).unwrap();

    let p64 = tmp.path().join("slice64.h");
    let p32 = tmp.path().join("slice32.h");
    fs::write(&p64, &h64).unwrap();
    fs::write(&p32, &h32).unwrap();

    let c64 = tmp.path().join("check64.c");
    fs::write(&c64, "#include \"slice64.h\"\nfloat process_batch(Batch b) { float s = 0.0f; for (size_t i = 0; i < b.items.len && i < b.weights.len; ++i) s += b.items.ptr[i].val * b.weights.ptr[i]; return s; }\nint main(void) { Item it[2] = {{1, 3.0f}, {2, 4.0f}}; float w[2] = {2.0f, 5.0f}; Batch b = {7, {it, 2}, {w, 2}}; return process_batch(b) == 26.0f ? 0 : 1; }\n").unwrap();
    let exe64 = tmp.path().join(if cfg!(windows) { "check64.exe" } else { "check64" });
    assert!(Command::new("clang").args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic"]).arg(format!("-I{}", tmp.path().display())).arg(&c64).arg("-o").arg(&exe64).status().unwrap().success());
    assert!(Command::new(&exe64).status().unwrap().success());

    let cpp64 = tmp.path().join("check64.cpp");
    fs::write(&cpp64, "#include \"slice64.h\"\nint main() { return (int)sizeof(Batch); }\n").unwrap();
    assert!(Command::new("clang++").args(["-std=c++17", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"]).arg(format!("-I{}", tmp.path().display())).arg(&cpp64).status().unwrap().success());

    let c32 = tmp.path().join("check32.c");
    fs::write(&c32, "#include \"slice32.h\"\nint size_of_batch(void) { return (int)sizeof(Batch); }\n").unwrap();
    let o32 = tmp.path().join("check32.o");
    assert!(Command::new("clang").args(["--target=wasm32-unknown-unknown", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-c"]).arg(format!("-I{}", tmp.path().display())).arg(&c32).arg("-o").arg(&o32).status().unwrap().success());
}

#[test]
fn decimal_byte_budget_ledger_and_size_diff() {
    use std::collections::BTreeMap;
    use slime_interop::{
        build_byte_ledger, diff_size_reports, evaluate_byte_budgets, format_ledger_json,
        format_size_diff_human, format_size_diff_json, ByteBudget, SectionEntry, SymbolSize,
        DECIMAL_MB_BYTES,
    };

    // Strict decimal 1,000,000 B fails 1,000,001 B (unlike 1,024 KiB = 1,048,576 B!).
    let r_old = SizeReport {
        artifact: "app.wasm".to_string(),
        kind: SizeKind::Wasm,
        raw_bytes: 1_000_000,
        gzip_bytes: Some(400_000),
        code_bytes: 800_000,
        sections: vec![
            SectionEntry { name: "code".to_string(), bytes: 800_000 },
            SectionEntry { name: "data".to_string(), bytes: 199_900 },
        ],
        functions: vec![
            SymbolSize { section: "code".into(), name: "step".to_string(), bytes: 500_000 },
            SymbolSize { section: "code".into(), name: "draw".to_string(), bytes: 300_000 },
        ],
    };
    let r_new = SizeReport {
        raw_bytes: 1_000_001,
        gzip_bytes: Some(400_100),
        code_bytes: 800_001,
        sections: vec![
            SectionEntry { name: "code".to_string(), bytes: 800_001 },
            SectionEntry { name: "data".to_string(), bytes: 199_900 },
        ],
        functions: vec![
            SymbolSize { section: "code".into(), name: "step".to_string(), bytes: 500_001 },
            SymbolSize { section: "code".into(), name: "draw".to_string(), bytes: 300_000 },
        ],
        ..r_old.clone()
    };
    let dec_budget = ByteBudget {
        max_binary_bytes: Some(DECIMAL_MB_BYTES),
        max_gzip_bytes: Some(500_000),
        max_code_bytes: None,
    };
    assert!(evaluate_byte_budgets(&r_old, &dec_budget).passed);
    assert!(!evaluate_byte_budgets(&r_new, &dec_budget).passed);
    // Contrast with KiB: 1,024 KiB allows 1,000,001 B!
    let kib_budget = BudgetDecl { max_binary_kb: Some(1024.0), max_gzip_kb: None, max_code_kb: None };
    assert!(evaluate_budgets(&r_new, &kib_budget).passed);

    // Byte ledger reconciles assigned + unassigned_bytes == raw_bytes.
    let mut attr = BTreeMap::new();
    attr.insert("step".to_string(), "game_core".to_string());
    let ledger = build_byte_ledger(&r_old, &attr);
    assert_eq!(ledger.unassigned_bytes, 100);
    let ledger_json = format_ledger_json(&ledger);
    assert!(ledger_json.contains("\"unassigned_bytes\":100"));
    assert!(ledger_json.contains("\"attribution\":\"game_core\""));

    // Diff detects exact +1 B growth in `code` and `step`.
    let diff = diff_size_reports(&r_old, &r_new);
    assert_eq!(diff.raw_delta_bytes, 1);
    assert_eq!(diff.gzip_delta_bytes, Some(100));
    assert_eq!(diff.function_deltas[0].name, "step");
    assert_eq!(diff.function_deltas[0].delta_bytes, 1);
    let human = format_size_diff_human(&diff);
    assert!(human.contains("+1 B"));
    let diff_json = format_size_diff_json(&diff);
    assert!(diff_json.contains("\"raw_delta_bytes\":1"));

    // Validate both JSON payloads parse via python3 json.loads.
    for payload in [ledger_json, diff_json] {
        use std::io::Write;
        let mut child = Command::new("python3")
            .args(["-c", "import json, sys; json.loads(sys.stdin.read())"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(payload.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn swift_metal_vertex_buffer_slots_avoid_reserved_buffer_bindings() {
    use slime_interop::{
        emit_swift_wrapper, SwiftEmitOptions, SwiftMetalBinding, SwiftShaderEntry,
        SwiftShaderInfo, SwiftVertexColumn,
    };

    let m = ExportModule::new("shader_slots");
    let swift = emit_swift_wrapper(
        &m,
        &SwiftEmitOptions {
            c_module_name: "ShaderSlotsC".to_owned(),
            camel_case_functions: false,
            shaders: Some(SwiftShaderInfo {
                module_name: "shader_slots".to_owned(),
                msl_source: String::new(),
                entries: vec![
                    SwiftShaderEntry {
                        source_name: "vs_main".to_owned(),
                        msl_name: "vs_main".to_owned(),
                        stage: "vertex".to_owned(),
                    },
                    SwiftShaderEntry {
                        source_name: "fs_main".to_owned(),
                        msl_name: "fs_main".to_owned(),
                        stage: "fragment".to_owned(),
                    },
                ],
                vertex_columns: vec![
                    SwiftVertexColumn {
                        table_name: "Quad".to_owned(),
                        column_name: "pos".to_owned(),
                        location: Some(0),
                        format: Some("float32x2".to_owned()),
                        stride_bytes: 8,
                        active: true,
                    },
                    SwiftVertexColumn {
                        table_name: "Quad".to_owned(),
                        column_name: "pad".to_owned(),
                        location: None,
                        format: Some("float32".to_owned()),
                        stride_bytes: 4,
                        active: false,
                    },
                    SwiftVertexColumn {
                        table_name: "Quad".to_owned(),
                        column_name: "color".to_owned(),
                        location: Some(1),
                        format: Some("float32x4".to_owned()),
                        stride_bytes: 16,
                        active: true,
                    },
                ],
                metal_bindings: vec![
                    SwiftMetalBinding {
                        entry: "vs_main".to_owned(),
                        group: 0,
                        binding: 0,
                        namespace: "buffer".to_owned(),
                        slot: 0,
                    },
                    SwiftMetalBinding {
                        entry: "vs_main".to_owned(),
                        group: 0,
                        binding: 1,
                        namespace: "buffer".to_owned(),
                        slot: 2,
                    },
                    SwiftMetalBinding {
                        entry: "fs_main".to_owned(),
                        group: 0,
                        binding: 2,
                        namespace: "buffer".to_owned(),
                        slot: 1,
                    },
                ],
            }),
        },
        |_, _| slime_interop::Passing::Value,
        |_| None,
    )
    .expect("emit swift shader wrapper");

    assert!(swift.contains("$0.entry == vertexEntry && $0.namespace == \"buffer\""));
    assert!(swift.contains("reservedBuffers.contains(nextBuffer) || nextBuffer == 30"));
    assert!(swift.contains("vd.attributes[0].bufferIndex = _slot_0"));
    assert!(swift.contains("vd.layouts[_slot_0].stride = 8"));
    assert!(swift.contains("vd.attributes[1].bufferIndex = _slot_1"));
    assert!(swift.contains("vd.layouts[_slot_1].stride = 16"));

    #[cfg(target_os = "macos")]
    {
        let tmp = TempDir::new("swift_metal_slots");
        let h_path = tmp.path().join("shader_slots.h");
        let map_path = tmp.path().join("module.modulemap");
        let sw_path = tmp.path().join("ShaderSlots.swift");
        let main_path = tmp.path().join("main.swift");
        let bin_path = tmp.path().join("check_slots");

        fs::write(&h_path, emit_c_header(&m, &CEmitOptions::default()).unwrap()).unwrap();
        fs::write(&map_path, slime_interop::emit_module_map("ShaderSlotsC", "shader_slots.h")).unwrap();
        fs::write(&sw_path, &swift).unwrap();
        fs::write(
            &main_path,
            r#"import Metal
let dev = MTLCreateSystemDefaultDevice()!
let lib = try dev.makeLibrary(source: """
#include <metal_stdlib>
using namespace metal;
struct In { float2 pos [[attribute(0)]]; float4 color [[attribute(1)]]; };
vertex float4 vs_main(In in [[stage_in]], constant float4& u0 [[buffer(0)]], constant float4& u2 [[buffer(2)]]) {
    return float4(in.pos, 0.0, 1.0) + u0 + u2;
}
fragment float4 fs_main(float4 p [[stage_in]], constant float4& u1 [[buffer(1)]]) { return u1; }
""", options: nil)
let desc = ShaderSlotsShaders.makeRenderPipelineDescriptor(library: lib)
let vd = desc.vertexDescriptor!
precondition(vd.attributes[0].bufferIndex == 1, "expected loc 0 at buffer 1, got \(vd.attributes[0].bufferIndex)")
precondition(vd.attributes[1].bufferIndex == 3, "expected loc 1 at buffer 3, got \(vd.attributes[1].bufferIndex)")
precondition(vd.layouts[1].stride == 8)
precondition(vd.layouts[3].stride == 16)
let _ = try dev.makeRenderPipelineState(descriptor: desc)
print("SLOTS_OK")
"#,
        )
        .unwrap();

        let status = Command::new("swiftc")
            .args(["-O", "-I"])
            .arg(tmp.path())
            .arg(&sw_path)
            .arg(&main_path)
            .args(["-o"])
            .arg(&bin_path)
            .status()
            .expect("invoke swiftc");
        assert!(status.success(), "swiftc failed for metal slot test");
        let out = Command::new(&bin_path).output().expect("run slot check");
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("SLOTS_OK"));
    }
}

#[test]
fn swift_inline_c_backed_structs_with_fixed_arrays_are_zero_alloc() {
    use slime_interop::{emit_swift_wrapper, Passing, SwiftEmitOptions};

    let mut m = ExportModule::new("rt_state");
    let voice = m.add_struct(AbiStruct {
        name: "Voice".to_owned(),
        fields: vec![
            AbiField { name: "phase".to_owned(), ty: AbiType::F32, doc: None },
            AbiField { name: "gate".to_owned(), ty: AbiType::U32, doc: None },
        ],
        doc: None,
    });
    let state = m.add_struct(AbiStruct {
        name: "DspState".to_owned(),
        fields: vec![
            AbiField { name: "voices".to_owned(), ty: AbiType::Array(Box::new(AbiType::Struct(voice)), 8), doc: None },
            AbiField { name: "scope".to_owned(), ty: AbiType::Array(Box::new(AbiType::F32), 64), doc: None },
            AbiField { name: "rms".to_owned(), ty: AbiType::F32, doc: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "dsp_tick".to_owned(),
        export_symbol: "dsp_tick".to_owned(),
        params: vec![
            AbiParam { name: "state".to_owned(), ty: AbiType::Struct(state) },
            AbiParam { name: "voices_out".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::Struct(voice)), mutable: true } },
        ],
        ret: AbiType::F32,
        no_alloc: true,
        doc: None,
    });
    m.validate().unwrap();

    let passing = |fname: &str, idx: usize| {
        if fname == "dsp_tick" && idx == 0 { Passing::MutRef } else { Passing::Value }
    };
    let swift = emit_swift_wrapper(
        &m,
        &SwiftEmitOptions {
            c_module_name: "RtStateC".to_owned(),
            camel_case_functions: false,
            shaders: None,
        },
        passing,
        |_| None,
    )
    .expect("emit swift rt wrapper");

    assert!(swift.contains("internal var raw: RtStateC.DspState"));
    assert!(swift.contains("RtStateC.dsp_tick(&state.raw,"));
    assert!(swift.contains("withMemoryRebound(to: RtStateC.Voice.self)"));
    assert!(!swift.contains("var _arg_0 = state.cValue"));
    assert!(!swift.contains("voices_out.map"));

    #[cfg(target_os = "macos")]
    {
        use slime_interop::{emit_module_map, emit_slime_c_header};

        let tmp = TempDir::new("swift_zero_alloc");
        let h_path = tmp.path().join("rt_state.h");
        let c_path = tmp.path().join("rt_state.c");
        let o_path = tmp.path().join("rt_state.o");
        let map_path = tmp.path().join("module.modulemap");
        let sw_path = tmp.path().join("RtState.swift");
        let main_path = tmp.path().join("main.swift");
        let bin_path = tmp.path().join("check_rt");

        let header = emit_slime_c_header(&m, &CEmitOptions::default(), passing, |_| None).unwrap();
        fs::write(&h_path, &header).unwrap();
        fs::write(&map_path, emit_module_map("RtStateC", "rt_state.h")).unwrap();
        fs::write(
            &c_path,
            r#"#include "rt_state.h"
float dsp_tick(DspState *s, SlimeMutSlice_Voice out) {
    s->voices[0].phase += 0.25f;
    s->voices[0].gate += 1;
    s->scope[0] = s->voices[0].phase;
    s->rms = s->scope[0] * 0.5f;
    if (out.ptr && out.len > 0) {
        out.ptr[0] = s->voices[0];
    }
    return s->rms;
}
"#,
        )
        .unwrap();
        fs::write(&sw_path, &swift).unwrap();
        fs::write(
            &main_path,
            r#"import Darwin
import Foundation
var state = DspState(
    voices: Array(repeating: Voice(phase: 0, gate: 0), count: 8),
    scope: Array(repeating: 0, count: 64),
    rms: 0
)
var out = Array(repeating: Voice(phase: 0, gate: 0), count: 2)
var empty: [Voice] = []
_ = dsp_tick(state: &state, voices_out: &empty)
_ = dsp_tick(state: &state, voices_out: &out)
precondition(out[0].gate == 2 && abs(out[0].phase - 0.5) < 1e-5)
precondition(state == state)
var other = state
other.rms = 99
precondition(state != other)

func blocksInUse() -> Int {
    var st = malloc_statistics_t()
    malloc_zone_statistics(nil, &st)
    return Int(st.blocks_in_use)
}
let before = blocksInUse()
for _ in 0..<1000 {
    _ = dsp_tick(state: &state, voices_out: &out)
}
let after = blocksInUse()
precondition(after == before, "expected zero alloc delta, got \(after - before)")
precondition(state.rms == 1002.0 * 0.25 * 0.5)
print("ZERO_ALLOC_OK")
"#,
        )
        .unwrap();

        assert!(Command::new("clang")
            .args(["-std=c11", "-O2", "-c"])
            .arg(&c_path)
            .args(["-o"])
            .arg(&o_path)
            .status()
            .expect("clang compile")
            .success());
        assert!(Command::new("swiftc")
            .args(["-O", "-I"])
            .arg(tmp.path())
            .arg(&sw_path)
            .arg(&main_path)
            .arg(&o_path)
            .args(["-o"])
            .arg(&bin_path)
            .status()
            .expect("swiftc compile")
            .success());
        let run = Command::new(&bin_path).output().expect("run zero alloc check");
        assert!(
            run.status.success() && String::from_utf8_lossy(&run.stdout).contains("ZERO_ALLOC_OK"),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}
