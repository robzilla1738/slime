//! L06 proof tests for monotonic narrowing of `FsGrant` and `NetGrant`.

use std::fs;
use std::path::PathBuf;

use slime_io::memory::MemFs;
use slime_io::os::RootedOsFs;
use slime_io::{FsCap, FsGrant, FsHandleCap, IoErrorKind, NetGrant, OpenMode, SocketAddr};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_l06_narrow_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn fs_grant_narrows_to_readonly_subdir_and_blocks_escape_and_widening() {
    let root = temp_dir("fs");
    let sub = root.join("sub");
    fs::create_dir_all(&sub).expect("mkdir sub");
    fs::write(root.join("secret.txt"), b"top-secret").expect("write secret");
    fs::write(sub.join("public.txt"), b"hello").expect("write public");

    let rw = FsGrant::rooted_rw(&root);
    let ro_sub = rw.narrow("sub", true).expect("narrow to read-only subdir");
    let mut os_fs = RootedOsFs::with_grant(ro_sub.clone()).expect("rooted fs");

    let read_mode = OpenMode {
        read: true,
        write: false,
        create: false,
        truncate: false,
        append: false,
    };
    let write_mode = OpenMode {
        read: false,
        write: true,
        create: true,
        truncate: false,
        append: false,
    };

    let fh = os_fs
        .open_file("public.txt", read_mode)
        .expect("open allowed");
    let mut buf = [0u8; 16];
    let n = os_fs.read_file(fh, &mut buf).expect("read allowed");
    assert_eq!(&buf[..n], b"hello");
    os_fs.close_file(fh).expect("close");
    assert_eq!(
        os_fs
            .open_file("public.txt", write_mode)
            .expect_err("read-only grant must deny write")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        os_fs
            .open_file("../secret.txt", read_mode)
            .expect_err("relative escape must be rejected")
            .kind,
        IoErrorKind::PathEscape
    );
    assert_eq!(
        os_fs
            .open_file("/etc/passwd", read_mode)
            .expect_err("absolute escape must be rejected")
            .kind,
        IoErrorKind::PathEscape
    );

    // Widening read-only -> read-write must fail loudly.
    assert_eq!(
        ro_sub
            .narrow(".", false)
            .expect_err("cannot widen read-only grant")
            .kind,
        IoErrorKind::PermissionDenied
    );
    // Denied -> Rooted must fail loudly.
    assert_eq!(
        FsGrant::Denied
            .narrow("sub", true)
            .expect_err("cannot narrow denied grant")
            .kind,
        IoErrorKind::PermissionDenied
    );
    // Raising byte/handle limits must fail loudly.
    assert_eq!(
        rw.narrow_with_limits("sub", false, 32 * 1024 * 1024, 64)
            .expect_err("cannot raise max_file_bytes")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        rw.narrow_with_limits("sub", false, 1024, 128)
            .expect_err("cannot raise max_open_handles")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        rw.narrow("../outside", true)
            .expect_err("cannot escape parent root")
            .kind,
        IoErrorKind::PathEscape
    );

    // Memory provider obeys identical narrowing semantics.
    let mem_grant = FsGrant::rooted_rw("/").narrow("docs", true).expect("mem narrow");
    let mut mem = MemFs::with_grant(mem_grant);
    assert_eq!(
        mem.write("a.txt", b"x")
            .expect_err("read-only mem grant must deny write")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        mem.read("../secret.txt")
            .expect_err("mem grant must block parent escape")
            .kind,
        IoErrorKind::PathEscape
    );
    assert_eq!(
        mem.read("bad\0name")
            .expect_err("mem grant must reject NUL byte")
            .kind,
        IoErrorKind::InvalidInput
    );
    let mut mem_rw = MemFs::with_grant(FsGrant::rooted_rw("/").narrow("docs", false).expect("rw docs"));
    mem_rw.mkdir_all(".").expect("mkdir narrowed root");
    mem_rw.write("note.txt", b"ok").expect("write inside narrowed root");
    assert_eq!(mem_rw.read("note.txt").expect("read back"), b"ok");
    mem_rw
        .create_symlink("docs/escape", "../secret.txt")
        .expect("create symlink");
    assert_eq!(
        mem_rw
            .read("escape")
            .expect_err("mem grant must reject symlink escape")
            .kind,
        IoErrorKind::PathEscape
    );
    assert_eq!(
        mem_rw
            .stat("escape")
            .expect_err("mem stat must reject symlink escape")
            .kind,
        IoErrorKind::PathEscape
    );
    assert_eq!(
        mem_rw
            .read_dir("escape")
            .expect_err("mem read_dir must reject symlink escape")
            .kind,
        IoErrorKind::PathEscape
    );

    #[cfg(unix)]
    {
        let link = sub.join("escape_link");
        let _ = std::os::unix::fs::symlink(root.join("secret.txt"), &link);
        assert_eq!(
            rw.narrow("sub/escape_link", true)
                .expect_err("symlink escape must be rejected")
                .kind,
            IoErrorKind::PathEscape
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn net_grant_narrows_monotonically_and_rejects_widening() {
    let parent = NetGrant::parse("loopback", 16).expect("parent grant");
    let narrow = parent
        .narrow("127.0.0.1:8080", 4, false)
        .expect("narrow to single loopback port");
    assert!(narrow.check_bind(SocketAddr::loopback(8080)).is_ok());
    assert_eq!(
        narrow
            .check_bind(SocketAddr::loopback(9090))
            .expect_err("ungranted port must be denied")
            .kind,
        IoErrorKind::PermissionDenied
    );

    // Widening rules, DNS, or max_connections must fail loudly.
    assert_eq!(
        parent
            .narrow("connect:example.com:443", 4, false)
            .expect_err("cannot widen Net rules")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        parent
            .narrow("127.0.0.1:8080", 4, true)
            .expect_err("cannot enable DNS")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        parent
            .narrow("127.0.0.1:8080", 32, false)
            .expect_err("cannot raise max_connections")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        narrow
            .narrow("loopback", 2, false)
            .expect_err("cannot widen exact port to loopback")
            .kind,
        IoErrorKind::PermissionDenied
    );
}
