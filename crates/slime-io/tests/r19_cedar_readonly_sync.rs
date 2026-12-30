//! Independent review probe: path-based OsFs::sync must accept a read-only file on Unix.

use slime_io::os::OsFs;
use slime_io::FsCap;

#[test]
fn os_fs_sync_accepts_read_only_file() {
    let dir = std::env::temp_dir().join(format!("slime_r19_cedar_sync_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("readonly.txt");
    std::fs::write(&path, b"durable").expect("write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).expect("chmod");
    }
    let mut fs = OsFs;
    let result = fs.sync(path.to_str().expect("utf8"));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(result.is_ok(), "sync of read-only file failed: {result:?}");
}
