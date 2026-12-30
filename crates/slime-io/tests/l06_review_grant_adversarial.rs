//! Independent blind adversarial tests for L06 (slime-io grants & MemFs).

use slime_io::memory::MemFs;
use slime_io::{FsCap, FsGrant, IoErrorKind, NetGrant};

#[test]
fn memfs_fs_cap_rejects_symlinks_and_absolute_paths_and_nul() {
    let mut mem = MemFs::with_grant(FsGrant::rooted_rw("/sub"));
    mem.mkdir_all(".").expect("create narrowed root /sub");
    mem.write("secret.txt", b"top-secret").expect("seed file");
    mem.create_symlink("escape", "/secret.txt").expect("create symlink");

    let sym_res = mem.read("escape");
    assert_eq!(
        sym_res.as_ref().err().map(|e| e.kind),
        Some(IoErrorKind::PathEscape),
        "MemFs::read bypassed symlink check: {sym_res:?}"
    );

    let nul_res = mem.read("secret.txt\0x");
    assert_eq!(
        nul_res.as_ref().err().map(|e| e.kind),
        Some(IoErrorKind::InvalidInput),
        "MemFs::read bypassed NUL check: {nul_res:?}"
    );

    let abs_res = mem.read("/secret.txt");
    assert_eq!(
        abs_res.as_ref().err().map(|e| e.kind),
        Some(IoErrorKind::PathEscape),
        "MemFs::read bypassed absolute-path check under narrowed grant: {abs_res:?}"
    );

    let dotdot_res = mem.read("../secret.txt");
    assert_eq!(
        dotdot_res.as_ref().err().map(|e| e.kind),
        Some(IoErrorKind::PathEscape),
        "MemFs::read bypassed parent-traversal check: {dotdot_res:?}"
    );
}

#[test]
fn fs_grant_and_net_grant_narrow_prevent_widening() {
    let ro = FsGrant::rooted_ro("/tmp").narrow("sub", true).expect("ro sub");
    assert_eq!(
        ro.narrow(".", false).err().map(|e| e.kind),
        Some(IoErrorKind::PermissionDenied)
    );
    assert_eq!(
        ro.narrow("../other", true).err().map(|e| e.kind),
        Some(IoErrorKind::PathEscape)
    );

    let parent_net = NetGrant::loopback(4);
    assert_eq!(
        parent_net.narrow("loopback", 8, false).err().map(|e| e.kind),
        Some(IoErrorKind::PermissionDenied)
    );
    assert_eq!(
        parent_net.narrow("loopback", 2, true).err().map(|e| e.kind),
        Some(IoErrorKind::PermissionDenied)
    );
    assert_eq!(
        parent_net
            .narrow("connect:example.com:443", 2, false)
            .err()
            .map(|e| e.kind),
        Some(IoErrorKind::PermissionDenied)
    );
    assert!(parent_net.narrow("connect:127.0.0.1:8080", 2, false).is_ok());
}
