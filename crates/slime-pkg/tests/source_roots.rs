//! A workspace scan must match the union of independent lockfile walks.
use slime_pkg::ResolvedPackage;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn only_skip_directories_already_covered_by_a_successful_walk() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("slime-roots-{}-{nonce}", std::process::id()));
    let nested = root.join("deps/core");
    let hidden = root.join(".cache/vendor");
    let output = root.join("target/tool");
    let absent = root.join("missing");
    let mut roots = vec![
        nested.clone(),
        hidden.clone(),
        output.clone(),
        absent.clone(),
        root.clone(),
    ];
    for dir in [&nested, &hidden, &output, &root] {
        fs::create_dir_all(dir).expect("source root");
        fs::write(dir.join("lib.slime"), "// module").expect("source");
    }
    #[cfg(unix)]
    {
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&nested, &alias).expect("linked root");
        roots.push(alias);
    }
    // Duplicate entries are allowed, including on hosts without symlinks.
    roots.push(nested.clone());
    let compare = |covered: bool| {
        let mut visited = BTreeSet::new();
        let mut paths = BTreeSet::new();
        let mut errors = BTreeSet::new();
        let collect = |path: &Path, result: Result<Vec<_>, String>| {
            assert!(visited.insert(path.to_owned()));
            match result {
                Ok(entries) => paths.extend(entries),
                Err(_) => {
                    errors.insert(path.to_owned());
                }
            }
        };
        ResolvedPackage::visit_source_roots(roots.iter().map(|p| p.as_path()), collect);
        assert_eq!(visited.contains(&nested), !covered);
        assert!(visited.contains(&hidden) && visited.contains(&output));
        assert!(errors.contains(&absent));
        let mut independent_paths = BTreeSet::new();
        let mut independent_errors = BTreeSet::new();
        for dir in &roots {
            match ResolvedPackage::source_paths(dir) {
                Ok(entries) => independent_paths.extend(entries),
                Err(_) => {
                    independent_errors.insert(dir.clone());
                }
            }
        }
        assert_eq!(paths, independent_paths);
        assert_eq!(errors, independent_errors);
    };
    compare(true);
    fs::write(nested.join("new.slime"), "// new").expect("membership change");
    compare(true);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(nested.join("lib.slime"), root.join("bad.slime"))
            .expect("disallowed source symlink");
        compare(false);
    }
}
