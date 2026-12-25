//! Exit-gate tests for T21 Phase A:
//! - `< 100 ms` state-preserving hot reload across 50 edits on multi-MB studio/game states
//! - 2D/SDF/text/3D render kit builders + std140/std430 alignment
//! - `std.assets` embed table, traversal-safe streaming, WAV/TGA/BMP/PNG/OBJ decoders
//! - Lock-free SPSC `AudioRing`, session replay codec, iOS/Android cartridge templates

use std::sync::Arc;
use std::thread;

use slime_app::{
    decode_bmp, decode_obj, decode_png, decode_session_events, decode_tga, decode_wav,
    encode_session_events, generate_android_template, generate_ios_template, Aabb, AppError,
    AppShell, AppShellEvent, AppSnapshot, AudioConfig, AudioRing, Camera3D, CursorStyle,
    DirectionalLight, EmbeddedAsset, EmbeddedAssetTable, FieldSpec, FieldType, FontAtlas,
    HotReloadCoordinator, InputEvent, KeyCode, Mat4, MeshDrawItem, MobileCartridgeConfig,
    Modifiers, MouseButton, PointLight, ReloadOutcome, Render2DBatch, Scene3DBuilder, SessionLog,
    StateSchema, StateValue, StreamingAssetLoader, TextAlign, ToneMapMode, TouchPhase, Vec3,
    WindowConfig,
};

fn pct_u64(sorted: &[u64], p: f64) -> u64 {
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    (s2 << 16) | s1
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn make_stored_png_rgba(w: u32, h: u32, pixels: &[u8], filter: u8) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);

    let stride = (w as usize) * 4;
    let mut raw = Vec::with_capacity((h as usize) * (1 + stride));
    for y in 0..h as usize {
        raw.push(filter);
        let row = &pixels[y * stride..(y + 1) * stride];
        for x in 0..stride {
            let enc = match filter {
                0 => row[x],
                1 => {
                    let a = if x >= 4 { row[x - 4] } else { 0 };
                    row[x].wrapping_sub(a)
                }
                2 => {
                    let b = if y > 0 { pixels[(y - 1) * stride + x] } else { 0 };
                    row[x].wrapping_sub(b)
                }
                _ => row[x],
            };
            raw.push(enc);
        }
    }
    let mut z = vec![0x78, 0x01, 0x01];
    let len = raw.len() as u16;
    z.extend_from_slice(&len.to_le_bytes());
    z.extend_from_slice(&(!len).to_le_bytes());
    z.extend_from_slice(&raw);
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    png_chunk(&mut out, b"IDAT", &z);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn make_fixed_huffman_zlib(raw: &[u8]) -> Vec<u8> {
    // Emit BFINAL=1, BTYPE=01 (fixed Huffman), then each literal byte + EOB(256) LSB-first.
    let mut bits = 0u64;
    let mut nbits = 0u32;
    let mut out = vec![0x78, 0x9c];
    let mut push = |val: u32, count: u32, dst: &mut Vec<u8>| {
        bits |= u64::from(val) << nbits;
        nbits += count;
        while nbits >= 8 {
            dst.push((bits & 0xff) as u8);
            bits >>= 8;
            nbits -= 8;
        }
    };
    let rev = |mut code: u32, len: u32| -> u32 {
        let mut r = 0u32;
        for _ in 0..len {
            r = (r << 1) | (code & 1);
            code >>= 1;
        }
        r
    };
    push(1, 1, &mut out); // BFINAL
    push(1, 2, &mut out); // BTYPE = fixed Huffman
    for &b in raw {
        if b <= 143 {
            push(rev(0x30 + u32::from(b), 8), 8, &mut out);
        } else {
            push(rev(0x190 + u32::from(b - 144), 9), 9, &mut out);
        }
    }
    push(rev(0, 7), 7, &mut out); // EOB 256
    if nbits > 0 {
        out.push((bits & 0xff) as u8);
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

#[test]
fn hot_reload_50_edits_under_100ms_p95_and_atomic_rollback() {
    // Realistic multi-MB states: slime_studio (8 MiB audio/timeline) + apex_vela (12 MiB scene).
    let studio_buf = Arc::new(vec![0x5au8; 8 * 1024 * 1024]);
    let scene_buf = Arc::new(vec![0x33u8; 12 * 1024 * 1024]);
    let audio_f32 = Arc::new(vec![0.25f32; 65_536]);

    let initial_schema = StateSchema::new(
        1,
        vec![
            FieldSpec {
                name: "studio_audio_blob".to_owned(),
                ty: FieldType::Bytes,
                default: StateValue::Bytes(Arc::new(Vec::new())),
            },
            FieldSpec {
                name: "vela_scene_blob".to_owned(),
                ty: FieldType::Bytes,
                default: StateValue::Bytes(Arc::new(Vec::new())),
            },
            FieldSpec {
                name: "dsp_ring_snapshot".to_owned(),
                ty: FieldType::VecF32,
                default: StateValue::VecF32(Arc::new(Vec::new())),
            },
            FieldSpec {
                name: "timeline_bpm".to_owned(),
                ty: FieldType::F64,
                default: StateValue::F64(120.0),
            },
            FieldSpec {
                name: "ui_panel_open".to_owned(),
                ty: FieldType::Bool,
                default: StateValue::Bool(true),
            },
        ],
    )
    .expect("schema");

    let initial_state = AppSnapshot {
        generation: 1,
        values: vec![
            StateValue::Bytes(Arc::clone(&studio_buf)),
            StateValue::Bytes(Arc::clone(&scene_buf)),
            StateValue::VecF32(Arc::clone(&audio_f32)),
            StateValue::F64(128.5),
            StateValue::Bool(true),
        ],
    };

    let mut coord = HotReloadCoordinator::new(initial_schema, initial_state, 0x1111, 12);
    let mut session = SessionLog::default();
    let mut timings_us = Vec::with_capacity(50);

    for edit in 2..=51u64 {
        let mut fields = coord.schema.fields.clone();
        fields.reverse(); // Reorder fields every reload.
        fields.push(FieldSpec {
            name: format!("edit_flag_{edit}"),
            ty: FieldType::I64,
            default: StateValue::I64(edit as i64),
        });
        let next_schema = StateSchema::new(edit, fields).expect("next schema");
        let outcome = coord.apply_reload(
            next_schema,
            0x1000 + edit,
            &mut session,
            |_h| Ok(12 + (edit as u32 % 4)),
            |st, sc| {
                let bpm_idx = sc
                    .fields
                    .iter()
                    .position(|f| f.name == "timeline_bpm")
                    .expect("bpm field");
                assert_eq!(st.values[bpm_idx], StateValue::F64(128.5));
                Ok(())
            },
        );
        match outcome {
            ReloadOutcome::Committed { duration_us, state_bytes, .. } => {
                assert!(state_bytes >= 20 * 1024 * 1024);
                timings_us.push(duration_us);
            }
            ReloadOutcome::RolledBack { reason, .. } => panic!("unexpected rollback: {reason}"),
        }
    }

    timings_us.sort_unstable();
    let p50 = pct_u64(&timings_us, 0.50);
    let p95 = pct_u64(&timings_us, 0.95);
    let max = *timings_us.last().expect("non-empty");
    eprintln!(
        "T21_HOT_RELOAD 50 edits on >20 MiB state: p50={p50} us ({:.3} ms) p95={p95} us ({:.3} ms) max={max} us",
        p50 as f64 / 1000.0,
        p95 as f64 / 1000.0
    );
    assert!(p95 < 100_000, "hot-reload p95 exceeded 100 ms: {p95} us");

    // Atomic rollback checks: (1) compile error, (2) incompatible type, (3) post-migrate trap.
    let saved_schema = coord.schema.clone();
    let saved_shaders = coord.shaders.clone();

    let r1 = coord.apply_reload(
        StateSchema::new(99, coord.schema.fields.clone()).expect("s"),
        0xdead,
        &mut session,
        |_| Err(AppError::new("shader", "WGSL validation failed")),
        |_, _| Ok(()),
    );
    assert!(matches!(r1, ReloadOutcome::RolledBack { kept_gen: 51, attempted_gen: 99, .. }));
    assert_eq!(coord.shaders, saved_shaders);

    let mut bad_fields = coord.schema.fields.clone();
    let bpm_pos = bad_fields.iter().position(|f| f.name == "timeline_bpm").expect("bpm");
    bad_fields[bpm_pos] = FieldSpec {
        name: "timeline_bpm".to_owned(),
        ty: FieldType::Bool,
        default: StateValue::Bool(false),
    };
    let r2 = coord.apply_reload(
        StateSchema::new(100, bad_fields).expect("bad"),
        0xbeef,
        &mut session,
        |_| Ok(12),
        |_, _| Ok(()),
    );
    assert!(matches!(r2, ReloadOutcome::RolledBack { kept_gen: 51, attempted_gen: 100, .. }));
    assert_eq!(coord.schema, saved_schema);

    let r3 = coord.apply_reload(
        StateSchema::new(101, coord.schema.fields.clone()).expect("s"),
        0xcafe,
        &mut session,
        |_| Ok(12),
        |_, _| Err(AppError::new("trap", "invariant failed after reload")),
    );
    assert!(matches!(r3, ReloadOutcome::RolledBack { kept_gen: 51, attempted_gen: 101, .. }));
    assert_eq!(coord.schema.generation, 51);
    assert_eq!(coord.shaders, saved_shaders);
    assert_eq!(session.events.len(), 53);
    assert!(matches!(
        session.events.last(),
        Some(AppShellEvent::HotReload { from_gen: 51, to_gen: 101, ok: false, .. })
    ));
}

#[test]
fn render_2d_sdf_text_and_3d_pass_builder() {
    let mut batch = Render2DBatch::default();
    batch.push_sprite(10.0, 20.0, 32.0, 16.0, [0.0, 0.0, 1.0, 1.0], [1.0; 4]);
    batch.push_rounded_rect(50.0, 50.0, 100.0, 40.0, 8.0, [0.2, 0.5, 1.0, 1.0]);
    batch.push_circle(20.0, 20.0, 12.0, 2.0, [1.0, 0.0, 0.0, 1.0]);
    batch.push_capsule(0.0, 0.0, 40.0, 10.0, 4.0, [0.0, 1.0, 0.0, 1.0]);
    batch.push_line(0.0, 0.0, 100.0, 100.0, 1.5, [1.0, 1.0, 0.0, 1.0]);
    batch.push_shadow([50.0, 52.0, 100.0, 40.0], 8.0, 10.0, [0.0, 0.0, 0.0, 0.4]);
    assert_eq!(batch.vertex_bytes().len(), 4 * 32);
    assert_eq!(batch.index_bytes().len(), 6 * 4);
    assert_eq!(batch.instance_bytes().len(), 5 * 64);

    let atlas = FontAtlas::embedded();
    assert_eq!(atlas.pixels.len(), (atlas.width * atlas.height) as usize);
    assert!(atlas.pixels.iter().any(|&p| p > 150));
    assert!(atlas.pixels.iter().any(|&p| p < 80));
    let m1 = atlas.measure_text("Hello Slime", 16.0, 1.0);
    let m2 = atlas.measure_text("Hello Slime", 16.0, 2.0);
    assert!((m2.x - m1.x * 2.0).abs() < 1e-3);
    let q_left = atlas.layout_paragraph("alpha beta gamma delta", 12.0, 1.0, 80.0, TextAlign::Left);
    let q_right = atlas.layout_paragraph("alpha beta gamma delta", 12.0, 1.0, 80.0, TextAlign::Right);
    assert!(!q_left.is_empty());
    assert!(q_right[0].x >= q_left[0].x);
    assert!(q_left.iter().any(|q| q.y > 0.0)); // wrapped to >= 2 lines

    let cam = Camera3D {
        eye: Vec3::new(0.0, 2.0, 6.0),
        target: Vec3::new(0.0, 0.0, 0.0),
        up: Vec3::new(0.0, 1.0, 0.0),
        fov_y_rad: std::f32::consts::FRAC_PI_3,
        aspect: 16.0 / 9.0,
        near: 0.1,
        far: 100.0,
    };
    let scene = Scene3DBuilder {
        draws: vec![
            MeshDrawItem {
                mesh_id: 1,
                material_id: 20,
                model: Mat4::IDENTITY,
                bounds: Aabb { min: Vec3::new(-1.0, -1.0, -1.0), max: Vec3::new(1.0, 1.0, 1.0) },
                cast_shadow: true,
            },
            MeshDrawItem {
                mesh_id: 2,
                material_id: 5,
                model: Mat4::IDENTITY,
                bounds: Aabb { min: Vec3::new(-0.5, -0.5, -0.5), max: Vec3::new(0.5, 0.5, 0.5) },
                cast_shadow: true,
            },
            MeshDrawItem {
                mesh_id: 3,
                material_id: 1,
                model: Mat4::IDENTITY,
                bounds: Aabb { min: Vec3::new(500.0, 500.0, 500.0), max: Vec3::new(502.0, 502.0, 502.0) },
                cast_shadow: false,
            },
        ],
        sun: Some(DirectionalLight {
            direction: Vec3::new(-0.5, -1.0, -0.2),
            color: [1.0, 0.98, 0.95],
            intensity: 3.0,
        }),
        point_lights: vec![PointLight {
            position: Vec3::new(2.0, 3.0, 1.0),
            color: [0.3, 0.6, 1.0],
            intensity: 10.0,
            radius: 15.0,
        }],
    };
    let frame = scene.build_frame(&cam, 2048, ToneMapMode::Aces, 1.2);
    assert_eq!(frame.shadow_pass.casters, vec![1, 2]);
    assert_eq!(frame.main_pass.sorted_mesh_ids, vec![2, 1]); // sorted by material_id, mesh 3 culled
    assert_eq!(frame.main_pass.culled_count, 1);
    assert_eq!(frame.main_pass.point_light_count, 1);
    assert_eq!(frame.tone_map_pass.mode, ToneMapMode::Aces);

    // Vertical sun direction must not degenerate shadow light_view_proj.
    let mut vertical_scene = scene;
    vertical_scene.sun = Some(DirectionalLight {
        direction: Vec3::new(0.0, -1.0, 0.0),
        color: [1.0, 1.0, 1.0],
        intensity: 1.0,
    });
    let vf = vertical_scene.build_frame(&cam, 512, ToneMapMode::Reinhard, 1.0);
    let cols = vf.shadow_pass.light_view_proj.cols;
    assert!(cols.iter().flatten().all(|v| v.is_finite()));
    assert!(cols.iter().flatten().any(|&v| v.abs() > 1e-4));
}

#[test]
fn assets_embed_stream_wav_tga_bmp_png_obj() {
    // 1. Embedded table + traversal-safe streaming loader.
    let mut table = EmbeddedAssetTable::default();
    table.register(EmbeddedAsset::new("icon.png", "image/png", b"ICONBYTES"));
    assert_eq!(table.len(), 1);
    assert_eq!(table.lookup("icon.png").expect("lookup").bytes, b"ICONBYTES");
    let dir = std::env::temp_dir().join(format!("slime_t21_assets_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("ok.bin"), b"abcd").expect("write");
    std::fs::write(dir.join("too_big.bin"), vec![0u8; 2048]).expect("write big");
    let loader = StreamingAssetLoader::new(&dir, 1024);
    assert_eq!(loader.read_all("ok.bin").expect("read ok"), b"abcd");
    assert!(loader.read_all("too_big.bin").is_err());
    assert!(loader.read_all("../etc/passwd").is_err());
    assert!(loader.read_all("/etc/passwd").is_err());
    let _ = std::fs::remove_dir_all(&dir);

    // 2. WAV 16-bit PCM with preceding JUNK chunk.
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&0u32.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"JUNK");
    wav.extend_from_slice(&4u32.to_le_bytes());
    wav.extend_from_slice(&[0u8; 4]);
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&48_000u32.to_le_bytes());
    wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&8u32.to_le_bytes());
    for s in [0i16, 16384, -16384, 32767] {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    let decoded_wav = decode_wav(&wav).expect("wav");
    assert_eq!(decoded_wav.sample_rate, 48_000);
    assert_eq!(decoded_wav.channels, 2);
    assert!((decoded_wav.samples[1] - 0.5).abs() < 1e-4);

    // 3. TGA uncompressed + RLE 2x1 RGBA (top origin).
    let mut tga = vec![0u8; 18];
    tga[2] = 2;
    tga[12..14].copy_from_slice(&2u16.to_le_bytes());
    tga[14..16].copy_from_slice(&1u16.to_le_bytes());
    tga[16] = 32;
    tga[17] = 0x20;
    tga.extend_from_slice(&[10, 20, 30, 255, 40, 50, 60, 200]); // BGRA
    let im_tga = decode_tga(&tga).expect("tga");
    assert_eq!(im_tga.rgba, vec![30, 20, 10, 255, 60, 50, 40, 200]);

    let mut tga_rle = vec![0u8; 18];
    tga_rle[2] = 10;
    tga_rle[12..14].copy_from_slice(&2u16.to_le_bytes());
    tga_rle[14..16].copy_from_slice(&1u16.to_le_bytes());
    tga_rle[16] = 32;
    tga_rle[17] = 0x20;
    tga_rle.extend_from_slice(&[0x81, 10, 20, 30, 255]); // repeat 2x
    assert_eq!(decode_tga(&tga_rle).expect("rle").rgba, vec![30, 20, 10, 255, 30, 20, 10, 255]);

    // 4. BMP 24-bit bottom-up 2x1 (padded row to 8 bytes).
    let mut bmp = vec![0u8; 54];
    bmp[0..2].copy_from_slice(b"BM");
    bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&2i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&1i32.to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]); // red, green, 2 pad
    assert_eq!(decode_bmp(&bmp).expect("bmp").rgba, vec![255, 0, 0, 255, 0, 255, 0, 255]);

    // 5. PNG-RGBA (stored filter Sub + fixed Huffman DEFLATE + CRC32 tamper reject).
    let px = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
    let png = make_stored_png_rgba(2, 2, &px, 1);
    assert_eq!(decode_png(&png).expect("png sub").rgba, px);
    let mut bad_png = png.clone();
    bad_png[20] ^= 0xff;
    assert!(decode_png(&bad_png).is_err());

    let mut png_huff = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut png_huff, b"IHDR", &ihdr);
    let mut raw = Vec::new();
    raw.push(0);
    raw.extend_from_slice(&px[..8]);
    raw.push(0);
    raw.extend_from_slice(&px[8..]);
    png_chunk(&mut png_huff, b"IDAT", &make_fixed_huffman_zlib(&raw));
    png_chunk(&mut png_huff, b"IEND", &[]);
    assert_eq!(decode_png(&png_huff).expect("png fixed huffman").rgba, px);

    // PNG-RGBA dynamic Huffman (BTYPE=2) + Up(2)/Average(3)/Paeth(4) + Gray(0)/RGB(2).
    let make_dyn_zlib = |data: &[u8]| -> Vec<u8> {
        // Code alphabet over {0, 128, 255, 256}: each gets length 2 (00, 01, 10, 11).
        // Code-length alphabet over {0, 2, 18}: lengths [2, 2, 1] -> codes: 18->0, 0->10, 2->11.
        let mut bits = 0u64;
        let mut nbits = 0u32;
        let mut out = vec![0x78, 0x9c];
        let mut put = |val: u32, count: u32, dst: &mut Vec<u8>| {
            bits |= u64::from(val) << nbits;
            nbits += count;
            while nbits >= 8 {
                dst.push((bits & 0xff) as u8);
                bits >>= 8;
                nbits -= 8;
            }
        };
        put(1, 1, &mut out); // BFINAL
        put(2, 2, &mut out); // BTYPE = dynamic Huffman
        put(0, 5, &mut out); // HLIT = 257
        put(0, 5, &mut out); // HDIST = 1
        put(12, 4, &mut out); // HCLEN = 16 (covers ORDER[0..16], incl. 18, 0, 2)
        // ORDER = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,...]
        for slot in 0..16 {
            let cl = match slot {
                2 => 1u32,  // sym 18
                3 => 2u32,  // sym 0
                15 => 2u32, // sym 2
                _ => 0u32,
            };
            put(cl, 3, &mut out);
        }
        // Code-length stream (LSB-first reversed canonical codes: 18->"0"=0, 0->"10"=0b01, 2->"11"=0b11):
        put(0b11, 2, &mut out); // sym 0 -> len 2
        put(0, 1, &mut out);
        put(116, 7, &mut out); // 127 zeros (1..=127)
        put(0b11, 2, &mut out); // sym 128 -> len 2
        put(0, 1, &mut out);
        put(115, 7, &mut out); // 126 zeros (129..=254)
        put(0b11, 2, &mut out); // sym 255 -> len 2
        put(0b11, 2, &mut out); // sym 256 (EOB) -> len 2
        put(0b01, 2, &mut out); // dist 0 -> len 0
        // Literal stream (canonical 2-bit codes for 0, 128, 255, 256 -> 00, 01, 10, 11, reversed LSB-first):
        for &b in data {
            let rev2 = match b {
                0 => 0b00,
                128 => 0b10,
                255 => 0b01,
                _ => panic!("unexpected dyn sym {b}"),
            };
            put(rev2, 2, &mut out);
        }
        put(0b11, 2, &mut out); // EOB 256
        if nbits > 0 {
            out.push((bits & 0xff) as u8);
        }
        out.extend_from_slice(&adler32(data).to_be_bytes());
        out
    };
    let make_png_raw = |w: u32, h: u32, color_type: u8, z: Vec<u8>| -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
        png_chunk(&mut out, b"IHDR", &ihdr);
        png_chunk(&mut out, b"IDAT", &z);
        png_chunk(&mut out, b"IEND", &[]);
        out
    };
    // 2x2 Gray (color_type=0) with dynamic Huffman (BTYPE=2).
    let gray_dyn_raw = [0u8, 0, 255, 0, 128, 255];
    let gray_dyn_png = make_png_raw(2, 2, 0, make_dyn_zlib(&gray_dyn_raw));
    assert_eq!(
        decode_png(&gray_dyn_png).expect("png dynamic huffman gray").rgba,
        vec![0, 0, 0, 255, 255, 255, 255, 255, 128, 128, 128, 255, 255, 255, 255, 255]
    );
    // 2x2 RGB (color_type=2) exercising Up(2), Average(3), and Paeth(4) filters.
    let rgb_expected = vec![
        10, 20, 30, 255, 40, 50, 60, 255,
        70, 80, 90, 255, 100, 110, 120, 255,
    ];
    let rgb_up_avg = [
        0u8, 10, 20, 30, 40, 50, 60,
        3, 65, 70, 75, 45, 45, 45,
    ];
    let rgb_png = make_png_raw(2, 2, 2, make_fixed_huffman_zlib(&rgb_up_avg));
    assert_eq!(decode_png(&rgb_png).expect("png rgb avg").rgba, rgb_expected);
    let gray_up = [0u8, 10, 20, 2, 5, 15];
    let gray_up_png = make_png_raw(2, 2, 0, make_fixed_huffman_zlib(&gray_up));
    assert_eq!(
        decode_png(&gray_up_png).expect("png gray up").rgba,
        vec![10, 10, 10, 255, 20, 20, 20, 255, 15, 15, 15, 255, 35, 35, 35, 255]
    );
    let gray_paeth = [0u8, 10, 50, 4, 20, 30];
    let gray_paeth_png = make_png_raw(2, 2, 0, make_fixed_huffman_zlib(&gray_paeth));
    assert_eq!(
        decode_png(&gray_paeth_png).expect("png gray paeth").rgba,
        vec![10, 10, 10, 255, 50, 50, 50, 255, 30, 30, 30, 255, 80, 80, 80, 255]
    );

    // 6. OBJ quad + negative indices + error check.
    let obj = "\
v 0 0 0
v 1 0 0
v 1 1 0
v 0 1 0
vt 0 0
vt 1 0
vn 0 0 1
f -4/1/1 -3/2/1 -2/2/1 -1/1/1
";
    let mesh = decode_obj(obj).expect("obj");
    assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(mesh.bounds.max, Vec3::new(1.0, 1.0, 0.0));
    assert!(decode_obj("v 0 0 0\nf 9 9 9").is_err());
}

#[test]
fn shell_audio_spsc_mobile_templates_and_session_replay() {
    let mut shell = AppShell::new(WindowConfig::default(), AudioConfig::default(), 60).expect("shell");
    shell.tick_frame(None);
    shell.resize(1920, 1080, 2.0);
    shell.set_cursor(CursorStyle::Crosshair);
    shell.push_input(InputEvent::KeyDown {
        key: KeyCode::KeyW,
        scancode: 13,
        mods: Modifiers(Modifiers::SHIFT),
    });
    shell.push_input(InputEvent::PointerButton {
        button: MouseButton::Left,
        pressed: true,
        x: 120.5,
        y: 64.25,
    });
    shell.push_input(InputEvent::Touch {
        id: 7,
        phase: TouchPhase::Began,
        x: 10.0,
        y: 20.0,
    });
    shell.push_input(InputEvent::TextInput { text: "slime!🎨".to_owned() });
    shell.set_clipboard("clip-data");
    assert_eq!(shell.get_clipboard(), "clip-data");
    shell.dialog.enqueue_open(Some("scene.slime".to_owned()));
    assert_eq!(shell.open_file(&[]).as_deref(), Some("scene.slime"));
    assert_eq!(shell.submit_audio(&[0.25, -0.25, 0.5, -0.5]), 4);

    let enc = encode_session_events(&shell.session.events);
    let dec = decode_session_events(&enc).expect("decode session");
    assert_eq!(dec, shell.session.events);
    assert_eq!(
        SessionLog { events: dec }.replay_hash(),
        shell.session.replay_hash()
    );
    let mut corrupt = enc.clone();
    corrupt[12] ^= 0x55;
    assert!(decode_session_events(&corrupt).is_err());

    // Multi-threaded lock-free SPSC AudioRing transfer.
    let ring = Arc::new(AudioRing::new(128, 2).expect("ring"));
    let r_prod = Arc::clone(&ring);
    let prod = thread::spawn(move || {
        let mut sent = 0usize;
        while sent < 4096 {
            let batch: Vec<f32> = (0..64).map(|i| (sent + i) as f32 * 0.001).collect();
            let mut off = 0;
            while off < batch.len() {
                off += r_prod.push_samples(&batch[off..]);
            }
            sent += batch.len();
        }
    });
    let mut recvd = 0usize;
    let mut buf = [0.0f32; 48];
    while recvd < 4096 {
        let n = ring.pop_samples(&mut buf);
        for (i, &s) in buf[..n].iter().enumerate() {
            assert!((s - (recvd + i) as f32 * 0.001).abs() < 1e-6);
        }
        recvd += n;
    }
    prod.join().expect("prod join");

    // iOS & Android template generators + validation.
    let cfg = MobileCartridgeConfig {
        app_name: "ApexVela".to_owned(),
        bundle_id: "com.slime.apexvela".to_owned(),
        version: "0.5.0".to_owned(),
        c_symbol_prefix: "apex_vela".to_owned(),
        min_ios: "17.0".to_owned(),
        min_android_sdk: 26,
    };
    let ios = generate_ios_template(&cfg).expect("ios");
    assert_eq!(ios.len(), 3);
    assert!(ios[1].1.contains("MTKView"));
    assert!(ios[1].1.contains("apex_vela_step"));
    let android = generate_android_template(&cfg).expect("android");
    assert_eq!(android.len(), 3);
    assert!(android[1].1.contains("Java_com_slime_apexvela_MainActivity_nativeStep"));

    let mut bad_cfg = cfg.clone();
    bad_cfg.bundle_id = "../evil".to_owned();
    assert!(generate_ios_template(&bad_cfg).is_err());
    assert!(generate_android_template(&bad_cfg).is_err());
    let mut hyphen_cfg = cfg.clone();
    hyphen_cfg.app_name = "apex-vela".to_owned();
    assert!(generate_ios_template(&hyphen_cfg).is_err());
    let mut digit_cfg = cfg.clone();
    digit_cfg.app_name = "1App".to_owned();
    assert!(generate_ios_template(&digit_cfg).is_err());
    let mut ios_ver_cfg = cfg;
    ios_ver_cfg.min_ios = "17.0\")".to_owned();
    assert!(generate_ios_template(&ios_ver_cfg).is_err());
}
