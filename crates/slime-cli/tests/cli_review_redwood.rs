//! Independent controls for nested gradient lowering and native recorder selection.
use std::{fs, io, process::Command};

#[test]
fn shifted_cubic_derivatives_and_mutual_recursion() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("slime-m02-review-{}", std::process::id()));
    fs::create_dir(&root)?;
    fs::write(
        root.join("nested.slime"),
        r#"fn cubic(x: f32) -> f32 { x * x * x }
fn shifted(x: f32) -> f32 {
    let (_, slope) = grad(cubic)(x)
    slope + x
}
test "mixed derivatives" {
    let (y, dy) = grad(shifted)(-2.0f32)
    assert y == 10.0f32
    assert dy == -11.0f32
}
"#,
    )?;
    fs::write(
        root.join("cycle.slime"),
        r#"fn first(x: f32) -> f32 {
    let (_, dy) = grad(second)(x)
    dy + x
}
fn second(x: f32) -> f32 {
    let (_, dy) = grad(first)(x)
    dy
}
test "mutual" {
    let (y, _) = grad(first)(3.0f32)
    assert y == 0.0f32
}
"#,
    )?;
    for backend in ["vm", "jit"] {
        let run = |source| {
            Command::new(env!("CARGO_BIN_EXE_slime"))
                .current_dir(&root)
                .args(["test", source, "--backend", backend, "--no-record"])
                .output()
        };
        let ok = run("nested.slime")?;
        assert!(
            ok.status.success() && String::from_utf8_lossy(&ok.stdout).contains("1 passed"),
            "{backend}: {ok:?}"
        );
        let cycle = run("cycle.slime")?;
        let error = String::from_utf8_lossy(&cycle.stderr);
        assert!(
            !cycle.status.success()
                && error.contains("E_AD_UNSUPPORTED_OP")
                && error.contains("cycle"),
            "{backend}: {error}"
        );
    }
    fs::remove_dir_all(root)
}

#[test]
fn alternating_native_recorder_settings_rebuild_the_same_output() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("slime-w01-review-{}", std::process::id()));
    fs::create_dir(&root)?;
    fs::write(
        root.join("mcr.slime"),
        r#"pub fn main() uses { Clock } {
    let count = AtomicU64.new(0u64)
    let t = Clock.now_ns()
    tasks(max: 2u32) {
        spawn { let _ = count.fetch_add(1u64) }
        spawn { let _ = count.fetch_add(2u64) }
    }
    assert count.load() == 3u64
    println(count.load())
}
"#,
    )?;
    let binary = root
        .join("out")
        .join(format!("mcr{}", std::env::consts::EXE_SUFFIX));
    for (i, (flags, enabled)) in [
        (&["--no-record"][..], false),
        (&[][..], true),
        (&["--record=off"][..], false),
        (&["--record-runtime"][..], true),
    ]
    .into_iter()
    .enumerate()
    {
        let build = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args([
                "build",
                "mcr.slime",
                "--release",
                "--target",
                "native",
                "--reuse",
                "--out",
                "out",
                "--json",
            ])
            .args(flags)
            .output()?;
        assert!(build.status.success(), "{flags:?}: {build:?}");
        let report = String::from_utf8_lossy(&build.stdout);
        assert_eq!(report.contains("\"record\":true"), enabled, "{report}");
        let trace = root.join(format!("trace-{i}"));
        let run = Command::new(&binary)
            .current_dir(&root)
            .env("SLIME_MCR_OUT", &trace)
            .output()?;
        assert!(run.status.success(), "{flags:?}: {run:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "3");
        if enabled {
            assert!(fs::read(&trace)?.starts_with(b"SLMMCRR1"));
        } else {
            assert!(!trace.try_exists()?);
        }
    }
    fs::remove_dir_all(root)
}
