//! Matrix instructions and subgroup arithmetic can fail at different compiler stages.
#![cfg(target_os = "macos")]

use std::process::Command;

#[test]
fn independent_library_and_pipeline_failures_preserve_other_device_features() {
    let bin = std::env::current_exe()
        .expect("test executable")
        .with_file_name(format!("slime-probe-{}", std::process::id()));
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/c7_review_probe/driver.m");
    let status = Command::new("xcrun")
        .args(["clang", "-fobjc-arc", "-Wall", "-Wextra", "-Werror"])
        .arg(fixture)
        .args(["-framework", "Foundation", "-framework", "Metal", "-o"])
        .arg(&bin)
        .status()
        .expect("Metal compiler");
    assert!(status.success());
    let output = Command::new(&bin).output().expect("probe driver");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("UTF-8 probe metadata");
    assert_eq!(text.lines().count(), 9);
    for (index, line) in text.lines().enumerate() {
        let subgroup = index / 3 == 0;
        let matrix = index % 3 == 0;
        assert!(line.starts_with(r#"OK {"backend":"metal","device_name":"Review GPU""#));
        assert!(line.contains(r#""architecture":"metal""#));
        assert!(line.contains(r#""device_class":"DISCRETE_GPU""#));
        assert!(line.contains(r#""max_buffer_bytes":900000,"#));
        let width = if subgroup { 64 } else { 0 };
        assert!(
            line.contains(&format!(r#""subgroup_size":{width},"#)),
            "{line}"
        );
        for feature in [
            "subgroups",
            "subgroup_ballot",
            "subgroup_shuffle",
            "subgroup_arithmetic",
        ] {
            assert_eq!(line.contains(feature), subgroup, "{line}");
        }
        assert_eq!(line.contains("matrix_units"), matrix, "{line}");
        assert!(line.contains("storage_textures"));
    }
}
