//! Paired release builds for the T02 default-on and zero-cost opt-out contracts.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Keep the default executable intact for the original behavior and size checks.
pub fn build_without_recorder(src: &Path, default_bin: &Path) -> PathBuf {
    let out = default_bin
        .parent()
        .expect("output directory")
        .join("no-record");
    let result = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("build")
        .arg(src)
        .args(["--target", "native", "--release", "--no-record", "--out"])
        .arg(&out)
        .output()
        .expect("build --no-record");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let disabled = out.join(default_bin.file_name().expect("executable name"));
    // PE executables may lack a symbol table. Check the recorder's output
    // environment key in the binaries as well as the platform symbol checks.
    let key = b"SLIME_RECORD_OUT";
    for (bin, enabled) in [(default_bin, true), (disabled.as_path(), false)] {
        let bytes = fs::read(bin).expect("read executable");
        assert_eq!(
            bytes.windows(key.len()).any(|s| s == key),
            enabled,
            "recorder in {}",
            bin.display()
        );
    }
    disabled
}

/// All opt-out builds must erase the recorder, checkpoints and task hooks.
pub fn assert_no_recorder_symbols(symbols: &str) {
    for forbidden in [
        "slime_record_",
        "slime_runtime_record_",
        "slime_ckpt_",
        "slime_slimerun_",
        "slime_store_v1_set_recorder",
        "slime_mcr_",
        "__slime_mcr_pool_",
    ] {
        assert!(
            !symbols.contains(forbidden),
            "--no-record linked `{forbidden}`"
        );
    }
}
