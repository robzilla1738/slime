//! Shared staging for native runtime helper compilation and gzipped CLI embeds.

use std::fs;
use std::io::Read as _;
use std::path::Path;

pub(crate) mod embeds {
    include!(concat!(env!("OUT_DIR"), "/cli_embeds.rs"));
}

pub(crate) fn gunzip_bytes(packed: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(packed)
        .read_to_end(&mut out)
        .expect("valid gzipped embedded asset");
    out
}

pub(crate) fn gunzip_str(packed: &[u8]) -> String {
    String::from_utf8(gunzip_bytes(packed)).expect("valid UTF-8 embedded asset")
}

pub(crate) const WIN32_COMPAT_STUBS: &[(&str, &str)] = &[
    ("pthread.h", "#include \"slime_win32.h\"\n"),
    ("unistd.h", "#include \"slime_win32.h\"\n"),
    ("dirent.h", "#include \"slime_win32.h\"\n"),
    ("poll.h", "#include \"slime_win32.h\"\n"),
    ("netdb.h", "#include \"slime_win32.h\"\n"),
    ("strings.h", "#include \"slime_win32.h\"\n"),
    ("sys/time.h", "#include \"slime_win32.h\"\n"),
    ("sys/socket.h", "#include \"slime_win32.h\"\n"),
    ("arpa/inet.h", "#include \"slime_win32.h\"\n"),
    ("netinet/in.h", "#include \"slime_win32.h\"\n"),
    ("netinet/tcp.h", "#include \"slime_win32.h\"\n"),
];

pub(crate) fn hash_win32_compat(h: &mut blake3::Hasher) {
    let win32_h = gunzip_bytes(embeds::SLIME_WIN32_H_GZ);
    h.update(b"slime_win32.h");
    h.update(&win32_h);
    for (name, body) in WIN32_COMPAT_STUBS {
        h.update(name.as_bytes());
        h.update(body.as_bytes());
    }
}

pub(crate) fn stage_win32_compat(dir: &Path) -> Result<(), String> {
    let root = dir.join("win32-compat");
    for sub in ["sys", "arpa", "netinet"] {
        fs::create_dir_all(root.join(sub)).map_err(|e| e.to_string())?;
    }
    fs::write(root.join("slime_win32.h"), gunzip_bytes(embeds::SLIME_WIN32_H_GZ))
        .map_err(|e| e.to_string())?;
    for (name, body) in WIN32_COMPAT_STUBS {
        fs::write(root.join(name), body).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn helper_name(base: &str) -> String {
    if cfg!(windows) { format!("{base}.exe") } else { base.to_owned() }
}
