//! Verify the native Metal probe when the device does not declare an Apple family.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::process::Command;

#[test]
fn driver_checks_unknown_families_and_refuses_unavailable_operations() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = root
        .join("../../target")
        .join(format!("metal-capabilities-{}", std::process::id()));
    let status = Command::new("xcrun")
        .args(["clang", "-fobjc-arc", "-Wall", "-Wextra", "-Werror"])
        .arg(root.join("tests/metal_capabilities/driver.m"))
        .args(["-framework", "Foundation", "-framework", "Metal", "-o"])
        .arg(&out)
        .status()
        .expect("build hardware probe");
    assert!(status.success());
    let result = Command::new(&out).output().expect("run hardware probe");
    assert!(result.status.success(), "{:?}", result.status);
    let stdout = String::from_utf8(result.stdout).expect("probe reports");
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(lines.len(), 6, "{stdout}");
    assert_eq!(lines[5], "attempted=1", "{stdout}");
    assert_eq!(lines[4], lines[3], "pipeline rejection must fail closed");
    let (available, restricted, refused) = (lines[1], lines[2], lines[3]);
    for record in [available, restricted, refused] {
        assert!(record.starts_with("OK {"), "{record}");
        assert!(record.contains("\"storage_atomics_u32\""));
        assert_eq!(
            record.contains("\"subgroups\""),
            !record.contains("\"subgroup_size\":0,")
        );
    }
    // On confirmed Apple7 hardware, hiding the family cannot remove real capabilities.
    if lines[0] == "apple7=1" {
        assert!(available.contains("\"matrix_units\""), "{available}");
        for feature in [
            "subgroups",
            "subgroup_arithmetic",
            "subgroup_ballot",
            "subgroup_shuffle",
        ] {
            assert!(
                restricted.contains(&format!("\"{feature}\"")),
                "{restricted}"
            );
        }
        assert!(restricted.contains("\"subgroup_size\":32,"), "{restricted}");
    }
    assert!(!restricted.contains("\"matrix_units\""));
    assert!(!refused.contains("\"matrix_units\""));
    assert!(!refused.contains("\"subgroups\""));
    assert!(refused.contains("\"subgroup_size\":0,"));
}
