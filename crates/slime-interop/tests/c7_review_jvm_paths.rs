//! Check launcher discovery in a child so PATH and JAVA_HOME stay process-local.
#[path = "support/p07_jvm.rs"]
mod jvm;

use std::{env, fs, path::PathBuf, process::Command};

#[test]
fn java_home_wins_and_cmd_launcher_follows_path_order() {
    const CHILD: &str = "SLIME_TEST_JVM_DISCOVERY_ROOT";
    if let Some(root) = env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let java = root.join("installed JDK/bin");
        assert_eq!(jvm::jdk_bin(), Some(java.canonicalize().expect("JDK bin")));
        let platform = match env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            _ => "linux",
        };
        assert_eq!(jvm::jni_platform(), platform);
        let expected = if cfg!(windows) {
            root.join("Kotlin bin/kotlinc.cmd")
        } else {
            PathBuf::from("kotlinc")
        };
        assert_eq!(jvm::kotlin_launcher(), expected);
        return;
    }

    let root = env::temp_dir().join(format!("Slime JDK discovery {}", std::process::id()));
    let home = root.join("installed JDK");
    let kotlin = root.join("Kotlin bin");
    let other = root.join("another bin");
    for d in [
        home.join("bin"),
        home.join("include"),
        kotlin.clone(),
        other.clone(),
    ] {
        fs::create_dir_all(d).expect("create path fixture");
    }
    for cmd in ["java", "javac"] {
        let file = home
            .join("bin")
            .join(format!("{cmd}{}", env::consts::EXE_SUFFIX));
        fs::write(file, []).expect("mark JDK tool location");
    }
    for file in [
        home.join("include/jni.h"),
        kotlin.join("kotlinc.cmd"),
        other.join("kotlinc.bat"),
    ] {
        fs::write(file, []).expect("mark launcher or header location");
    }
    let status = Command::new(env::current_exe().expect("current test"))
        .args([
            "--exact",
            "java_home_wins_and_cmd_launcher_follows_path_order",
        ])
        .env(CHILD, &root)
        .env("JAVA_HOME", home)
        .env("PATH", env::join_paths([kotlin, other]).expect("path list"))
        .status()
        .expect("isolated discovery test");
    fs::remove_dir_all(root).expect("clean up path fixture");
    assert!(status.success());
}
