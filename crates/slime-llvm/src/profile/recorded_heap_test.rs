use super::{compile_native_with_record, unique_temp_dir};
use crate::{CodegenOptions, OptLevel, Target, TrapMode};
use std::{fs, process::Command};

const HARNESS: &str = r#"
#include <string.h>
extern void *take_bytes(uint64_t);
extern void drop_bytes(void *);
#ifdef SLIME_RECORD_HEAP
extern void slime_runtime_record_init(int, char **);
extern void slime_runtime_record_net_accept(uint64_t);
extern void slime_runtime_record_net_read(uint64_t, const uint8_t *, size_t);
extern void slime_runtime_record_net_write(uint64_t, const uint8_t *, size_t);
extern void slime_runtime_record_net_close(uint64_t);
extern void slime_runtime_record_alloc(const void *, uint64_t);
extern void slime_runtime_record_http_copy(uint64_t);
static void begin(uint64_t id) {
    const char *req = "GET / HTTP/1.1\r\nHost: local\r\n\r\n";
    slime_runtime_record_net_accept(id);
    slime_runtime_record_net_read(id, (const uint8_t *)req, strlen(req));
}
static void send_part(uint64_t id, const char *s) {
    slime_runtime_record_net_write(id, (const uint8_t *)s, strlen(s));
}
static void finish(uint64_t id) {
    send_part(id, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    slime_runtime_record_net_close(id);
}
#endif
int main(int argc, char **argv) {
#ifdef SLIME_RECORD_HEAP
    slime_runtime_record_init(argc, argv);
    void *old = take_bytes(11);
    slime_runtime_record_http_copy(999);
    begin(1);
    slime_runtime_record_http_copy(7);
    void *zero = take_bytes(0);
    void *a = take_bytes(5);
    drop_bytes(old);
    begin(2);
    send_part(1, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{");
    void *b = take_bytes(9);
    slime_runtime_record_http_copy(11);
    drop_bytes(malloc(99));
    send_part(1, "}");
    slime_runtime_record_net_close(1);
    drop_bytes(zero);
    drop_bytes(a);
    void *c = take_bytes(7);
    slime_runtime_record_http_copy(0);
    slime_runtime_record_http_copy(3);
    drop_bytes(b);
    finish(2);
    drop_bytes(c);
    begin(3);
    finish(3);
    begin(4);
    send_part(4, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
    slime_runtime_record_net_close(4);
    begin(5);
    slime_runtime_record_http_copy(UINT64_MAX);
    slime_runtime_record_http_copy(1);
    void *dup = take_bytes(3);
    slime_runtime_record_alloc(dup, 3);
    finish(5);
    drop_bytes(dup);
#else
    drop_bytes(malloc(99));
#endif
    free(take_bytes(7));
    return 0;
}
"#;

#[test]
fn recorded_heap_only_instruments_known_slime_helpers() {
    let user_text = r#"@name = private constant [15 x i8] c"@__slime_alloc(""#;
    assert_eq!(
        crate::emit::recording_ir(user_text).expect("preserve user constant"),
        user_text
    );
    assert!(crate::emit::recording_ir("declare ptr @__slime_alloc(i64)").is_err());
}

#[test]
fn recorded_heap_tracks_requested_process_bytes_and_preserves_malloc_abi() {
    let mut ir = String::from("declare void @__slime_trap(i32)\n");
    crate::emit::emit_native_allocator(&mut ir, false, Default::default());
    assert!(!ir.contains("slime_runtime_record_"));
    ir.push_str(
        r#"
define ptr @take_bytes(i64 %n) {
  %p = call ptr @__slime_alloc(i64 %n)
  ret ptr %p
}
define void @drop_bytes(ptr %p) {
  call void @__slime_free(ptr %p)
  ret void
}
attributes #0 = { alwaysinline }
"#,
    );
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        profile: slime_mir::BuildProfile::Release,
        ..CodegenOptions::default()
    };
    let dir = unique_temp_dir("slime_recorded_heap");
    let run = dir.join("heap.slimerun");
    for enabled in [false, true] {
        let bin = dir.join(if enabled { "recorded" } else { "ordinary" });
        compile_native_with_record(&ir, &bin, &opts, Some(HARNESS), enabled)
            .expect("build native heap probe");
        let status = Command::new(&bin)
            .env("SLIME_RECORD_OUT", &run)
            .env_remove("SLIME_RECORD_POLICY")
            .status()
            .expect("execute heap probe");
        assert!(status.success());
        assert_eq!(run.exists(), enabled);
    }
    let bytes = fs::read(&run).expect("load heap recording");
    let archive = String::from_utf8_lossy(&bytes);
    assert!(archive.starts_with("SLMRUN02"));
    assert_eq!(archive.matches("ResponseSent").count(), 5);
    assert_eq!(archive.matches("\"slime_heap\":").count(), 3);
    assert_eq!(archive.matches("\"http_copies\":").count(), 3);
    for (operations, bytes) in [(2, 18), (2, 14), (0, 0)] {
        let expected = format!(r#""http_copies":{{"operations":{operations},"bytes":{bytes}}}"#);
        assert!(archive.contains(&expected), "missing {expected}");
    }
    // Request 1 releases an older allocation. Its process peak minus start
    // is only 5, but 14 bytes allocated in the window are live together.
    // Request 2 frees a buffer born in 1 and retains 7 of its own 16.
    for (count, bytes, peak, start, end, new_peak, new_end) in [
        (3, 14, 16, 11, 14, 14, 14),
        (2, 16, 16, 5, 7, 16, 7),
        (0, 0, 0, 0, 0, 0, 0),
    ] {
        let expected = format!(
            r#""slime_heap":{{"allocations":{count},"allocated_bytes":{bytes},"peak_live_bytes":{peak},"live_start_bytes":{start},"live_end_bytes":{end},"peak_new_live_bytes":{new_peak},"new_live_end_bytes":{new_end}}}"#
        );
        assert!(archive.contains(&expected), "missing {expected}");
    }
    fs::remove_dir_all(dir).expect("clean temporary heap probe");
}
