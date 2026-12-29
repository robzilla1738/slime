//! Check archived example projects offline with their intended lockfiles.
use std::fs;
use std::path::Path;
use std::process::Command;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/slime-cli sits two levels below the repository root")
}

#[test]
fn archived_example_projects_check_offline_with_intended_locks() {
    let root = repo_root();
    let listing = fs::read_to_string(root.join("docs/v0.1.0/evidence/0.0.10/projects.txt"))
        .expect("read archived project list");
    let mut checked = 0usize;
    let mut failures = Vec::new();
    for (index, line) in listing.lines().enumerate() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        assert!(
            fields.len() >= 2,
            "projects.txt line {} has no project path: {line:?}",
            index + 1
        );
        let project = fields[1];
        let locked = fields.get(2).is_some_and(|field| *field == "locked");
        let has_lock = root.join(project).join("slime.lock").is_file();
        assert_eq!(
            locked,
            has_lock,
            "{project} lists locked={locked} but slime.lock present={has_lock}"
        );
        let mut command = Command::new(env!("CARGO_BIN_EXE_slime"));
        command
            .current_dir(root)
            .args(["check", project, "--offline"]);
        if locked {
            command.arg("--locked");
        }
        let output = command.output().expect("run slime check");
        checked += 1;
        if !output.status.success() {
            failures.push(format!(
                "{project} (locked={locked}): {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            ));
        }
    }
    assert_eq!(checked, 62, "expected 62 archived example projects");
    assert!(
        failures.is_empty(),
        "{} archived projects failed offline checking with intended locks:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
