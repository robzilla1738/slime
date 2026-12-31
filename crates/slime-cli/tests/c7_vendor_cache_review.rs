//! A cache hit must still check files that do not contribute to the source hash.

use std::fs;
use std::process::Command;
use std::time::SystemTime;

#[test]
fn vendor_rejects_a_nested_install_action_on_a_cache_hit() {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("clock after Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("slime-vendor-{}-{stamp}", std::process::id()));
    fs::create_dir(&root).expect("create vendor test directory");
    for name in ["client", "helper"] {
        let package = root.join(name);
        fs::create_dir(&package).expect("create package directory");
        fs::write(
            package.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"1.2.3\"\nentry = \"main.slime\"\n"),
        )
        .expect("write package manifest");
        fs::write(package.join("main.slime"), "fn main() -> i32 { 42 }\n")
            .expect("write source file");
    }
    let vendor = || {
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args(["vendor", "helper", "--into", "client"])
            .output()
            .expect("run slime vendor")
    };
    let first = vendor();
    assert!(first.status.success(), "{first:?}");
    let cached = root.join("client/.slime/vendor/helper/1.2.3");
    let original = fs::read(cached.join("main.slime")).expect("read original entry");
    assert!(vendor().status.success(), "a clean cache hit must work");

    fs::create_dir(root.join("helper/.hooks")).expect("create hooks directory");
    fs::write(root.join("helper/.hooks/PostInstall.sh"), "# fixture\n")
        .expect("write hook fixture");
    let rejected = vendor();
    assert!(!rejected.status.success(), "{rejected:?}");
    let error = String::from_utf8(rejected.stderr).expect("decode vendor diagnostic");
    assert!(error.contains("undeclared install action"), "{error}");
    assert!(error.contains(".hooks/PostInstall.sh"), "{error}");
    assert_eq!(
        fs::read(cached.join("main.slime")).expect("read cached entry"),
        original
    );
    assert!(!cached.join(".hooks").exists());
    fs::remove_dir_all(root).expect("clean up fixture");
}
