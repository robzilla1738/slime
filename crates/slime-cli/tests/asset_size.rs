//! Whole-file byte budgets are identical for a file and a fragmented pipe.
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn whole_asset_measurement_matches_file_stdin_and_binary_size_encoder() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/src/commands/shared.rs");
    let bytes = std::fs::read(file).expect("read fixture");
    let raw = bytes.len();
    let gzip = slime_interop::gzip_len(&bytes).expect("reference gzip");
    let run = |path: &str, raw_limit: usize, gzip_limit: usize| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args([
                "size",
                "--asset",
                path,
                "--json",
                "--budget-bytes",
                &raw_limit.to_string(),
                "--gzip-budget-bytes",
                &gzip_limit.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("run size");
        if path == "-" {
            let mut stdin = child.stdin.take().expect("stdin");
            for chunk in bytes.chunks(113) {
                stdin.write_all(chunk).expect("send fixture");
            }
        }
        let output = child.wait_with_output().expect("wait");
        let expected = raw <= raw_limit && gzip <= gzip_limit;
        assert_eq!(output.status.code(), Some(i32::from(!expected)));
        let result = String::from_utf8(output.stdout).expect("JSON");
        assert!(result.contains(&format!(r#""raw_bytes":{raw},"gzip_bytes":{gzip},"compressor":"miniz_oxide-9","passed":{expected}"#)), "{result}");
        result
    };
    assert_eq!(run("-", raw, gzip), run(file, raw, gzip));
    run("-", raw - 1, gzip);
    run(file, raw, gzip - 1);
}
