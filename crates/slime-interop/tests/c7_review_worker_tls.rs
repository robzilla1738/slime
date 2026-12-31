//! An idle worker must finish its TLS destructors outside the scheduler lock.
#![cfg(unix)]

use slime_interop::{bind_rust_crate_from_json, RustBindOptions};
use std::fs;
use std::process::Command;

const HOST: &str = r#"
use std::sync::mpsc;
struct ExitProbe(mpsc::Sender<bool>);

impl Drop for ExitProbe {
    fn drop(&mut self) {
        let rejected = submit_bounded(|| panic!("late work accepted")) == Err(SLIME_ABI_ERR_OOM);
        let _ = self.0.send(rejected);
    }
}

thread_local! {
    static ON_EXIT: std::cell::RefCell<Option<ExitProbe>> = const { std::cell::RefCell::new(None) };
}

fn main() {
    let timeout = std::time::Duration::from_secs(10);
    thread::spawn(move || {
        thread::sleep(timeout);
        std::process::abort();
    });
    let (tx, rx) = mpsc::channel();
    submit_bounded(|| panic!("host callback")).expect("first job");
    submit_bounded(move || {
        ON_EXIT.with(|slot| slot.replace(Some(ExitProbe(tx.clone()))));
        tx.send(true).expect("announce second job");
    }).expect("enqueue second job");
    assert!(rx.recv_timeout(timeout).expect("worker survived unwind"));
    while scheduler().0.lock().expect("pool state").running != 0 {
        thread::yield_now();
    }
    close_bridge_pool();
    assert!(rx.try_recv().expect("TLS teardown completed before close returned"));
    close_bridge_pool();
    assert!(scheduler().0.lock().expect("pool state").workers.is_empty());
}
"#;

#[test]
fn unwind_then_close_rejects_submissions_from_tls_destructor() {
    let api = r#"{
      "format_version": 61, "root": 0, "crate_version": "1.0.0",
      "index": {"0": {"name": "review_tls", "visibility": "public",
                       "inner": {"module": {"items": []}}}},
      "paths": {}
    }"#;
    let options = RustBindOptions {
        max_workers: 1,
        max_queue: 2,
        ..Default::default()
    };
    let shim = bind_rust_crate_from_json(api, &options).expect("bind host API");
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("slime-review-tls-{}", std::process::id()));
    fs::create_dir_all(&path).expect("test directory");
    fs::write(path.join("host.rs"), shim.shim_lib_rs + HOST).expect("write generated bridge");
    let build = Command::new("rustc")
        .current_dir(&path)
        .args(["--edition=2021", "host.rs"])
        .output()
        .expect("compile");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(path.join("host"))
        .output()
        .expect("execute host");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success() && stderr.contains("host callback"),
        "{stderr}"
    );
}
