//! Deterministic locked-project export (`slime.toml`, `slime.lock`, sources, and inputs)
//! compatible with `slime-pkg::Lockfile` and `slime check --locked --offline`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slime_syntax::ast::{Item, ItemKind};
use slime_syntax::{parse_with_edition, Edition};

use crate::engine::error_response;
use crate::json::{parse_json, write_json_str, JsonValue};

const LOCKFILE_VERSION: u32 = 1;
const PACKAGE_IFACE_VERSION: u32 = 1;
const TYPE_PROJECTION_VERSION: u32 = 1;
const TOOLCHAIN_VERSION: &str = concat!("slime-", env!("CARGO_PKG_VERSION"));

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Pure-Rust FIPS 180-4 SHA-256 (works on plain HTTP and non-secure contexts without WebCrypto).
struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64).wrapping_mul(8));
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            *slot = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    fn finalize_hex(mut self) -> String {
        let bits = self.total_bits;
        self.update(&[0x80]);
        let pad_len = if self.buf_len <= 56 {
            56 - self.buf_len
        } else {
            120 - self.buf_len
        };
        let zeros = [0u8; 64];
        let mut remaining = pad_len;
        while remaining > 0 {
            let n = remaining.min(64 - self.buf_len);
            self.buf[self.buf_len..self.buf_len + n].copy_from_slice(&zeros[..n]);
            self.buf_len += n;
            remaining -= n;
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        let len_bytes = bits.to_be_bytes();
        self.buf[56..64].copy_from_slice(&len_bytes);
        let block = self.buf;
        self.compress(&block);

        let mut hex = String::with_capacity(64);
        for word in self.h {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }
}

fn valid_project_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("project `name` must be non-empty".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!(
            "invalid project `name` `{trimmed}` (use ASCII letters, digits, `-`, or `_`)"
        ));
    }
    Ok(trimmed.to_owned())
}

fn valid_rel_path(path: &str) -> Result<String, String> {
    let clean = path.trim();
    if clean.is_empty()
        || clean.starts_with('/')
        || clean
            .chars()
            .any(|c| matches!(c, '\\' | '"' | '\0' | '\r' | '\n'))
    {
        return Err(format!("invalid relative path `{path}`"));
    }
    for seg in clean.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("invalid relative path `{path}`"));
        }
    }
    Ok(clean.to_owned())
}

fn valid_semver_field(version: &str) -> bool {
    let trimmed = version.trim();
    !trimmed.is_empty()
        && !version
            .chars()
            .any(|c| matches!(c, '"' | '\\' | '\0' | '\r' | '\n'))
}

fn ignored_for_hash(rel: &str) -> bool {
    rel.split('/').any(|seg| seg == "target" || seg.starts_with('.'))
}

fn collect_caps_from_items(items: &[Item], out: &mut BTreeSet<String>) {
    let record_fn = |item: &Item, out: &mut BTreeSet<String>| {
        if let ItemKind::Fn(f) = &item.kind {
            if let Some(needs) = &f.needs {
                for cap in &needs.capabilities {
                    let name = cap
                        .segments
                        .iter()
                        .map(|s| s.ident.name.as_str())
                        .collect::<Vec<_>>()
                        .join(".");
                    out.insert(name);
                }
            }
        }
    };
    for item in items {
        match &item.kind {
            ItemKind::Fn(_) => record_fn(item, out),
            ItemKind::Impl(imp) => {
                for sub in &imp.items {
                    record_fn(sub, out);
                }
            }
            ItemKind::Trait(tr) => {
                for sub in &tr.items {
                    record_fn(sub, out);
                }
            }
            ItemKind::Extern(ext) => {
                for sub in &ext.items {
                    record_fn(sub, out);
                }
            }
            ItemKind::Mod(m) => {
                if let Some(sub) = &m.body {
                    collect_caps_from_items(sub, out);
                }
            }
            _ => {}
        }
    }
}

fn resolve_local_module_path(
    files: &BTreeMap<String, String>,
    current_rel: &str,
    segments: &[String],
) -> Option<String> {
    if segments.is_empty() || segments[0] == "std" {
        return None;
    }
    let rel = segments.join("/");
    let mut candidates = vec![format!("{rel}.slime"), format!("{rel}/mod.slime")];
    if let Some((parent, _)) = current_rel.rsplit_once('/') {
        candidates.push(format!("{parent}/{rel}.slime"));
        candidates.push(format!("{parent}/{rel}/mod.slime"));
    }
    candidates.into_iter().find(|c| files.contains_key(c))
}

fn collect_reachable_refs(
    items: &[Item],
    files: &BTreeMap<String, String>,
    current_rel: &str,
    queue: &mut Vec<String>,
) {
    for item in items {
        match &item.kind {
            ItemKind::Mod(m) => {
                if let Some(sub) = &m.body {
                    collect_reachable_refs(sub, files, current_rel, queue);
                } else {
                    let segs = [m.name.name.clone()];
                    if let Some(target) = resolve_local_module_path(files, current_rel, &segs) {
                        queue.push(target);
                    }
                }
            }
            ItemKind::Use(u) => {
                let segs: Vec<String> = u.path.segments.iter().map(|s| s.ident.name.clone()).collect();
                if let Some(target) = resolve_local_module_path(files, current_rel, &segs) {
                    queue.push(target);
                } else if segs.len() > 1 {
                    if let Some(target) =
                        resolve_local_module_path(files, current_rel, &segs[..segs.len() - 1])
                    {
                        queue.push(target);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_reachable_package_caps(
    entry: &str,
    files: &BTreeMap<String, String>,
    edition: Edition,
) -> BTreeSet<String> {
    let mut caps = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut queue = vec![entry.to_owned()];
    let mut sm = slime_diagnostics::SourceMap::new();
    while let Some(rel) = queue.pop() {
        if !visited.insert(rel.clone()) || ignored_for_hash(&rel) || !rel.ends_with(".slime") {
            continue;
        }
        let Some(content) = files.get(&rel) else {
            continue;
        };
        let fid = sm.add_file(&rel, content);
        let parsed = parse_with_edition(fid, content, edition);
        collect_caps_from_items(&parsed.module.items, &mut caps);
        collect_reachable_refs(&parsed.module.items, files, &rel, &mut queue);
    }
    caps
}

fn escape_toml(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Computes `slime-pkg::hash_package_dir`-identical SHA-256 over `slime.toml` + sorted `.slime` files.
fn hash_package_files(manifest: &str, files: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    let mut append = |name: &str, bytes: &[u8]| {
        hasher.update(name.as_bytes());
        hasher.update(&[0]);
        hasher.update(&(bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
        hasher.update(&[0]);
    };
    append("slime.toml", manifest.as_bytes());
    for (rel, content) in files {
        if rel.ends_with(".slime") && !ignored_for_hash(rel) {
            append(rel, content.as_bytes());
        }
    }
    hasher.finalize_hex()
}

/// Builds a real locked Slime project bundle (`slime.toml`, `slime.lock`, `.gitignore`, `README.md`, sources, inputs).
pub fn export_project_json(req_json: &str) -> (bool, String) {
    let obj = match parse_json(req_json) {
        Ok(JsonValue::Object(map)) => map,
        Ok(_) => return error_response("request must be a JSON object"),
        Err(err) => return error_response(&err),
    };
    let raw_name = obj
        .get("name")
        .and_then(JsonValue::as_str)
        .unwrap_or("slime_project");
    let name = match valid_project_name(raw_name) {
        Ok(n) => n,
        Err(err) => return error_response(&err),
    };
    let version = obj
        .get("version")
        .and_then(JsonValue::as_str)
        .unwrap_or("0.1.0");
    if !valid_semver_field(version) {
        return error_response("invalid semantic version");
    }
    let edition_str = obj
        .get("edition")
        .and_then(JsonValue::as_str)
        .unwrap_or("0.5");
    let edition = match edition_str {
        "0.5" => Edition::V05,
        "0.4" => Edition::V04,
        other => return error_response(&format!("unsupported edition `{other}`")),
    };
    let raw_entry = obj
        .get("entry")
        .and_then(JsonValue::as_str)
        .unwrap_or("main.slime");
    let entry = match valid_rel_path(raw_entry) {
        Ok(p) if p.ends_with(".slime") => p,
        Ok(_) => return error_response("`entry` must end with `.slime`"),
        Err(err) => return error_response(&err),
    };
    let Some(source) = obj.get("source").and_then(JsonValue::as_str) else {
        return error_response("missing string field `source`");
    };

    let mut files: BTreeMap<String, String> = BTreeMap::new();
    files.insert(entry.clone(), source.to_owned());
    for field in ["files", "input_files"] {
        if let Some(map) = obj.get(field).and_then(JsonValue::as_object) {
            for (k, v) in map {
                let rel = match valid_rel_path(k) {
                    Ok(p) => p,
                    Err(err) => return error_response(&err),
                };
                if rel == "slime.toml" || rel == "slime.lock" {
                    return error_response(&format!("cannot override generated `{rel}`"));
                }
                if let Some(text) = v.as_str() {
                    files.insert(rel, text.to_owned());
                }
            }
        }
    }

    let manifest = format!(
        "[package]\nname = \"{}\"\nversion = \"{}\"\nedition = \"{}\"\nentry = \"{}\"\n",
        escape_toml(&name),
        escape_toml(version),
        escape_toml(edition_str),
        escape_toml(&entry)
    );
    let sha256 = hash_package_files(&manifest, &files);

    let caps = collect_reachable_package_caps(&entry, &files, edition);

    let mut lock_toml = format!(
        "# Auto-generated by slime-pkg. Do not edit manually.\n\
         lock_version = {LOCKFILE_VERSION}\n\
         toolchain = \"{}\"\n\
         targets = [\"native\", \"web\"]\n\
         interface_version = {PACKAGE_IFACE_VERSION}\n\
         type_projection_version = {TYPE_PROJECTION_VERSION}\n\n\
         [[package]]\n\
         name = \"{}\"\n\
         version = \"{}\"\n\
         source = \"sha256:{sha256}\"\n\
         sha256 = \"{sha256}\"\n\
         dependencies = []\n",
        escape_toml(TOOLCHAIN_VERSION),
        escape_toml(&name),
        escape_toml(version)
    );
    if !caps.is_empty() {
        let cap_list: Vec<String> = caps.iter().map(|c| format!("\"{}\"", escape_toml(c))).collect();
        let _ = writeln!(lock_toml, "capabilities = [{}]", cap_list.join(", "));
    }
    lock_toml.push_str("origin = \"path\"\n");

    let gitignore = "dist/\ntarget/\n*.wasm\n*.o\n*.a\n*.ll\n".to_owned();
    let readme = format!(
        "# {name}\n\nExported from the Slime browser playground with a verified `slime.lock`.\n\n\
         ## Run offline\n\n```sh\n\
         slime check . --locked --offline\n\
         slime test . --offline\n\
         slime run . --backend vm\n\
         slime build . --target native --release --out dist\n\
         ```\n"
    );

    files.insert("slime.toml".to_owned(), manifest.clone());
    files.insert("slime.lock".to_owned(), lock_toml.clone());
    files.entry(".gitignore".to_owned()).or_insert(gitignore);
    files.entry("README.md".to_owned()).or_insert(readme);

    let mut out = String::from(r#"{"ok":true,"project_name":"#);
    write_json_str(&mut out, &name);
    out.push_str(r#","sha256":"#);
    write_json_str(&mut out, &sha256);
    out.push_str(r#","manifest_toml":"#);
    write_json_str(&mut out, &manifest);
    out.push_str(r#","lock_toml":"#);
    write_json_str(&mut out, &lock_toml);
    out.push_str(r#","files":{"#);
    for (i, (rel, content)) in files.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(&mut out, rel);
        out.push(':');
        write_json_str(&mut out, content);
    }
    out.push_str("}}");
    (true, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_fips_180_4_abc_and_empty() {
        let h_empty = Sha256::new().finalize_hex();
        assert_eq!(
            h_empty,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(
            h.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Exercise every padding boundary (especially len % 64 in 55..=63).
        let mut h56 = Sha256::new();
        h56.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            h56.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        for len in 0usize..=200 {
            let data = vec![b'a'; len];
            let mut hasher = Sha256::new();
            hasher.update(&data);
            assert_eq!(hasher.finalize_hex().len(), 64);
        }
    }

    #[test]
    fn export_rejects_toml_injection_and_matches_pkg_capability_rules() {
        let bad_entry = r#"{"name":"p","entry":"a\".slime","source":"pub fn main() -> i32 { 0 }"}"#;
        let (ok, msg) = export_project_json(bad_entry);
        assert!(!ok, "expected quoted entry rejection: {msg}");

        let bad_ver = "{\"name\":\"p\",\"version\":\"0.1.0\\r\\nevil=1\",\"source\":\"pub fn main() -> i32 { 0 }\"}";
        let (ok, msg) = export_project_json(bad_ver);
        assert!(!ok, "expected CR/LF version rejection: {msg}");

        let trait_req = r#"{"name":"p","entry":"main.slime","source":"pub trait Tick { fn now(self) -> f32 uses { Clock } }\npub fn main() -> i32 { 0 }\n"}"#;
        let (ok, out) = export_project_json(trait_req);
        assert!(ok, "trait export failed: {out}");
        assert!(
            out.contains("capabilities = [\\\"Clock\\\"]"),
            "missing trait capability: {out}"
        );

        let ext_req = r#"{"name":"p","entry":"main.slime","source":"extern \"c\" { fn ext_ping() uses { Net } }\npub fn main() -> i32 { 0 }\n"}"#;
        let (ok, out) = export_project_json(ext_req);
        assert!(ok, "extern export failed: {out}");
        assert!(
            out.contains("capabilities = [\\\"Net\\\"]"),
            "missing extern capability: {out}"
        );

        let unused_req = r#"{"name":"p","entry":"main.slime","source":"pub fn main() -> i32 { 0 }\n","files":{"unused_helper.slime":"pub fn r() uses { Fs } {}\n"}}"#;
        let (ok, out) = export_project_json(unused_req);
        assert!(ok, "unused helper export failed: {out}");
        assert!(
            !out.contains("capabilities ="),
            "unused unimported file must not leak Fs into capabilities: {out}"
        );

        let used_req = r#"{"name":"p","entry":"main.slime","source":"use helper.ping\npub fn main() -> i32 { 0 }\n","files":{"helper.slime":"pub fn ping() uses { Fs } {}\n"}}"#;
        let (ok, out) = export_project_json(used_req);
        assert!(ok, "imported helper export failed: {out}");
        assert!(
            out.contains("capabilities = [\\\"Fs\\\"]"),
            "imported helper Fs capability missing: {out}"
        );
    }
}
