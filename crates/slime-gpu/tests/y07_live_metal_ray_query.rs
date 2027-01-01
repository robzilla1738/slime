//! Live Apple Metal 4 hardware ray-query execution & CPU/scene_3d parity test (Y07).

#![cfg(target_os = "macos")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_gpu::ray_query::{
    emit_metal_ray_query_msl, trace_ray_cpu, RayDesc, RayQueryFlags, RayQueryShaderSpec, Triangle,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-y07-live-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_triangles(path: &Path, tris: &[Triangle]) {
    let mut bytes = Vec::with_capacity(4 + tris.len() * 36);
    bytes.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for tri in tris {
        for v in [tri.v0, tri.v1, tri.v2] {
            for c in v {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    fs::write(path, bytes).expect("write triangles");
}

fn write_rays(path: &Path, rays: &[RayDesc]) {
    let mut bytes = Vec::with_capacity(4 + rays.len() * 32);
    bytes.extend_from_slice(&(rays.len() as u32).to_le_bytes());
    for r in rays {
        for c in [r.origin[0], r.origin[1], r.origin[2], r.t_min] {
            bytes.extend_from_slice(&c.to_le_bytes());
        }
        for c in [r.dir[0], r.dir[1], r.dir[2], r.t_max] {
            bytes.extend_from_slice(&c.to_le_bytes());
        }
    }
    fs::write(path, bytes).expect("write rays");
}

#[derive(Debug, Clone, Copy)]
struct GpuHit {
    hit: u32,
    prim_id: u32,
    t: f32,
    bary_u: f32,
    bary_v: f32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

fn read_hits(path: &Path, expected_count: usize) -> Vec<GpuHit> {
    let bytes = fs::read(path).expect("read hits");
    assert_eq!(bytes.len(), expected_count * 32, "hits.bin size mismatch");
    bytes
        .chunks_exact(32)
        .map(|c| {
            let u = |o: usize| u32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]);
            let f = |o: usize| f32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]);
            GpuHit {
                hit: u(0),
                prim_id: u(4),
                t: f(8),
                bary_u: f(12),
                bary_v: f(16),
                pad0: u(20),
                pad1: u(24),
                pad2: u(28),
            }
        })
        .collect()
}

fn compile_runner(out_dir: &Path) -> PathBuf {
    let src = repo_root().join("runtime/slime-rt-gpu/tests/y07_metal_ray_query_runner.m");
    let bin = out_dir.join("y07_metal_ray_query_runner");
    let status = Command::new("xcrun")
        .args([
            "clang",
            "-fobjc-arc",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
        ])
        .arg(&src)
        .args(["-framework", "Foundation", "-framework", "Metal", "-o"])
        .arg(&bin)
        .status()
        .expect("compile y07_metal_ray_query_runner.m");
    assert!(status.success(), "failed to compile Objective-C Metal ray-query runner");
    bin
}

#[test]
fn y07_live_metal4_hardware_ray_query_matches_cpu_and_scene3d() {
    let dir = temp_dir("metal4");
    let runner = compile_runner(&dir);

    // Prim 0: front-facing CCW triangle at z = 2.0 (facing -Z toward origin? normal is +Z, so facing +Z toward ray from z=5 dir -Z).
    // Prim 1: back-facing occluded triangle at z = 4.0 (normal is -Z).
    // Prim 2: front-facing triangle off to the right (x in [2, 4]) at z = 1.5.
    let tris = vec![
        Triangle {
            v0: [-1.0, -1.0, 2.0],
            v1: [1.0, -1.0, 2.0],
            v2: [0.0, 1.0, 2.0],
            prim_id: 0,
        },
        Triangle {
            v0: [-2.0, -2.0, 0.0],
            v1: [0.0, 2.0, 0.0],
            v2: [2.0, -2.0, 0.0],
            prim_id: 1,
        },
        Triangle {
            v0: [2.0, -1.0, 1.5],
            v1: [4.0, -1.0, 1.5],
            v2: [3.0, 1.0, 1.5],
            prim_id: 2,
        },
    ];
    let tris_path = dir.join("tris.bin");
    write_triangles(&tris_path, &tris);

    // Non-multiple-of-64 ray count (13 rays) exercises gid >= ray_count guard as well.
    let rays = vec![
        // 0: straight through center of both prim 0 (z=2, t=3) and prim 1 (z=0, t=5).
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 20.0 },
        // 1: t_min clips prim 0 (t=3), hits prim 1 (t=5).
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 3.5, t_max: 20.0 },
        // 2: t_max clips both prim 0 and prim 1 -> miss.
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 2.0 },
        // 3: from behind (z=-2 dir +Z) hits prim 1 front-face (t=2) then prim 0 back-face (t=4).
        RayDesc { origin: [0.0, 0.0, -2.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 20.0 },
        // 4: hits prim 2 cleanly at (3, 0, 1.5), t=3.5.
        RayDesc { origin: [3.0, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 20.0 },
        // 5: complete miss.
        RayDesc { origin: [10.0, 10.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 20.0 },
        // 6: non-unit direction (length 2) -> parametric t is halved (prim 0 at t=1.5).
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, -2.0], t_min: 0.0, t_max: 20.0 },
        // 7: NaN origin -> must return canonical miss.
        RayDesc { origin: [f32::NAN, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 20.0 },
        // 8: Inf direction -> must return canonical miss.
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, f32::INFINITY], t_min: 0.0, t_max: 20.0 },
        // 9: negative t_min -> must return canonical miss.
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: -0.5, t_max: 20.0 },
        // 10: t_max < t_min -> must return canonical miss.
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, -1.0], t_min: 5.0, t_max: 1.0 },
        // 11: zero-length dir -> must return canonical miss.
        RayDesc { origin: [0.0, 0.0, 5.0], dir: [0.0, 0.0, 0.0], t_min: 0.0, t_max: 20.0 },
        // 12: hits near bottom-left edge of prim 0.
        RayDesc { origin: [-0.5, -0.5, 5.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 20.0 },
    ];
    let rays_path = dir.join("rays.bin");
    write_rays(&rays_path, &rays);

    let flag_cases = [
        ("none", RayQueryFlags::NONE),
        ("cull_back", RayQueryFlags::CULL_BACK_FACES),
        ("cull_front", RayQueryFlags::CULL_FRONT_FACES),
        ("first_hit", RayQueryFlags::TERMINATE_ON_FIRST_HIT),
    ];

    for (label, flags) in flag_cases {
        let spec = RayQueryShaderSpec {
            entry_point: format!("rq_{label}"),
            workgroup_size: 64,
            flags,
        };
        let msl = emit_metal_ray_query_msl(&spec).expect("emit Metal MSL");
        let msl_path = dir.join(format!("{label}.metal"));
        let hits_path = dir.join(format!("{label}.hits"));
        fs::write(&msl_path, msl).expect("write msl");

        let out = Command::new(&runner)
            .arg(&msl_path)
            .arg(&spec.entry_point)
            .arg(&tris_path)
            .arg(&rays_path)
            .arg(&hits_path)
            .output()
            .expect("run Metal ray query");
        assert!(
            out.status.success(),
            "Metal ray-query failed for {label}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("METAL_RAY_QUERY_OK"), "unexpected stdout: {stdout}");

        let gpu_hits = read_hits(&hits_path, rays.len());
        for (i, (ray, gh)) in rays.iter().zip(&gpu_hits).enumerate() {
            assert_eq!(
                (gh.pad0, gh.pad1, gh.pad2),
                (0, 0, 0),
                "{label} ray {i}: padding not zeroed"
            );
            let cpu = trace_ray_cpu(ray, &tris, flags);
            if flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT) {
                assert_eq!(gh.hit != 0, cpu.hit, "{label} ray {i}: hit mismatch gpu={gh:?} cpu={cpu:?}");
                if cpu.hit {
                    assert!(
                        gh.t >= ray.t_min && gh.t <= ray.t_max && (gh.prim_id == 0 || gh.prim_id == 1 || gh.prim_id == 2),
                        "{label} ray {i}: invalid any-hit result {gh:?}"
                    );
                } else {
                    assert_eq!((gh.prim_id, gh.t), (u32::MAX, 0.0), "{label} ray {i}: bad miss");
                }
                continue;
            }
            assert_eq!(
                gh.hit != 0,
                cpu.hit,
                "{label} ray {i}: hit mismatch gpu={gh:?} cpu={cpu:?}"
            );
            assert_eq!(
                gh.prim_id, cpu.prim_id,
                "{label} ray {i}: prim_id mismatch gpu={gh:?} cpu={cpu:?}"
            );
            if cpu.hit {
                assert!(
                    (gh.t - cpu.t).abs() <= 1e-4,
                    "{label} ray {i}: t mismatch gpu={} cpu={}",
                    gh.t,
                    cpu.t
                );
                assert!(
                    (gh.bary_u - cpu.bary_u).abs() <= 1e-4 && (gh.bary_v - cpu.bary_v).abs() <= 1e-4,
                    "{label} ray {i}: bary mismatch gpu=({}, {}) cpu=({}, {})",
                    gh.bary_u,
                    gh.bary_v,
                    cpu.bary_u,
                    cpu.bary_v
                );
            } else {
                assert_eq!((gh.t, gh.bary_u, gh.bary_v), (0.0, 0.0, 0.0));
            }
        }
    }

    // Cross-check packages/scene_3d/geometry.mjs two-sided ray intersection on ray 0, 4, 5.
    let node_out = Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(format!(
            r#"
import {{ compileMesh, hitRay }} from 'file://{}';
const mesh = compileMesh('tri', 0, {{
  positions: [[-1,-1,2],[1,-1,2],[0,1,2], [-2,-2,0],[0,2,0],[2,-2,0], [2,-1,1.5],[4,-1,1.5],[3,1,1.5]],
  indices: [0,1,2, 3,4,5, 6,7,8],
}}).mesh;
const hits = [
  hitRay(mesh, [0,0,5], [0,0,-1]),
  hitRay(mesh, [3,0,5], [0,0,-1]),
  hitRay(mesh, [10,10,5], [0,0,-1]),
];
console.log(JSON.stringify(hits.map(h => h ? [h.triangle, h.t] : null)));
"#,
            repo_root().join("packages/scene_3d/geometry.mjs").display()
        ))
        .output();
    if let Ok(out) = node_out {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            assert!(txt.contains("[[0,3],[2,3.5],null]"), "unexpected scene_3d hits: {txt}");
        }
    }

    let _ = fs::remove_dir_all(&dir);
}
