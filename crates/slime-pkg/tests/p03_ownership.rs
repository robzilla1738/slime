//! Returning a view of either argument keeps both inputs live even if the
//! current implementation happens to return only the first.
use slime_pkg::compare_upgrade;
use std::{fs, io};

#[test]
fn widening_view_origin_is_breaking_even_with_the_same_source_type() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("slime-p03-loans-{}", std::process::id()));
    let package = |label: &str, origins: &str| -> io::Result<_> {
        let path = root.join(label);
        fs::create_dir_all(&path)?;
        fs::write(
            path.join("slime.toml"),
            "[package]\nname = \"views\"\nversion = \"1.0.0\"\n",
        )?;
        fs::write(
            path.join("lib.slime"),
            format!("pub fn pick(a: str, b: str) -> str from {origins} {{ a }}"),
        )?;
        Ok(path)
    };
    let narrow = package("left", "a")?;
    let wide = package("either", "a, b")?;
    for (old, new, widens) in [(&narrow, &wide, true), (&wide, &narrow, false)] {
        let report = compare_upgrade(old, new, &[]).expect("valid checked packages");
        assert_eq!(report.breaking(), widens, "{report:?}");
        assert_eq!(report.changes.len(), 2);
        assert!(report
            .changes
            .iter()
            .all(|c| c.item == "pick" && c.aspect == "returned view" && c.breaking == widens));
    }
    Ok(())
}
