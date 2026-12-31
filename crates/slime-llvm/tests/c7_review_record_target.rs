//! Verify the target in archives written by the production SLMRUN02 recorder.
use slime_llvm::{driver::compile_native_with_record, CodegenOptions, Target};
use std::fs;
use std::process::Command;

#[test]
fn native_recording_names_the_effective_host_target() {
    let tmp = std::env::temp_dir().join(format!("slime-c7-record-{}", std::process::id()));
    fs::create_dir_all(&tmp).expect("test root");
    let harness = r#"
extern void slime_runtime_record_init(int, char **);
extern void slime_runtime_record_finish(int);
extern int answer(void);
int main(int argc, char **argv) {
    slime_runtime_record_init(argc, argv);
    int failed = (answer() != 42);
    slime_runtime_record_finish(failed);
    return failed;
}
"#;
    let host = CodegenOptions::default().native_triple;
    for (i, triple) in [host.clone(), String::new()].into_iter().enumerate() {
        let opts = CodegenOptions {
            target: Target::Native,
            native_triple: triple.clone(),
            ..Default::default()
        };
        let bin = tmp.join(format!("record{i}{}", std::env::consts::EXE_SUFFIX));
        let out = tmp.join(format!("archive{i}.slimerun"));
        compile_native_with_record(
            "define i32 @answer() { ret i32 42 }\n",
            &bin,
            &opts,
            Some(harness),
            true,
        )
        .expect("compile recording");
        let run = Command::new(&bin)
            .env("SLIME_RECORD_OUT", &out)
            .output()
            .expect("run recorder");
        assert!(run.status.success(), "{run:?}");
        let bytes = fs::read(&out).expect("live recording");
        assert_eq!(&bytes[..8], b"SLMRUN02");
        let size = u32::from_le_bytes(bytes[8..12].try_into().expect("header size")) as usize;
        let header = std::str::from_utf8(&bytes[20..20 + size]).expect("recording header");
        assert!(
            header.contains(&format!(r#""target_triple":"{host}""#)),
            "requested {triple:?}: {header}"
        );
    }
    fs::remove_dir_all(tmp).expect("fixture cleanup");
}
