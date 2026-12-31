//! Independent blind adversarial tests for B05 binary ownership attribution,
//! Wasm Component Model parsing, ELF64/Mach-O64/HTML/bundle-dir/manifest edge
//! cases, PR cause-diff growth gates, and isolation/0.0.10 invariants.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_lsp::json::{parse_json, JsonValue};

const CORE_WASM_HEADER: [u8; 8] = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
const COMP_WASM_HEADER: [u8; 8] = [0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00];

const BYTE_CLASSES: [&str; 11] = [
    "application",
    "private_dependency",
    "release_runtime",
    "host_glue",
    "dynamic_library",
    "shader",
    "font",
    "asset",
    "debug_payload",
    "container_overhead",
    "unassigned",
];

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_b05_rev_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn encode_leb_u32(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    encode_leb_u32(payload.len() as u32, out);
    out.extend_from_slice(payload);
}

fn push_custom(out: &mut Vec<u8>, name: &[u8], body: &[u8]) {
    let mut payload = Vec::new();
    encode_leb_u32(name.len() as u32, &mut payload);
    payload.extend_from_slice(name);
    payload.extend_from_slice(body);
    push_section(out, 0, &payload);
}

fn core_wasm_rich(export_name: &str) -> Vec<u8> {
    let mut m = CORE_WASM_HEADER.to_vec();
    push_section(&mut m, 1, &[1, 0x60, 0, 0]);
    push_section(&mut m, 3, &[1, 0]);
    // Memory 1 page (min=1).
    push_section(&mut m, 5, &[1, 0, 1]);
    // Export function.
    let mut exp = Vec::new();
    encode_leb_u32(1, &mut exp);
    encode_leb_u32(export_name.len() as u32, &mut exp);
    exp.extend_from_slice(export_name.as_bytes());
    exp.extend_from_slice(&[0, 0]);
    push_section(&mut m, 7, &exp);
    // Code body: 0 locals, end.
    push_section(&mut m, 10, &[1, 2, 0, 0x0b]);
    // Data section: active segment at offset 0 with 4 bytes.
    push_section(&mut m, 11, &[1, 0, 0x41, 0, 0x0b, 4, b'd', b'a', b't', b'a']);
    // Debug + metadata + asset custom sections.
    push_custom(&mut m, b"sourceMappingURL", b"http://example/map");
    push_custom(&mut m, b"target_features", b"\x01\x2b\x04bulk");
    push_custom(&mut m, b"user_blob", b"0123456789");
    m
}

fn build_nested_component(depth: usize) -> Vec<u8> {
    let mut inner = COMP_WASM_HEADER.to_vec();
    push_section(&mut inner, 1, &core_wasm_rich("leaf"));
    for _ in 0..depth {
        let mut outer = COMP_WASM_HEADER.to_vec();
        push_section(&mut outer, 4, &inner);
        inner = outer;
    }
    inner
}

fn get_obj<'a>(val: &'a JsonValue, key: &str) -> &'a JsonValue {
    match val {
        JsonValue::Object(m) => m.get(key).unwrap_or_else(|| panic!("missing key `{key}`")),
        _ => panic!("expected JSON object for key `{key}`"),
    }
}

fn get_u64(val: &JsonValue, key: &str) -> u64 {
    match get_obj(val, key) {
        JsonValue::Number(n) => *n as u64,
        other => panic!("expected number for `{key}`, got {other:?}"),
    }
}

fn assert_reconciled(report: &JsonValue) {
    let primary = get_u64(report, "primary_raw_bytes");
    let sidecar = get_u64(report, "shipped_sidecar_bytes");
    let shipped = get_u64(report, "shipped_total_bytes");
    assert_eq!(shipped, primary + sidecar, "shipped_total != primary + sidecar");
    let totals = get_obj(report, "class_totals");
    let sum: u64 = BYTE_CLASSES.iter().map(|c| get_u64(totals, c)).sum();
    assert_eq!(sum, shipped, "class_totals sum {sum} != shipped_total {shipped}");
}

fn run_attr(path: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(slime_bin())
        .args(["size"])
        .arg(path)
        .args(["--attribution", "--json"])
        .args(extra)
        .output()
        .expect("run slime size --attribution")
}

fn run_attr_ok(path: &Path, extra: &[&str]) -> JsonValue {
    let out = run_attr(path, extra);
    assert!(
        out.status.success(),
        "attribution failed for {}: stderr={}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let json = parse_json(&String::from_utf8(out.stdout).expect("utf8")).expect("valid json");
    assert_reconciled(&json);
    json
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if i + 1 < input.len() {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if i + 2 < input.len() {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
        i += 3;
    }
    out
}

fn build_elf64_overlapping_sections() -> Vec<u8> {
    // Minimal ELF64 LE binary with two SHT_PROGBITS sections overlapping at [192, 448).
    let mut buf = vec![0u8; 512];
    buf[0..4].copy_from_slice(b"\x7fELF");
    buf[4] = 2; // ELFCLASS64
    buf[5] = 1; // ELFDATA2LSB
    buf[6] = 1; // EV_CURRENT
    buf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    buf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    buf[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    let shoff: u64 = 64;
    buf[40..48].copy_from_slice(&shoff.to_le_bytes());
    buf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    buf[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
    buf[60..62].copy_from_slice(&4u16.to_le_bytes()); // e_shnum
    buf[62..64].copy_from_slice(&3u16.to_le_bytes()); // e_shstrndx

    // shstrtab at offset 448..512
    let strtab = b"\0.data\0.rodata\0.shstrtab\0";
    buf[448..448 + strtab.len()].copy_from_slice(strtab);

    let write_shdr = |b: &mut [u8], idx: usize, name: u32, ty: u32, off: u64, sz: u64| {
        let base = 64 + idx * 64;
        b[base..base + 4].copy_from_slice(&name.to_le_bytes());
        b[base + 4..base + 8].copy_from_slice(&ty.to_le_bytes());
        b[base + 24..base + 32].copy_from_slice(&off.to_le_bytes());
        b[base + 32..base + 40].copy_from_slice(&sz.to_le_bytes());
    };
    // Section 0: SHT_NULL
    // Section 1: .data at [320, 448) (128 B)
    write_shdr(&mut buf, 1, 1, 1, 320, 128);
    // Section 2: .rodata overlapping at [320, 448) (128 B)
    write_shdr(&mut buf, 2, 7, 1, 320, 128);
    // Section 3: .shstrtab at [448, 512) (64 B)
    write_shdr(&mut buf, 3, 15, 3, 448, 64);
    buf
}

fn build_elf64_huge_shsize() -> Vec<u8> {
    let mut buf = vec![0u8; 256];
    buf[0..4].copy_from_slice(b"\x7fELF");
    buf[4] = 2;
    buf[5] = 1;
    buf[6] = 1;
    buf[16..18].copy_from_slice(&2u16.to_le_bytes());
    buf[18..20].copy_from_slice(&62u16.to_le_bytes());
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    buf[40..48].copy_from_slice(&64u64.to_le_bytes());
    buf[52..54].copy_from_slice(&64u16.to_le_bytes());
    buf[58..60].copy_from_slice(&64u16.to_le_bytes());
    buf[60..62].copy_from_slice(&2u16.to_le_bytes());
    buf[62..64].copy_from_slice(&0u16.to_le_bytes());
    let base = 64 + 64;
    buf[base + 4..base + 8].copy_from_slice(&1u32.to_le_bytes()); // SHT_PROGBITS
    buf[base + 24..base + 32].copy_from_slice(&192u64.to_le_bytes()); // sh_offset
    buf[base + 32..base + 40].copy_from_slice(&u64::MAX.to_le_bytes()); // sh_size
    buf
}

fn build_macho64_cmd(cmd: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&cmd.to_le_bytes());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn wrap_macho64(ncmds: u32, sizeofcmds: u32, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 32];
    out[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
    out[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes()); // x86_64
    out[12..16].copy_from_slice(&2u32.to_le_bytes()); // MH_EXECUTE
    out[16..20].copy_from_slice(&ncmds.to_le_bytes());
    out[20..24].copy_from_slice(&sizeofcmds.to_le_bytes());
    out.extend_from_slice(body);
    out
}

#[test]
fn adv_component_depth_boundaries_and_forged_variants() {
    let dir = temp_dir("comp_bounds");

    // Depth 16 (MAX_COMPONENT_DEPTH) must succeed and reconcile exactly.
    let d16 = build_nested_component(16);
    let p16 = dir.join("d16.wasm");
    fs::write(&p16, &d16).expect("write d16");
    let r16 = run_attr_ok(&p16, &["--target", "component"]);
    assert_eq!(get_u64(&r16, "component_nested"), 16);
    assert_eq!(get_u64(&r16, "component_core_modules"), 1);

    // Depth 17 must fail loudly.
    let d17 = build_nested_component(17);
    let p17 = dir.join("d17.wasm");
    fs::write(&p17, &d17).expect("write d17");
    assert!(!run_attr(&p17, &[]).status.success(), "depth 17 must be rejected");

    // Component with all 13 section IDs (0..=12), nested component, and 2 core modules.
    let mut full = COMP_WASM_HEADER.to_vec();
    push_custom(&mut full, b"component-name", b"demo");
    push_custom(&mut full, b"producers", b"\x00");
    push_custom(&mut full, b"tool-conventions", b"v1");
    push_custom(&mut full, b"custom_asset", b"PAYLOAD_ASSET");
    push_custom(&mut full, b"", b"empty_name_body");
    push_section(&mut full, 1, &core_wasm_rich("alpha"));
    push_section(&mut full, 2, &[0]); // core_instance
    push_section(&mut full, 3, &[0]); // core_type
    let mut nested = COMP_WASM_HEADER.to_vec();
    push_section(&mut nested, 1, &core_wasm_rich("beta"));
    push_section(&mut full, 4, &nested);
    push_section(&mut full, 5, &[0]); // instance
    push_section(&mut full, 6, &[0]); // alias
    push_section(&mut full, 7, &[0]); // type
    push_section(&mut full, 8, &[0]); // canon
    push_section(&mut full, 9, &[0]); // start
    push_section(&mut full, 10, &[0]); // import
    push_section(&mut full, 11, &[0]); // export
    push_section(&mut full, 12, &[0]); // value
    let pfull = dir.join("full.wasm");
    fs::write(&pfull, &full).expect("write full");
    let rfull = run_attr_ok(&pfull, &["--target", "component"]);
    assert_eq!(get_u64(&rfull, "component_core_modules"), 2);
    assert_eq!(get_u64(&rfull, "component_nested"), 1);
    let totals = get_obj(&rfull, "class_totals");
    assert!(get_u64(totals, "host_glue") >= 10);
    assert!(get_u64(totals, "debug_payload") > 0);
    assert!(get_u64(totals, "asset") >= 13 + 15 + 8);

    // Additional malformed/forged cases beyond author's 8 cases.
    let forged: Vec<(&str, Vec<u8>)> = vec![
        ("sec_id_255", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 255, &[0]);
            b
        }),
        ("trailing_lone_byte", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.push(0);
            b
        }),
        ("truncated_leb", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.extend_from_slice(&[8, 0x80]);
            b
        }),
        ("overflow_u32_leb", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.extend_from_slice(&[8, 0xff, 0xff, 0xff, 0xff, 0x10]);
            b
        }),
        ("six_byte_leb", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.extend_from_slice(&[8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00]);
            b
        }),
        ("u32_max_sec_len", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.extend_from_slice(&[8, 0xff, 0xff, 0xff, 0xff, 0x0f]);
            b
        }),
        ("empty_custom_payload", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 0, &[]);
            b
        }),
        ("custom_name_oob", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 0, &[10, b'a', b'b']);
            b
        }),
        ("overlong_utf8_custom", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 0, &[2, 0xc0, 0xaf]);
            b
        }),
        ("nested_is_core_wasm", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 4, &core_wasm_rich("oops"));
            b
        }),
        ("nested_empty", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 4, &[]);
            b
        }),
        ("core_with_trailing_garbage", {
            let mut core = core_wasm_rich("x");
            core.push(0x99);
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 1, &core);
            b
        }),
        ("core_bad_utf8_custom", {
            let mut core = core_wasm_rich("x");
            push_section(&mut core, 0, &[2, 0xff, 0xfe]);
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 1, &core);
            b
        }),
    ];
    for (name, bytes) in forged {
        let p = dir.join(format!("{name}.wasm"));
        fs::write(&p, bytes).expect("write forged");
        let out = run_attr(&p, &[]);
        assert!(
            !out.status.success(),
            "forged component `{name}` unexpectedly succeeded: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_elf64_overlapping_and_huge_shsize() {
    let dir = temp_dir("elf_forged");

    // Overlapping ELF64 sections must NOT silently double-count bytes.
    let p_ov = dir.join("overlap.elf");
    fs::write(&p_ov, build_elf64_overlapping_sections()).expect("write overlap elf");
    let out_ov = run_attr(&p_ov, &[]);
    if out_ov.status.success() {
        let j = parse_json(&String::from_utf8(out_ov.stdout).expect("utf8")).expect("json");
        assert_reconciled(&j);
    }

    // Huge sh_size (u64::MAX) should ideally be rejected, never silently clamped/panicked.
    let p_huge = dir.join("huge_sh.elf");
    fs::write(&p_huge, build_elf64_huge_shsize()).expect("write huge sh elf");
    let out_huge = run_attr(&p_huge, &[]);
    assert!(
        !out_huge.status.success(),
        "forged ELF64 with sh_size=u64::MAX unexpectedly succeeded: {}",
        String::from_utf8_lossy(&out_huge.stdout)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_macho64_malformed_and_huge_dwarf() {
    let dir = temp_dir("macho_forged");

    // cmdsize == 0 must fail cleanly (no infinite loop).
    let p_zero = dir.join("cmd0.macho");
    fs::write(&p_zero, wrap_macho64(1, 8, &[0x0c, 0, 0, 0, 0, 0, 0, 0])).expect("write cmd0");
    assert!(!run_attr(&p_zero, &[]).status.success(), "Mach-O cmdsize=0 must fail");

    // sizeofcmds == u32::MAX must fail cleanly (no overflow).
    let p_max = dir.join("maxcmds.macho");
    fs::write(&p_max, wrap_macho64(1, u32::MAX, &[])).expect("write maxcmds");
    assert!(!run_attr(&p_max, &[]).status.success(), "Mach-O sizeofcmds=u32::MAX must fail");

    // LC_SEGMENT_64 __DWARF with filesize = u64::MAX (x2 would overflow += in debug!).
    let mut seg = vec![0u8; 64]; // 72 bytes total with 8-byte header
    seg[0..7].copy_from_slice(b"__DWARF");
    seg[40..48].copy_from_slice(&u64::MAX.to_le_bytes()); // filesize offset 48 from cmd start
    let cmd = build_macho64_cmd(0x19, &seg);
    let mut body = cmd.clone();
    body.extend_from_slice(&cmd);
    let p_dwarf = dir.join("dwarf_u64max.macho");
    fs::write(&p_dwarf, wrap_macho64(2, body.len() as u32, &body)).expect("write dwarf");
    let out_dwarf = run_attr(&p_dwarf, &[]);
    assert!(
        !out_dwarf.status.success(),
        "Mach-O with two __DWARF segments filesize=u64::MAX unexpectedly succeeded: {}",
        String::from_utf8_lossy(&out_dwarf.stdout)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_html_bundle_minified_indented_component_and_stale_sibling() {
    let dir = temp_dir("html_adv");
    let core = core_wasm_rich("entry");
    let b64 = encode_base64(&core);

    // 1. Minified single-line HTML containing shader, font, AND wasm base64 on the same line.
    let min_html = format!(
        "<!doctype html><html><style>@font-face{{src:url(data:font/woff2;base64,AAAA)}}</style><script>const SLIME_WGSL=\"@compute fn m(){{}}\";const w=\"data:application/wasm;base64,{b64}\";</script></html>"
    );
    let p_min = dir.join("minified.html");
    fs::write(&p_min, min_html.as_bytes()).expect("write minified");
    let r_min = run_attr_ok(&p_min, &[]);
    let t_min = get_obj(&r_min, "class_totals");
    assert!(
        get_u64(t_min, "font") > 0,
        "minified single-line HTML silently dropped font_bytes (got 0): {r_min:?}"
    );
    assert!(
        get_u64(t_min, "shader") > 0,
        "minified single-line HTML silently dropped shader_bytes (got 0): {r_min:?}"
    );

    // 2. Indented <script> HTML with leading spaces before `const SLIME_WGSL =`.
    let ind_html = format!(
        "<!doctype html><html><body><script>\n  const SLIME_WGSL = \"fn s() {{}}\";\n  const SLIME_MANIFEST = {{\"v\":1}};\n  const w = \"data:application/wasm;base64,{b64}\";\n</script></body></html>\n"
    );
    let p_ind = dir.join("indented.html");
    fs::write(&p_ind, ind_html.as_bytes()).expect("write indented");
    let r_ind = run_attr_ok(&p_ind, &[]);
    let t_ind = get_obj(&r_ind, "class_totals");
    assert!(
        get_u64(t_ind, "shader") > 0,
        "indented HTML silently dropped shader_bytes (got 0): {r_ind:?}"
    );
    assert!(
        get_u64(t_ind, "asset") > 0,
        "indented HTML silently dropped SLIME_MANIFEST asset_bytes (got 0): {r_ind:?}"
    );

    // 3. HTML embedding a forged Wasm Component must fail loudly.
    let mut bad_comp = COMP_WASM_HEADER.to_vec();
    push_section(&mut bad_comp, 13, &[0]);
    let bad_html = format!(
        "<!doctype html><script>const w=\"data:application/wasm;base64,{}\";</script>",
        encode_base64(&bad_comp)
    );
    let p_bad = dir.join("bad_comp.html");
    fs::write(&p_bad, bad_html.as_bytes()).expect("write bad comp html");
    assert!(!run_attr(&p_bad, &[]).status.success(), "HTML with forged component must fail");

    // 4. HTML embedding a valid Wasm Component must parse and reconcile cleanly.
    let mut good_comp = COMP_WASM_HEADER.to_vec();
    push_section(&mut good_comp, 1, &core);
    let good_html = format!(
        "<!doctype html><script>const w=\"data:application/wasm;base64,{}\";</script>",
        encode_base64(&good_comp)
    );
    let p_good = dir.join("good_comp.html");
    fs::write(&p_good, good_html.as_bytes()).expect("write good comp html");
    let r_good = run_attr_ok(&p_good, &[]);
    assert_eq!(get_u64(&r_good, "component_core_modules"), 1);

    // 5. HTML with stale mismatched sibling .wasm + .wasm.sym must NOT leak stale sym names.
    let stale_wasm = core_wasm_rich("stale_only_fn");
    let p_stale_html = dir.join("stale.html");
    fs::write(
        &p_stale_html,
        format!("<!doctype html><script>const w=\"data:application/wasm;base64,{b64}\";</script>"),
    )
    .expect("write stale html");
    fs::write(dir.join("stale.wasm"), &stale_wasm).expect("write stale wasm");
    fs::write(dir.join("stale.wasm.sym"), b"stale_only_fn").expect("write stale sym");
    let r_stale = run_attr_ok(&p_stale_html, &[]);
    let fn_map = get_obj(&r_stale, "function_bytes");
    if let JsonValue::Object(m) = fn_map {
        assert!(!m.contains_key("stale_only_fn"), "stale sibling wasm sym leaked!");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_bundle_dir_subdirs_symlinks_and_manifest_types() {
    let dir = temp_dir("bundle_adv");
    let dist = dir.join("dist");
    fs::create_dir_all(dist.join("assets")).expect("mkdir assets");
    fs::create_dir_all(dist.join("shaders")).expect("mkdir shaders");
    let core = core_wasm_rich("app");
    let primary = dist.join("app.wasm");
    fs::write(&primary, &core).expect("write primary");
    fs::write(dist.join("assets/logo.bin"), vec![7u8; 256]).expect("write nested asset");
    fs::write(dist.join("shaders/main.wgsl"), vec![b'a'; 128]).expect("write nested shader");

    // Primary artifact must not be double-counted, and nested files must NOT be silently dropped.
    let r = run_attr_ok(&primary, &["--bundle-dir", dist.to_str().expect("utf8")]);
    assert_eq!(
        get_u64(&r, "shipped_sidecar_bytes"),
        256 + 128,
        "bundle-dir silently ignored nested subdirectories (assets/logo.bin, shaders/main.wgsl): {r:?}"
    );

    // Wrong JSON type for `first_run_downloads` must fail loudly, not silently return 0 bytes.
    let bad_manifest_type = dir.join("bad_type.json");
    fs::write(&bad_manifest_type, r#"{"first_run_downloads":"oops"}"#).expect("write bad type");
    assert!(
        !run_attr(&primary, &["--manifest", bad_manifest_type.to_str().expect("utf8")])
            .status
            .success(),
        "manifest with non-array first_run_downloads must fail"
    );

    // Huge float bytes (1e30) saturating to u64::MAX must fail loudly.
    let bad_manifest_huge = dir.join("huge_bytes.json");
    fs::write(
        &bad_manifest_huge,
        r#"{"first_run_downloads":[{"name":"a","bytes":1e30},{"name":"b","bytes":1e30}]}"#,
    )
    .expect("write huge");
    assert!(
        !run_attr(&primary, &["--manifest", bad_manifest_huge.to_str().expect("utf8")])
            .status
            .success(),
        "manifest with 1e30 bytes must fail instead of saturating/wrapping u64"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_diff_causes_overflow_bypass_malformed_dl_and_boundaries() {
    let dir = temp_dir("diff_adv");

    // 1. u64 > i64::MAX must NOT wrap negative and bypass --max-growth-bytes 0.
    let old_j = dir.join("old.json");
    let new_huge = dir.join("new_huge.json");
    fs::write(
        &old_j,
        r#"{"schema_version":1,"artifact":"old","primary_raw_bytes":100,"shipped_total_bytes":100,"class_totals":{"application":100}}"#,
    )
    .expect("write old");
    fs::write(
        &new_huge,
        r#"{"schema_version":1,"artifact":"new","primary_raw_bytes":10000000000000000000,"shipped_total_bytes":10000000000000000000,"class_totals":{"application":10000000000000000000}}"#,
    )
    .expect("write new_huge");
    let bypass = Command::new(slime_bin())
        .args(["size"])
        .arg(&new_huge)
        .args(["--diff-causes"])
        .arg(&old_j)
        .args(["--max-growth-bytes", "0", "--json"])
        .output()
        .expect("run overflow diff");
    assert_ne!(
        bypass.status.code(),
        Some(0),
        "u64->i64 wraparound bypassed --max-growth-bytes 0: stdout={}",
        String::from_utf8_lossy(&bypass.stdout)
    );

    // 2. Malformed first_run_downloads entry in attribution JSON must NOT be silently dropped.
    let bad_dl = dir.join("bad_dl.json");
    fs::write(
        &bad_dl,
        r#"{"schema_version":1,"artifact":"x","primary_raw_bytes":10,"shipped_total_bytes":10,"first_run_download_bytes":0,"first_run_downloads":[{"name":"evil","bytes":-999}],"class_totals":{"application":10}}"#,
    )
    .expect("write bad_dl");
    let bad_dl_out = Command::new(slime_bin())
        .args(["size"])
        .arg(&bad_dl)
        .args(["--diff-causes"])
        .arg(&old_j)
        .output()
        .expect("run bad_dl diff");
    assert!(
        !bad_dl_out.status.success(),
        "malformed first_run_downloads entry was silently dropped!"
    );

    // 3. Exact boundary tests on valid attribution JSONs (100 -> 110 = +10 B, +10.0%).
    let new_110 = dir.join("new_110.json");
    fs::write(
        &new_110,
        r#"{"schema_version":1,"artifact":"new","primary_raw_bytes":110,"shipped_total_bytes":110,"class_totals":{"application":110}}"#,
    )
    .expect("write new_110");
    let eq_b = Command::new(slime_bin())
        .args(["size"]).arg(&new_110).args(["--diff-causes"]).arg(&old_j)
        .args(["--max-growth-bytes", "10", "--json"]).output().expect("eq bytes");
    assert!(eq_b.status.success(), "delta==max_growth_bytes should pass");
    let gt_b = Command::new(slime_bin())
        .args(["size"]).arg(&new_110).args(["--diff-causes"]).arg(&old_j)
        .args(["--max-growth-bytes", "9", "--json"]).output().expect("gt bytes");
    assert_eq!(gt_b.status.code(), Some(1), "delta>max_growth_bytes must exit 1");

    let eq_p = Command::new(slime_bin())
        .args(["size"]).arg(&new_110).args(["--diff-causes"]).arg(&old_j)
        .args(["--max-growth-pct", "10", "--json"]).output().expect("eq pct");
    assert!(eq_p.status.success(), "delta==max_growth_pct should pass");
    let gt_p = Command::new(slime_bin())
        .args(["size"]).arg(&new_110).args(["--diff-causes"]).arg(&old_j)
        .args(["--max-growth-pct", "9.99", "--json"]).output().expect("gt pct");
    assert_eq!(gt_p.status.code(), Some(1), "delta>max_growth_pct must exit 1");

    // 4. Growth from 0 bytes with --max-growth-pct 0 must fail.
    let zero_j = dir.join("zero.json");
    fs::write(
        &zero_j,
        r#"{"schema_version":1,"artifact":"z","primary_raw_bytes":0,"shipped_total_bytes":0,"class_totals":{}}"#,
    )
    .expect("write zero");
    let from_zero = Command::new(slime_bin())
        .args(["size"]).arg(&new_110).args(["--diff-causes"]).arg(&zero_j)
        .args(["--max-growth-pct", "0", "--json"]).output().expect("from zero");
    assert_eq!(from_zero.status.code(), Some(1));

    // 5. Negative --max-growth-pct and NaN/inf must be rejected.
    for bad in ["-1", "NaN", "inf"] {
        let res = Command::new(slime_bin())
            .args(["size"]).arg(&new_110).args(["--diff-causes"]).arg(&old_j)
            .args(["--max-growth-pct", bad]).output().expect("bad pct");
        assert!(!res.status.success(), "bad --max-growth-pct `{bad}` must fail");
    }

    // 6. loader_changed must appear in JSON diff output (not just Markdown).
    let l1 = dir.join("l1.json");
    let l2 = dir.join("l2.json");
    fs::write(
        &l1,
        r#"{"schema_version":1,"artifact":"a","primary_raw_bytes":10,"shipped_total_bytes":10,"loader":"/lib/ld1.so","class_totals":{"application":10}}"#,
    ).expect("write l1");
    fs::write(
        &l2,
        r#"{"schema_version":1,"artifact":"b","primary_raw_bytes":10,"shipped_total_bytes":10,"loader":"/lib/ld2.so","class_totals":{"application":10}}"#,
    ).expect("write l2");
    let ldiff = Command::new(slime_bin())
        .args(["size"]).arg(&l2).args(["--diff-causes"]).arg(&l1)
        .args(["--json"]).output().expect("loader diff");
    assert!(ldiff.status.success());
    let ljson = parse_json(&String::from_utf8(ldiff.stdout).expect("utf8")).expect("json");
    assert!(
        matches!(ljson, JsonValue::Object(ref m) if m.contains_key("loader_changed")),
        "JSON diff omitted loader_changed even though loader changed: {ljson:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_python_fail_on_unaccounted_raw_binary_and_0010_deltas() {
    let root = repo_root();
    let dir = temp_dir("py_and_0010");

    // Verify hello web <= 181 B and native <= 14,504 B, and dispatch/shop/order_service vs 0.0.10.
    let hello_src = dir.join("hello.slime");
    fs::write(&hello_src, "pub fn main() -> i32 { 0 }\n").expect("write hello");
    let hw = dir.join("hw");
    let bw = Command::new(slime_bin())
        .args(["build"]).arg(&hello_src)
        .args(["--release", "--opt", "size", "--lib", "--target", "web", "--out"]).arg(&hw)
        .output().expect("build hello web");
    assert!(bw.status.success());
    let rw = run_attr_ok(&hw.join("hello.wasm"), &["--source", hello_src.to_str().expect("utf8")]);
    assert!(get_u64(&rw, "primary_raw_bytes") <= 181);

    if cfg!(target_os = "linux") {
        let hn = dir.join("hn");
        let bn = Command::new(slime_bin())
            .args(["build"]).arg(&hello_src)
            .args(["--release", "--opt", "size", "--target", "native", "--out"]).arg(&hn)
            .output().expect("build hello native");
        assert!(bn.status.success());
        let hello_bin = hn.join("hello");
        let rn = run_attr_ok(&hello_bin, &["--source", hello_src.to_str().expect("utf8")]);
        assert!(get_u64(&rn, "primary_raw_bytes") <= 14_504);
        assert!(get_u64(&rn, "primary_raw_bytes") < 14_568);

        // Stripped hello native has unassigned_bytes > 0 (.text); python diff --fail-on-unaccounted
        // must NOT silently ignore raw binaries.
        if get_u64(&rn, "unassigned_bytes") > 0 {
            let py = Command::new("python3")
                .current_dir(&root)
                .args(["tools/size_attribution.py", "diff", "--slime", slime_bin()])
                .arg(&hello_bin)
                .arg(&hello_bin)
                .args(["--fail-on-unaccounted", "--json"])
                .output()
                .expect("run python diff");
            assert_ne!(
                py.status.code(),
                Some(0),
                "tools/size_attribution.py diff --fail-on-unaccounted silently ignored raw binary with unassigned_bytes > 0"
            );
        }

        // Verify shop & order_service < 0.0.10 baselines (411,168 & 792,432).
        for (rel, out_name, bin_name, base_0010) in [
            ("apps/slime_shop/server/main.slime", "shop", "main", 411_168u64),
            ("apps/order_service/slime_native/src/main.slime", "ord", "main", 792_432u64),
        ] {
            let src = root.join(rel);
            let out_d = dir.join(out_name);
            let b = Command::new(slime_bin())
                .args(["build"]).arg(&src)
                .args(["--release", "--opt", "size", "--target", "native", "--out"]).arg(&out_d)
                .output().expect("build app");
            assert!(b.status.success(), "{out_name} build failed: {}", String::from_utf8_lossy(&b.stderr));
            let r = run_attr_ok(&out_d.join(bin_name), &["--source", src.to_str().expect("utf8")]);
            assert!(
                get_u64(&r, "primary_raw_bytes") < base_0010,
                "{out_name} {} >= 0.0.10 {base_0010}",
                get_u64(&r, "primary_raw_bytes")
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_unused_asset_generic_provider_and_nostrip_attribution() {
    let root = repo_root();
    let dir = temp_dir("iso_adv");
    let lens = root.join("packages/lens_core");
    let blob_a = "A".repeat(65_536);
    let blob_b = "B".repeat(65_536);

    let build_pkg = |name: &str, code: &str, dep: bool, target: &str, nostrip: bool| -> (PathBuf, PathBuf) {
        let pkg = dir.join(name);
        let out = dir.join(format!("out_{name}"));
        fs::create_dir_all(pkg.join("src")).expect("mkdir src");
        let dep_toml = if dep {
            let lens_raw = lens.display().to_string();
            let lens_toml = lens_raw.strip_prefix(r"\\?\").unwrap_or(&lens_raw).replace('\\', "/");
            format!("[dependencies]\nlens_core = {{ path = \"{lens_toml}\" }}\n")
        } else {
            String::new()
        };
        fs::write(
            pkg.join("slime.toml"),
            format!("[package]\nname = \"iso_adv\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n{dep_toml}"),
        ).expect("write toml");
        fs::write(pkg.join("src/lib.slime"), code).expect("write lib");
        let mut cmd = Command::new(slime_bin());
        cmd.args(["build"]).arg(&pkg).args(["--release", "--opt", "size", "--target", target, "--out"]).arg(&out);
        if target == "web" {
            cmd.arg("--lib");
        }
        if nostrip {
            cmd.arg("--no-strip");
        }
        let res = cmd.output().expect("build pkg");
        assert!(res.status.success(), "{name} failed: {}", String::from_utf8_lossy(&res.stderr));
        let bin = if target == "web" { out.join("iso_adv.wasm") } else { out.join("iso_adv") };
        (pkg, bin)
    };

    // Dead 128 KiB assets + dead lens_core + dead Clock must add exact 0 B on web and native.
    let min_src = "@export\npub fn run(x: u32) -> u32 { x }\npub fn main() -> i32 { run(1u32).to_i32() }\n";
    let dead_src = format!(
        "fn dead1() -> str {{ \"{blob_a}\" }}\n\
         fn dead2() -> str {{ \"{blob_b}\" }}\n\
         fn dead_arr() -> [i32; 4] {{ [1, 2, 3, 4] }}\n\
         fn dead_clock() -> u64 uses {{ Clock }} {{ Clock.now_ns() }}\n\
         @export\npub fn run(x: u32) -> u32 {{ x }}\npub fn main() -> i32 {{ run(1u32).to_i32() }}\n"
    );
    let (_, w_min) = build_pkg("w_min", min_src, false, "web", false);
    let (_, w_dead) = build_pkg("w_dead", &dead_src, true, "web", false);
    assert_eq!(fs::read(&w_min).expect("read"), fs::read(&w_dead).expect("read"), "web dead asset != 0 B");

    if cfg!(target_os = "linux") {
        let (_, n_min) = build_pkg("n_min", min_src, false, "native", false);
        let (_, n_dead) = build_pkg("n_dead", &dead_src, true, "native", false);
        assert_eq!(fs::read(&n_min).expect("read"), fs::read(&n_dead).expect("read"), "native dead asset != 0 B");

        // Verify --no-strip reachable_provider actually attributes non-zero application bytes.
        let (p_pkg, p_bin) = build_pkg(
            "n_prov",
            "use lens_core.{component_id_u32}\n\
             @export\npub fn run(x: u32) -> u32 { component_id_u32([x]) }\n\
             pub fn main(argc: i32, _argv: usize) -> i32 { (run(argc.to_u32()) & 127u32).to_i32() }\n",
            true,
            "native",
            true,
        );
        let rp = run_attr_ok(&p_bin, &["--source", p_pkg.to_str().expect("utf8")]);
        let tp = get_obj(&rp, "class_totals");
        assert!(get_u64(tp, "application") > 0, "no-strip provider had 0 application bytes: {rp:?}");
        assert!(get_u64(tp, "debug_payload") > 0, "no-strip provider had 0 debug_payload bytes: {rp:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}
