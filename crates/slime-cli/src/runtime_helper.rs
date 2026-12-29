//! Shared staging for native runtime helper compilation on Windows.

use std::fs;
use std::path::Path;

pub(crate) const WIN32_COMPAT: &[(&str, &str)] = &[
    ("slime_win32.h", include_str!("../../../runtime/win32-compat/slime_win32.h")),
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

pub(crate) fn stage_win32_compat(dir: &Path) -> Result<(), String> {
    let root = dir.join("win32-compat");
    for sub in ["sys", "arpa", "netinet"] {
        fs::create_dir_all(root.join(sub)).map_err(|e| e.to_string())?;
    }
    for (name, body) in WIN32_COMPAT {
        fs::write(root.join(name), body).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn helper_name(base: &str) -> String {
    if cfg!(windows) { format!("{base}.exe") } else { base.to_owned() }
}
