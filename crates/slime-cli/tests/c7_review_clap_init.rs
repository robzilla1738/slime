//! A CLAP export may be present even when the plugin cannot initialize.
#[path = "support/x07_host.rs"]
mod x07_host;

use std::path::Path;
use std::process::Command;

#[test]
fn failed_clap_init_stops_before_deinit_or_factory() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = std::env::temp_dir().join(format!("x07 init #{}", std::process::id()));
    std::fs::create_dir_all(&tmp).expect("temp directory");
    let host = x07_host::build_clap_host(&root, &root.join("tools/audio/x07_clap_host.c"), &tmp);
    let plugin = tmp.join("reject.clap");
    let src = tmp.join("reject.c");
    std::fs::write(
        &src,
        r#"
#include <clap/clap.h>
#include <stdlib.h>
static bool CLAP_ABI reject(const char *path) { (void)path; return false; }
static void CLAP_ABI unexpected_deinit(void) { exit(42); }
static const void *CLAP_ABI unexpected_factory(const char *id) { (void)id; exit(43); }
CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    CLAP_VERSION_INIT, reject, unexpected_deinit, unexpected_factory
};
"#,
    )
    .expect("fixture");
    let built = Command::new("clang")
        .args(["-std=c11", "-shared", "-I"])
        .arg(root.join("runtime/slime-rt-clap/include"))
        .arg(&src)
        .arg("-o")
        .arg(&plugin)
        .output()
        .expect("compile plugin");
    assert!(built.status.success(), "{built:?}");
    let run = Command::new(host)
        .args(["--kind", "effect"])
        .arg(plugin)
        .output()
        .expect("run host");
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("clap_entry init failed"),
        "{run:?}"
    );
    std::fs::remove_dir_all(tmp).expect("fixture cleanup");
}
