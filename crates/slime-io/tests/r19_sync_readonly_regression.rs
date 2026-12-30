//! Regression for R19: path-based OsFs::sync must not demand write permission
//! on Unix while remaining usable for writable files on every platform.

use slime_io::os::OsFs;
use slime_io::FsCap;

#[test]
fn os_fs_sync_handles_writable_and_unix_read_only_files() {
    let dir = std::env::temp_dir().join(format!("slime_r19_sync_reg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let writable = dir.join("writable.txt");
    std::fs::write(&writable, b"durable").expect("write file");
    let mut fs = OsFs;
    fs.sync(writable.to_str().expect("utf8 path"))
        .expect("sync writable file");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let read_only = dir.join("readonly.txt");
        std::fs::write(&read_only, b"durable").expect("write read-only fixture");
        std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o444))
            .expect("chmod 0444");
        fs.sync(read_only.to_str().expect("utf8 path"))
            .expect("sync read-only file on Unix");
    }

    std::fs::remove_dir_all(&dir).expect("clean temp dir");
}
