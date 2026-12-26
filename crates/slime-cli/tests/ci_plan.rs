//! End-to-end shadow plans over isolated Git histories.
use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_slime");
const POLICY: &str = r#"
version = 1
full = ["toolchain/"]
[jobs.compiler]
paths = ["compiler/"]
[jobs.docs]
paths = ["docs/"]
needs = ["compiler"]
[jobs.site]
paths = ["site/"]
[jobs.shop]
packages = ["app"]
needs = ["compiler"]
[jobs.host]
paths = ["host/"]
needs = ["shop"]
"#;

struct Repo(PathBuf);

impl Repo {
    fn new(policy: &str) -> Self {
        // Multiple tests can observe the same clock tick on parallel runners.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "slime-ci-{}-{nonce}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).expect("create fixture");
        let repo = Self(root);
        repo.git(&["init", "-q"]);
        repo.write("slime-ci.toml", policy);
        repo.write("app/slime.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n[dependencies]\nprices = { path = \"../prices\" }\n");
        repo.write(
            "prices/slime.toml",
            "[package]\nname = \"prices\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
        );
        repo.write(
            "prices/src/lib.slime",
            "fn fee() -> i32 { 7 }\npub fn bill() -> i32 { fee() }\n",
        );
        repo.write(
            "app/src/lib.slime",
            "use prices.{bill}\ntest \"consumer\" { assert bill() == 7 }\n",
        );
        repo.write("docs/guide.md", "baseline");
        repo.commit();
        repo
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("create inputs");
        fs::write(file, text).expect("write input");
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.0)
            .env("GIT_CONFIG_GLOBAL", self.0.join("empty-config"))
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .expect("git stdout")
            .trim_end()
            .to_owned()
    }

    fn commit(&self) -> String {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "fixture"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn plan(&self, base: &str) -> JsonValue {
        self.plan_with(base, &[])
    }

    fn plan_with(&self, base: &str, extra: &[&str]) -> JsonValue {
        let out = Command::new(BIN)
            .args(["ci", "--plan", "--base", base, "--json"])
            .args(extra)
            .current_dir(&self.0)
            .output()
            .expect("plan");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let plan =
            parse_json(std::str::from_utf8(&out.stdout).expect("stdout")).expect("plan JSON");
        assert_eq!(plan.get("shadow_only"), Some(&JsonValue::Bool(true)));
        assert_eq!(plan.get("summary_required"), Some(&JsonValue::Bool(true)));
        plan
    }
}

fn required(plan: &JsonValue) -> Vec<&str> {
    assert_eq!(plan.get("full"), Some(&JsonValue::Bool(false)), "{plan:?}");
    plan.get("required")
        .and_then(JsonValue::as_array)
        .expect("required checks")
        .iter()
        .map(|v| v.as_str().expect("check name"))
        .collect()
}

#[test]
fn private_price_fault_runs_the_downstream_host() {
    let repo = Repo::new(POLICY);
    assert!(required(&repo.plan("HEAD")).is_empty());
    repo.write(
        "prices/src/lib.slime",
        "fn fee() -> i32 { 9 }\npub fn bill() -> i32 { fee() }\n",
    );
    let plan = repo.plan("HEAD");
    assert_eq!(required(&plan), ["compiler", "host", "shop"]);
    assert_eq!(plan, repo.plan("HEAD"));
    let consumer = Command::new(BIN)
        .args(["test", "app", "--json", "--no-record"])
        .current_dir(&repo.0)
        .output()
        .expect("consumer");
    assert_eq!(consumer.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&consumer.stdout).contains("\"failed\":1"));
}

#[test]
fn exact_candidate_and_untracked_inputs_are_both_considered() {
    let repo = Repo::new(POLICY);
    let base = repo.git(&["rev-parse", "HEAD"]);
    repo.write("docs/guide.md", "new");
    let head = repo.commit();
    assert_eq!(required(&repo.plan(&base)), ["compiler", "docs"]);
    repo.write("site/new page.html", "new page");
    assert_eq!(required(&repo.plan(&head)), ["site"]);
    assert_eq!(required(&repo.plan(&base)), ["compiler", "docs", "site"]);
    // Supply a second parent and a distinct merge tree.
    repo.git(&["add", "."]);
    let tree = repo.git(&["write-tree"]);
    let merge = repo.git(&[
        "commit-tree",
        &tree,
        "-p",
        &head,
        "-p",
        &base,
        "-m",
        "merge result",
    ]);
    repo.git(&["update-ref", "HEAD", &merge]);
    let plan = repo.plan(&base);
    assert_eq!(required(&plan), ["compiler", "docs", "site"]);
    assert_eq!(
        plan.get("candidate").and_then(JsonValue::as_str),
        Some(merge.as_str())
    );
    assert_eq!(plan.get("dirty"), Some(&JsonValue::Bool(false)));
}

#[test]
fn tracks_old_and_new_paths_even_when_content_is_identical() {
    let repo = Repo::new(POLICY);
    let blob = repo.git(&["rev-parse", "HEAD:docs/guide.md"]);
    // Give the base an older path by constructing only its tree in the fixture.
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},site/old.html"),
    ]);
    let tree = repo.git(&["write-tree"]);
    let base = repo.git(&["commit-tree", &tree, "-m", "site version"]);
    repo.git(&["read-tree", "HEAD"]);
    assert_eq!(required(&repo.plan(&base)), ["site"]);
    repo.write("docs/renamed.md", "baseline");
    repo.commit();
    assert_eq!(required(&repo.plan(&base)), ["compiler", "docs", "site"]);
}

#[test]
fn unknown_inputs_and_incomplete_graphs_require_full_ci() {
    for input in [
        "unknown.dat",
        "Cargo.lock",
        ".github/workflows/ci.yml",
        "toolchain/pin",
        "app/build.rs",
    ] {
        let repo = Repo::new(POLICY);
        repo.write(input, "changed");
        let plan = repo.plan("HEAD");
        assert_eq!(plan.get("full"), Some(&JsonValue::Bool(true)), "{input}");
        assert_eq!(
            plan.get("required")
                .and_then(JsonValue::as_array)
                .expect("jobs")
                .len(),
            5
        );
    }
    let repo = Repo::new(POLICY);
    assert_eq!(
        repo.plan("missing-ref").get("full"),
        Some(&JsonValue::Bool(true))
    );
    repo.write("app/src/lib.slime", "use prices.{missing}\n");
    assert_eq!(repo.plan("HEAD").get("full"), Some(&JsonValue::Bool(true)));
    let invalid = Repo::new("version = 1\n[jobs.loop]\nneeds = [\"loop\"]\n");
    assert_eq!(
        invalid.plan("HEAD").get("full"),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn cargo_metadata_expands_transitive_consumers() {
    let repo = Repo::new(
        "version = 1\n[jobs.frontend]\ncargo = [\"frontend\"]\n[jobs.docs]\npaths = [\"docs/\"]\n",
    );
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"frontend\", \"middle\", \"corelib\"]\nresolver = \"2\"\n",
    );
    for (name, dep) in [
        ("frontend", "middle"),
        ("middle", "corelib"),
        ("corelib", ""),
    ] {
        let dependency = if dep.is_empty() {
            String::new()
        } else {
            format!("[dependencies]\n{dep} = {{ path = \"../{dep}\" }}\n")
        };
        repo.write(
            &format!("{name}/Cargo.toml"),
            &format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{dependency}"
        ),
        );
        repo.write(&format!("{name}/src/lib.rs"), "pub fn price() -> i32 { 0 }");
    }
    repo.commit();
    repo.write("corelib/src/lib.rs", "pub fn price() -> i32 { 1 }");
    assert_eq!(required(&repo.plan("HEAD")), ["frontend"]);
}

#[test]
fn shadow_projection_compares_named_commits_and_excludes_worktree() {
    let repo = Repo::new(POLICY);
    let base = repo.git(&["rev-parse", "HEAD"]);
    repo.write("docs/b", "committed");
    let tip = repo.commit();
    repo.write(
        "toolchain/unrelated",
        "local edit must only affect ordinary plans",
    );
    assert_eq!(repo.plan(&base).get("full"), Some(&JsonValue::Bool(true)));
    let plan = repo.plan_with(&base, &["--shadow-tip", &tip, "--assume-changed", "site/a"]);
    assert_eq!(required(&plan), ["compiler", "docs", "site"]);
    assert_eq!(
        plan.get("changed"),
        Some(&parse_json(r#"["docs/b","site/a"]"#).expect("paths"))
    );
}
